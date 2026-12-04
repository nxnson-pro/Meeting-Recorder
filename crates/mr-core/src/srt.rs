//! SubRip (.srt) rendering.

use crate::clock::{format_hms, Millis};
use crate::transcript::Segment;

/// Formats milliseconds as an SRT timestamp `HH:MM:SS,mmm`.
pub fn srt_timestamp(ms: Millis) -> String {
    format!("{},{:03}", format_hms(ms), ms % 1000)
}

/// Renders segments as SRT. Cues are numbered from 1, text is prefixed with
/// the speaker label, and line breaks inside a segment's text are flattened
/// so they cannot terminate a cue early.
pub fn to_srt(segments: &[Segment]) -> String {
    segments
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let text = s.text.split_whitespace().collect::<Vec<_>>().join(" ");
            format!(
                "{}\n{} --> {}\n{}: {}\n\n",
                i + 1,
                srt_timestamp(s.start_ms),
                srt_timestamp(s.end_ms),
                s.speaker.label(),
                text
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Speaker;

    #[test]
    fn timestamp_format() {
        assert_eq!(srt_timestamp(0), "00:00:00,000");
        assert_eq!(srt_timestamp(3_723_045), "01:02:03,045");
        assert_eq!(srt_timestamp(100 * 3_600_000 + 1), "100:00:00,001");
    }

    #[test]
    fn empty_is_empty() {
        assert_eq!(to_srt(&[]), "");
    }

    #[test]
    fn flattens_newlines_in_text() {
        let out = to_srt(&[Segment {
            speaker: Speaker::Me,
            start_ms: 0,
            end_ms: 1,
            text: "a\n\nb\r\nc".into(),
        }]);
        assert_eq!(out, "1\n00:00:00,000 --> 00:00:00,001\nTôi: a b c\n\n");
    }

    #[test]
    fn snapshot_vietnamese() {
        let segs = vec![
            Segment {
                speaker: Speaker::Me,
                start_ms: 1_000,
                end_ms: 3_500,
                text: "Chào mọi người, mình bắt đầu nhé.".into(),
            },
            Segment {
                speaker: Speaker::Others,
                start_ms: 3_600,
                end_ms: 7_250,
                text: "OK, hôm nay review pull request của Đức.".into(),
            },
            Segment {
                speaker: Speaker::Me,
                start_ms: 3_661_001,
                end_ms: 3_662_999,
                text: "Deadline là thứ Sáu.".into(),
            },
        ];
        insta::assert_snapshot!(to_srt(&segs));
    }
}
