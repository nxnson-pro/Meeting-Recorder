//! Transcription while recording: committed chunks of a growing track, persisted one JSON
//! line per chunk, and the part of the merged timeline that later chunks cannot change.

use serde::{Deserialize, Serialize};

use crate::clock::Millis;
use crate::text::without_control_chars;
use crate::transcript::{offset_segments, RawSegment, Segment, Speaker};

/// One committed chunk of a track (one line of `live/<track>.jsonl`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommittedChunk {
    pub start_ms: Millis,
    pub end_ms: Millis,
    pub raw: Vec<RawSegment>,
    pub ctx: String,
    /// The next window's first chunk keeps only segments whose midpoint is at or after this
    /// (set when this chunk overlaps the next one: a forced or interrupted hard split).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cut_ms: Option<Millis>,
}

impl CommittedChunk {
    /// Records that `[from, to)` is done without a chunk in it (silence): no segments, the
    /// whisper context is kept.
    pub fn cursor_only(from: Millis, to: Millis, ctx: &str) -> Self {
        Self {
            start_ms: from,
            end_ms: to,
            raw: Vec::new(),
            ctx: ctx.to_owned(),
            next_cut_ms: None,
        }
    }
}

/// Parses a track's JSONL. Unparseable lines (a write cut by a crash) and lines that would
/// move the cursor backwards are skipped; control characters in `ctx` are dropped (it goes
/// into whisper's prompt).
///
/// `start_ms` is where the chunk's audio starts (segments are relative to it) and `end_ms`
/// is where the next window starts; `raw` is already trimmed of overlap audio and `ctx` is
/// the whisper context after this chunk.
pub fn parse_jsonl(text: &str) -> Vec<CommittedChunk> {
    let mut out: Vec<CommittedChunk> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(mut c) = serde_json::from_str::<CommittedChunk>(line) else {
            continue;
        };
        c.ctx = without_control_chars(&c.ctx);
        let ordered = out
            .last()
            .is_none_or(|p| c.start_ms >= p.start_ms && c.end_ms >= p.end_ms);
        if ordered && c.end_ms >= c.start_ms {
            out.push(c);
        }
    }
    out
}

/// Where a track's live transcription stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackProgress {
    /// Track position up to which audio is done.
    pub cursor_ms: Millis,
    /// Whisper context for the next chunk.
    pub context: String,
    /// Lines so far.
    pub chunks: usize,
    /// Lower cut for the next window's first chunk ([`CommittedChunk::next_cut_ms`]).
    pub cut_ms: Option<Millis>,
}

impl TrackProgress {
    pub fn from_lines(lines: &[CommittedChunk]) -> Self {
        lines.last().map_or_else(Self::default, |l| Self {
            cursor_ms: l.end_ms,
            context: l.ctx.clone(),
            chunks: lines.len(),
            cut_ms: l.next_cut_ms,
        })
    }
}

/// Timeline segments of a track's committed chunks (`offset_ms` as in
/// [`offset_segments`](crate::transcript::offset_segments)).
pub fn segments_from_lines(
    lines: &[CommittedChunk],
    speaker: Speaker,
    offset_ms: i64,
) -> Vec<Segment> {
    lines
        .iter()
        .flat_map(|l| offset_segments(&l.raw, speaker, l.start_ms, offset_ms))
        .collect()
}

/// Segments ending this close to the horizon may still change: coalescing (1 s gap), echo
/// removal (1.5 s window) and the repeat filter (2 s gap) look at their neighbours.
pub const STABLE_MARGIN_MS: Millis = 2_000;

/// Timeline position before which both tracks are committed. `None` = the track has no
/// audio (it never holds the other back). The system track is shifted by `system_offset_ms`.
pub fn stable_horizon_ms(
    mic_cursor: Option<Millis>,
    system_cursor: Option<Millis>,
    system_offset_ms: i64,
) -> Millis {
    let system = system_cursor.map(|c| {
        let v = i128::from(c) + i128::from(system_offset_ms);
        Millis::try_from(v.max(0)).unwrap_or(Millis::MAX)
    });
    match (mic_cursor, system) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b).unwrap_or(0),
    }
}

