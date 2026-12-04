//! Validated meeting identifiers and the fixed file layout inside a meeting
//! folder. Code that touches meeting files should go through
//! [`meeting_file`] instead of joining arbitrary strings.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

/// Maximum slug length inside an id.
const MAX_SLUG: usize = 40;

/// A meeting folder name matching
/// `^\d{4}-\d{2}-\d{2}_\d{6}_[a-z0-9-]{1,40}(-\d+)?$`.
/// It is always a single, safe path component.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MeetingId(String);

impl MeetingId {
    /// Parses and validates an id.
    pub fn parse(s: &str) -> Result<Self> {
        let bad = Err(CoreError::InvalidMeta("meeting id has an invalid format"));
        let b = s.as_bytes();
        // "YYYY-MM-DD_HHMMSS_" is 18 ASCII bytes.
        if b.len() < 19 {
            return bad;
        }
        let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
        let shape_ok = digits(0..4)
            && b[4] == b'-'
            && digits(5..7)
            && b[7] == b'-'
            && digits(8..10)
            && b[10] == b'_'
            && digits(11..17)
            && b[17] == b'_';
        let rest = &b[18..];
        let charset_ok = rest
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-');
        if !shape_ok || !charset_ok || !slug_with_suffix_ok(rest) {
            return bad;
        }
        Ok(Self(s.to_string()))
    }

    /// The id as a string (also the folder name).
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `rest` (already known to be `[a-z0-9-]+`) is `slug{1,40}` optionally
/// followed by `-<digits>`.
fn slug_with_suffix_ok(rest: &[u8]) -> bool {
    if (1..=MAX_SLUG).contains(&rest.len()) {
        return true;
    }
    match rest.iter().rposition(|c| *c == b'-') {
        Some(i) => {
            let suffix = &rest[i + 1..];
            (1..=MAX_SLUG).contains(&i)
                && !suffix.is_empty()
                && suffix.iter().all(u8::is_ascii_digit)
        }
        None => false,
    }
}

impl TryFrom<String> for MeetingId {
    type Error = CoreError;
    fn try_from(s: String) -> Result<Self> {
        Self::parse(&s)
    }
}

impl From<MeetingId> for String {
    fn from(id: MeetingId) -> Self {
        id.0
    }
}

impl fmt::Display for MeetingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Files stored inside a meeting folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    Meta,
    Mic,
    System,
    TranscriptJson,
    TranscriptTxt,
    TranscriptSrt,
    Note,
}

impl FileKind {
    /// All kinds.
    pub const ALL: [FileKind; 7] = [
        FileKind::Meta,
        FileKind::Mic,
        FileKind::System,
        FileKind::TranscriptJson,
        FileKind::TranscriptTxt,
        FileKind::TranscriptSrt,
        FileKind::Note,
    ];

    /// Fixed file name.
    pub fn file_name(self) -> &'static str {
        match self {
            FileKind::Meta => "meta.json",
            FileKind::Mic => "mic.wav",
            FileKind::System => "system.wav",
            FileKind::TranscriptJson => "transcript.json",
            FileKind::TranscriptTxt => "transcript.txt",
            FileKind::TranscriptSrt => "transcript.srt",
            FileKind::Note => "note.md",
        }
    }

    /// True for recorded audio tracks.
    pub fn is_audio(self) -> bool {
        matches!(self, FileKind::Mic | FileKind::System)
    }
}

/// Path of `kind` inside the folder of meeting `id` under `root`.
pub fn meeting_file(root: &Path, id: &MeetingId, kind: FileKind) -> PathBuf {
    root.join(id.as_str()).join(kind.file_name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_ids() {
        for ok in [
            "2026-12-04_143059_hop-sprint",
            "2026-12-04_143059_cuoc-hop-2",
            "2026-12-04_143059_a",
            "2026-12-04_143059_hop-sprint-17",
            &format!("2026-12-04_143059_{}", "a".repeat(40)),
            &format!("2026-12-04_143059_{}-3", "a".repeat(40)),
        ] {
            assert_eq!(
                MeetingId::parse(ok).map(|i| i.as_str().to_string()),
                Ok(ok.to_string()),
                "{ok}"
            );
        }
    }

    #[test]
    fn rejects_invalid_ids() {
        for bad in [
            "",
            "..",
            "2026-12-04_1430_hop",
            "2026-12-04_143059_",
            "2026-12-04_143059_Hop",
            "2026-12-04_143059_hop/../x",
            "2026-12-04_143059_hop.md",
            "2026-12-4_143059_hop",
            "2026_12_04_143059_hop",
            "x2026-12-04_143059_hop",
            "2026-12-04_143059_hop\n",
            "2026-12-04_143059_hôp",
            &format!("2026-12-04_143059_{}", "a".repeat(41)),
            &format!("2026-12-04_143059_{}-x", "a".repeat(40)),
        ] {
            assert!(
                matches!(MeetingId::parse(bad), Err(CoreError::InvalidMeta(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn serde_validates() {
        let ok: std::result::Result<MeetingId, _> = serde_json::from_str("\"2026-12-04_143059_a\"");
        assert!(ok.is_ok());
        let bad: std::result::Result<MeetingId, _> = serde_json::from_str("\"../etc\"");
        assert!(bad.is_err());
        assert_eq!(
            serde_json::to_string(&ok.ok()).ok().as_deref(),
            Some("\"2026-12-04_143059_a\"")
        );
    }

    #[test]
    fn file_names_are_fixed_and_unique() {
        let names: Vec<_> = FileKind::ALL.iter().map(|k| k.file_name()).collect();
        assert_eq!(
            names,
            [
                "meta.json",
                "mic.wav",
                "system.wav",
                "transcript.json",
                "transcript.txt",
                "transcript.srt",
                "note.md"
            ]
        );
        let audio: Vec<_> = FileKind::ALL.iter().filter(|k| k.is_audio()).collect();
        assert_eq!(audio, [&FileKind::Mic, &FileKind::System]);
    }

    #[test]
    fn meeting_file_joins_under_root() {
        let id = MeetingId::parse("2026-12-04_143059_a").unwrap_or_else(|e| panic!("{e}"));
        let p = meeting_file(Path::new("/root"), &id, FileKind::Note);
        assert_eq!(p, PathBuf::from("/root/2026-12-04_143059_a/note.md"));
    }
}
