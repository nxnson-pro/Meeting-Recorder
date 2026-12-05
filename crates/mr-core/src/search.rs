//! Accent-insensitive text search over notes and transcripts.

use unicode_normalization::UnicodeNormalization;

/// Shortest and longest query accepted, in characters.
pub const MIN_QUERY_CHARS: usize = 2;
pub const MAX_QUERY_CHARS: usize = 200;
/// Characters of context kept around a match in a snippet.
const SNIPPET_CONTEXT: usize = 80;

const FROM: &str = "àáảãạăằắẳẵặâầấẩẫậèéẻẽẹêềếểễệìíỉĩịòóỏõọôồốổỗộơờớởỡợùúủũụưừứửữựỳýỷỹỵđ";
const TO: &str = "aaaaaaaaaaaaaaaaaeeeeeeeeeeeiiiiiooooooooooooooooouuuuuuuuuuuyyyyyd";

/// Lowercases and strips Vietnamese diacritics, one output char per input char (of the NFC
/// text), so char positions in the folded text match the original.
pub fn fold_chars(text: &str) -> Vec<char> {
    text.nfc().map(fold_char).collect()
}

fn fold_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let lower = c.to_lowercase().next().unwrap_or(c);
    // Vietnamese letters live in Latin-1 Supplement / Extended-A / Extended Additional
    if !matches!(lower as u32, 0xC0..=0x1B0 | 0x1EA0..=0x1EF9) {
        return lower;
    }
    FROM.chars()
        .zip(TO.chars())
        .find(|(f, _)| *f == lower)
        .map(|(_, t)| t)
        .unwrap_or(lower)
}

/// The query folded and with whitespace collapsed; `None` if too short or too long.
pub fn prepare_query(query: &str) -> Option<Vec<char>> {
    let q: String = query.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = q.chars().count();
    if !(MIN_QUERY_CHARS..=MAX_QUERY_CHARS).contains(&n) {
        return None;
    }
    Some(fold_chars(&q))
}

/// One matching line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineHit {
    /// 0-based line index in the text.
    pub line: usize,
    /// The line (shortened around the match).
    pub snippet: String,
}

/// Lines of `text` containing `query` (from [`prepare_query`]), at most `limit`.
pub fn find_lines(text: &str, query: &[char], limit: usize) -> Vec<LineHit> {
    let mut hits = Vec::new();
    if query.is_empty() {
        return hits;
    }
    for (i, line) in text.lines().enumerate() {
        if hits.len() >= limit {
            break;
        }
        let original: Vec<char> = line.nfc().collect();
        let folded = fold_chars(line);
        if let Some(pos) = folded.windows(query.len()).position(|w| w == query) {
            hits.push(LineHit {
                line: i,
                snippet: snippet(&original, pos, query.len()),
            });
        }
    }
    hits
}

fn snippet(chars: &[char], pos: usize, len: usize) -> String {
    let start = pos.saturating_sub(SNIPPET_CONTEXT);
    let end = (pos + len + SNIPPET_CONTEXT).min(chars.len());
    let mut s: String = chars[start..end].iter().collect();
    if start > 0 {
        s.insert(0, '…');
    }
    if end < chars.len() {
        s.push('…');
    }
    s.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_without_accents_and_case() {
        let q = prepare_query("trien  KHAI").unwrap();
        let text = "[00:00:01] Tôi: chào\n[00:00:05] Người khác: Triển khai bản mới thứ Sáu\n";
        let hits = find_lines(text, &q, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 1);
        assert!(hits[0].snippet.contains("Triển khai"));
        let q = prepare_query("đường").unwrap();
        assert_eq!(find_lines("Duong ống\nđường dây\nđuôi", &q, 10).len(), 2);
    }

    #[test]
    fn query_length_and_limits() {
        assert!(prepare_query(" a ").is_none());
        assert!(prepare_query(&"a".repeat(MAX_QUERY_CHARS + 1)).is_none());
        let q = prepare_query("ab").unwrap();
        assert_eq!(find_lines("ab\nab\nab", &q, 2).len(), 2);
    }

    #[test]
    fn long_lines_are_shortened_around_the_match() {
        let line = format!("{}deploy{}", "x".repeat(500), "y".repeat(500));
        let hits = find_lines(&line, &prepare_query("deploy").unwrap(), 1);
        assert!(hits[0].snippet.starts_with('…') && hits[0].snippet.ends_with('…'));
        assert!(hits[0].snippet.chars().count() < 200);
    }
}