/// The leading segments (merged timeline order) that later chunks cannot change: each ends
/// at least [`STABLE_MARGIN_MS`] before `horizon_ms`.
pub fn stable_prefix(segments: &[Segment], horizon_ms: Millis) -> &[Segment] {
    let n = segments
        .iter()
        .take_while(|s| s.end_ms.saturating_add(STABLE_MARGIN_MS) <= horizon_ms)
        .count();
    &segments[..n]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: Millis, end: Millis, texts: &[&str], ctx: &str) -> CommittedChunk {
        CommittedChunk {
            start_ms: start,
            end_ms: end,
            raw: texts
                .iter()
                .enumerate()
                .map(|(i, t)| RawSegment {
                    start_ms: i as Millis * 1_000,
                    end_ms: i as Millis * 1_000 + 900,
                    text: (*t).into(),
                })
                .collect(),
            ctx: ctx.into(),
            next_cut_ms: None,
        }
    }

    fn jsonl(lines: &[CommittedChunk]) -> String {
        lines
            .iter()
            .map(|l| serde_json::to_string(l).unwrap() + "\n")
            .collect()
    }

    fn seg(speaker: Speaker, s: Millis, e: Millis) -> Segment {
        Segment {
            speaker,
            start_ms: s,
            end_ms: e,
            text: "x".into(),
        }
    }

    #[test]
    fn jsonl_roundtrip_ignores_a_truncated_last_line() {
        let lines = vec![
            line(0, 10_000, &["một"], "một"),
            line(12_000, 20_000, &[], ""),
            line(20_000, 30_000, &["hai", "ba"], "hai ba"),
        ];
        let text = jsonl(&lines);
        assert_eq!(parse_jsonl(&text), lines);
        let cut = format!(
            "{text}{}",
            &jsonl(&[line(30_000, 40_000, &["bốn"], "bốn")])[..25]
        );
        assert_eq!(parse_jsonl(&cut), lines);
        assert!(parse_jsonl("").is_empty());
    }

    #[test]
    fn jsonl_skips_garbage_and_lines_that_go_backwards() {
        let a = line(0, 10_000, &["a"], "a");
        let b = line(10_000, 20_000, &["b"], "b");
        let back = line(5_000, 8_000, &["x"], "x");
        let text = format!(
            "{}{{\"start_ms\":1\n{}{}",
            jsonl(std::slice::from_ref(&a)),
            jsonl(std::slice::from_ref(&b)),
            jsonl(&[back])
        );
        assert_eq!(parse_jsonl(&text), [a, b]);
    }

    #[test]
    fn progress_resumes_at_the_last_line() {
        assert_eq!(TrackProgress::from_lines(&[]), TrackProgress::default());
        let lines = [line(0, 10_000, &["a"], "a"), line(10_000, 25_000, &[], "a")];
        assert_eq!(
            TrackProgress::from_lines(&lines),
            TrackProgress {
                cursor_ms: 25_000,
                context: "a".into(),
                chunks: 2,
                cut_ms: None,
            }
        );
        // a forced cut is carried to the next window
        let mut forced = line(25_000, 90_000, &["b"], "b");
        forced.next_cut_ms = Some(90_500);
        let p = TrackProgress::from_lines(&[lines[0].clone(), forced]);
        assert_eq!((p.cursor_ms, p.cut_ms), (90_000, Some(90_500)));
    }

    #[test]
    fn lines_without_a_cut_field_parse() {
        let old = r#"{"start_ms":0,"end_ms":10,"raw":[],"ctx":"a"}"#;
        assert_eq!(parse_jsonl(old), [line(0, 10, &[], "a")]);
        let json = serde_json::to_string(&line(0, 10, &[], "a")).unwrap();
        assert!(!json.contains("next_cut_ms"), "{json}");
    }

    #[test]
    fn control_chars_in_ctx_are_dropped() {
        let text = "{\"start_ms\":0,\"end_ms\":10,\"raw\":[],\"ctx\":\"a\\u0000b\\u001bc\\nd\"}\n";
        let lines = parse_jsonl(text);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].ctx, "a b c d");
        assert_eq!(TrackProgress::from_lines(&lines).context, "a b c d");
    }

    #[test]
    fn segments_are_placed_with_the_track_offset() {
        let lines = [
            line(0, 10_000, &["a"], "a"),
            line(10_000, 20_000, &["b", "c"], "b c"),
        ];
        let segs = segments_from_lines(&lines, Speaker::Others, 500);
        let at: Vec<(Millis, &str)> = segs.iter().map(|s| (s.start_ms, s.text.as_str())).collect();
        assert_eq!(at, [(500, "a"), (10_500, "b"), (11_500, "c")]);
        assert!(segs.iter().all(|s| s.speaker == Speaker::Others));
    }

    #[test]
    fn horizon_is_the_track_lagging_behind() {
        assert_eq!(stable_horizon_ms(Some(10_000), Some(8_000), 1_000), 9_000);
        assert_eq!(stable_horizon_ms(Some(10_000), Some(8_000), -3_000), 5_000);
        assert_eq!(stable_horizon_ms(Some(10_000), Some(1_000), -3_000), 0);
        assert_eq!(stable_horizon_ms(Some(2_000), Some(8_000), 1_000), 2_000);
        // a track without audio does not hold the other back
        assert_eq!(stable_horizon_ms(Some(10_000), None, 500), 10_000);
        assert_eq!(stable_horizon_ms(None, Some(4_000), -1_000), 3_000);
        assert_eq!(stable_horizon_ms(None, None, 0), 0);
    }

    #[test]
    fn stable_prefix_keeps_segments_clear_of_the_horizon() {
        let segs = [
            seg(Speaker::Me, 0, 5_000),
            seg(Speaker::Others, 4_000, 20_000),
            seg(Speaker::Me, 6_000, 7_000),
            seg(Speaker::Me, 21_000, 22_000),
        ];
        assert_eq!(stable_prefix(&segs, 0), &[] as &[Segment]);
        assert_eq!(stable_prefix(&segs, 5_000 + STABLE_MARGIN_MS), &segs[..1]);
        // a long segment still close to the horizon blocks the shorter ones after it
        assert_eq!(stable_prefix(&segs, 20_000), &segs[..1]);
        assert_eq!(stable_prefix(&segs, 20_000 + STABLE_MARGIN_MS), &segs[..3]);
        assert_eq!(stable_prefix(&segs, 99_000), &segs[..]);
        const { assert!(STABLE_MARGIN_MS >= 2_000) };
    }
}
