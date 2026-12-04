//! On-disk naming: meeting folder names and safe relative path resolution.

use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, FixedOffset};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use crate::error::{CoreError, Result};
pub use crate::meeting_id::{meeting_file, FileKind, MeetingId};

/// Maximum slug length in characters.
pub const MAX_SLUG_LEN: usize = 40;
/// Slug used when the title has no usable characters.
pub const FALLBACK_SLUG: &str = "cuoc-hop";

/// ASCII, lowercase, dash-separated slug of a (Vietnamese) title.
///
/// Diacritics are removed (NFD + drop combining marks, `đ/Đ` -> `d`), every
/// run of non `[a-z0-9]` characters becomes one `-`, the result is trimmed
/// and cut to [`MAX_SLUG_LEN`]; empty results fall back to [`FALLBACK_SLUG`].
pub fn slugify(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    for c in title.nfd().filter(|c| !is_combining_mark(*c)) {
        let c = match c {
            'đ' | 'Đ' => 'd',
            c => c.to_ascii_lowercase(),
        };
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    // Slug is pure ASCII here, so byte truncation is char truncation.
    slug.truncate(MAX_SLUG_LEN);
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        FALLBACK_SLUG.to_string()
    } else {
        slug.to_string()
    }
}

/// Highest numeric suffix tried by [`unique_dir_name`].
pub const MAX_DIR_SUFFIX: u32 = 9_999;

/// Returns `base` if it is free, else `base-2`, `base-3`, ... up to
/// [`MAX_DIR_SUFFIX`]; `None` if all are taken. `exists` reports whether a
/// folder name is already used.
pub fn unique_dir_name(base: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    if !exists(base) {
        return Some(base.to_string());
    }
    (2..=MAX_DIR_SUFFIX)
        .map(|n| format!("{base}-{n}"))
        .find(|name| !exists(name))
}

/// Folder name for a meeting: `YYYY-MM-DD_HHMMSS_<slug>` in local time.
/// Always a valid [`MeetingId`]; combine with [`unique_dir_name`] to avoid
/// collisions.
pub fn meeting_dir_name(started_at: &DateTime<FixedOffset>, title: &str) -> String {
    format!(
        "{}_{}",
        started_at.format("%Y-%m-%d_%H%M%S"),
        slugify(title)
    )
}

/// Joins `relative` onto `base`, rejecting anything that could escape it.
///
/// Rejected: empty paths, absolute paths, `..`, Windows drive/UNC prefixes,
/// backslashes, `:`, control characters, bidi override/isolate characters,
/// Windows reserved device names (`CON`, `NUL`, `COM1`, ... with any
/// extension) and components ending in a dot or space. This rejects the
/// common traversal and device-name tricks on both macOS and Windows, but is
/// not a complete Windows filename validator. `.` components are ignored. The check is lexical; it
/// does not resolve symlinks, so `base` must not contain attacker-controlled
/// links.
pub fn resolve_inside(base: &Path, relative: &str) -> Result<PathBuf> {
    let reject = |why: &'static str| Err(CoreError::UnsafePath(why));
    if relative.contains(['\\', ':']) {
        return reject("contains a backslash or colon");
    }
    if relative
        .chars()
        .any(|c| c.is_control() || is_bidi_control(c))
    {
        return reject("contains a control or bidi character");
    }
    let rel = Path::new(relative);
    if rel.is_absolute() || relative.starts_with('/') {
        return reject("absolute path");
    }
    let mut out = base.to_path_buf();
    let mut depth = 0usize;
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let name = part.to_str().unwrap_or_default();
                if name.ends_with(['.', ' ']) {
                    return reject("component ends with a dot or space");
                }
                if is_windows_reserved(name) {
                    return reject("component is a Windows reserved device name");
                }
                out.push(part);
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return reject("path escapes the base directory");
            }
        }
    }
    if depth == 0 {
        return reject("empty path");
    }
    Ok(out)
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`, case-insensitive,
/// with or without an extension.
fn is_windows_reserved(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        s if s.len() == 4 && (s.starts_with("COM") || s.starts_with("LPT")) => s
            .as_bytes()
            .get(3)
            .is_some_and(|b| (b'1'..=b'9').contains(b)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_strips_vietnamese_diacritics() {
        assert_eq!(slugify("Họp Sprint tuần 49"), "hop-sprint-tuan-49");
        assert_eq!(slugify("Đánh giá dự án ĐỔI MỚI"), "danh-gia-du-an-doi-moi");
        assert_eq!(
            slugify("Nguyễn Thị Ánh – Ưu tiên ở đây"),
            "nguyen-thi-anh-uu-tien-o-day"
        );
    }

    #[test]
    fn slugify_collapses_and_trims_separators() {
        assert_eq!(slugify("  --Review:: API / v2.0!!  "), "review-api-v2-0");
    }

    #[test]
    fn slugify_truncates_without_trailing_dash() {
        let s = slugify("Một cuộc họp rất là dài về kiến trúc hệ thống microservice");
        assert!(s.len() <= MAX_SLUG_LEN, "{s}");
        assert!(!s.ends_with('-'));
        assert_eq!(s, "mot-cuoc-hop-rat-la-dai-ve-kien-truc-he");
    }

    #[test]
    fn slugify_fallback() {
        assert_eq!(slugify(""), FALLBACK_SLUG);
        assert_eq!(slugify("!!! ??? "), FALLBACK_SLUG);
        assert_eq!(slugify("会议"), FALLBACK_SLUG);
    }

    #[test]
    fn slugify_output_is_path_safe() {
        for t in ["../../etc/passwd", "a/b\\c", "con:nul", "\0x"] {
            let s = slugify(t);
            assert!(
                s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{s}"
            );
        }
    }

    #[test]
    fn dir_name_format() {
        let t = DateTime::parse_from_rfc3339("2026-12-04T14:30:59+07:00").unwrap_or_default();
        assert_eq!(
            meeting_dir_name(&t, "Họp Sprint"),
            "2026-12-04_143059_hop-sprint"
        );
        assert_eq!(meeting_dir_name(&t, ""), "2026-12-04_143059_cuoc-hop");
    }

    #[test]
    fn dir_name_always_parses_as_meeting_id() {
        let t = DateTime::parse_from_rfc3339("2026-12-04T14:30:59+07:00").unwrap_or_default();
        for title in ["", "Họp Sprint", "!!!", &"dài ".repeat(50), "a/../b"] {
            let name = meeting_dir_name(&t, title);
            assert!(MeetingId::parse(&name).is_ok(), "{name}");
            let unique = unique_dir_name(&name, |n| n == name || n.ends_with("-2"));
            assert!(unique
                .as_deref()
                .is_some_and(|u| MeetingId::parse(u).is_ok()));
        }
    }

    #[test]
    fn resolve_allows_names_that_only_resemble_reserved_ones() {
        let b = base();
        for ok in [
            "console.txt",
            "com10",
            "lpt",
            "connect.md",
            "a.b",
            ".hidden",
            "nul-x",
        ] {
            assert_eq!(resolve_inside(&b, ok).ok(), Some(b.join(ok)), "{ok}");
        }
    }

    #[test]
    fn unique_dir_name_appends_counter() {
        let base = "2026-12-04_143059_hop";
        assert_eq!(unique_dir_name(base, |_| false).as_deref(), Some(base));
        let taken = [base.to_string(), format!("{base}-2")];
        assert_eq!(
            unique_dir_name(base, |n| taken.iter().any(|t| t == n)).as_deref(),
            Some("2026-12-04_143059_hop-3")
        );
    }

    #[test]
    fn unique_dir_name_gives_up_eventually() {
        assert_eq!(unique_dir_name("x", |_| true), None);
    }

    fn base() -> PathBuf {
        PathBuf::from("/data/meetings/2026-12-04_1430_x")
    }

    #[test]
    fn resolve_accepts_normal_relative_paths() {
        let b = base();
        assert_eq!(resolve_inside(&b, "mic.wav").ok(), Some(b.join("mic.wav")));
        assert_eq!(
            resolve_inside(&b, "audio/system.wav").ok(),
            Some(b.join("audio").join("system.wav"))
        );
        assert_eq!(
            resolve_inside(&b, "./a//b").ok(),
            Some(b.join("a").join("b"))
        );
        assert_eq!(
            resolve_inside(&b, "ghi chú.md").ok(),
            Some(b.join("ghi chú.md"))
        );
        assert_eq!(
            resolve_inside(&b, "..hidden").ok(),
            Some(b.join("..hidden"))
        );
    }

    #[test]
    fn resolve_rejects_traversal_and_absolute() {
        let b = base();
        for bad in [
            "",
            ".",
            "./",
            "..",
            "../x",
            "a/../../x",
            "a/..",
            "a/../b",
            "/etc/passwd",
            "//server/share",
            "a\\..\\..\\x",
            "..\\x",
            "C:\\Windows",
            "C:x",
            "\\\\server\\share",
            "a\0b",
            "file.txt:stream",
            "a\u{7}b",
            "a\nb",
            "a\u{202E}gpj.exe",
            "a\u{2066}b",
            "CON",
            "con.txt",
            "dir/Nul.wav",
            "LPT9.log",
            "com1",
            "aux.",
            "trailing.",
            "trailing ",
            "dir./x",
        ] {
            let r = resolve_inside(&b, bad);
            assert!(
                matches!(r, Err(CoreError::UnsafePath(_))),
                "{bad:?} -> {r:?}"
            );
        }
    }

    #[test]
    fn resolved_paths_always_stay_under_base() {
        let b = base();
        for rel in ["a", "a/b/c", "./x/./y"] {
            let p = resolve_inside(&b, rel).unwrap_or_default();
            assert!(p.starts_with(&b));
            assert!(!p.components().any(|c| matches!(c, Component::ParentDir)));
        }
    }

    #[test]
    fn resolve_works_with_real_temp_dir() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let p = resolve_inside(dir.path(), "note.md").unwrap_or_default();
        std::fs::write(&p, "x").unwrap_or_else(|e| panic!("{e}"));
        assert!(dir.path().join("note.md").exists());
    }
}
