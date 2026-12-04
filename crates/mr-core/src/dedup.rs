//! Echo removal.
//!
//! Without headphones, the mic track picks up the other participants from the
//! speakers, so whisper transcribes the same words twice. A `Me` segment is
//! dropped when an `Others` segment overlaps it in time (within a tolerance
//! window) and their normalised texts are similar enough.

use crate::clock::Millis;
use crate::text::normalize_for_compare;
use crate::transcript::{Segment, Speaker};

/// Echo detection parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EchoConfig {
    /// Segments count as overlapping if they are within this many ms.
    pub window_ms: Millis,
    /// Minimum normalised Levenshtein similarity (0..=1) to call it an echo.
    pub min_similarity: f64,
}

impl Default for EchoConfig {
    fn default() -> Self {
        Self {
            window_ms: 1_500,
            min_similarity: 0.8,
        }
    }
}

/// Normalised Levenshtein similarity of two texts after
/// [`normalize_for_compare`]. Two empty texts score 0 (never an echo).
pub fn text_similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (normalize_for_compare(a), normalize_for_compare(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    strsim::normalized_levenshtein(&a, &b)
}

/// True for texts too short for proximity-based echo matching: fewer than
/// 2 words or fewer than 8 characters after normalisation.
pub fn is_short_text(text: &str) -> bool {
    let norm = normalize_for_compare(text);
    norm.split(' ').count() < 2 || norm.chars().count() < 8
}

/// Removes `Me` segments that are echoes of overlapping `Others` segments.
/// Short texts (see [`is_short_text`]) must truly overlap, since a quick
/// "ok" reply to an "ok" is common and is not an echo.
/// Order of the remaining segments is preserved.
pub fn remove_echo(segments: Vec<Segment>, config: &EchoConfig) -> Vec<Segment> {
    let others: Vec<&Segment> = segments
        .iter()
        .filter(|s| s.speaker == Speaker::Others)
        .collect();
    let is_echo = |m: &Segment| {
        others.iter().any(|o| {
            let close = if is_short_text(&m.text) || is_short_text(&o.text) {
                overlaps(m, o)
            } else {
                near(m, o, config.window_ms)
            };
            close && text_similarity(&m.text, &o.text) >= config.min_similarity
        })
    };
    let keep: Vec<bool> = segments
        .iter()
        .map(|s| s.speaker != Speaker::Me || !is_echo(s))
        .collect();
    segments
        .into_iter()
        .zip(keep)
        .filter_map(|(s, k)| k.then_some(s))
        .collect()
}

/// True if the two intervals truly overlap in time.
fn overlaps(a: &Segment, b: &Segment) -> bool {
    a.start_ms < b.end_ms && b.start_ms < a.end_ms
}

/// True if the two intervals overlap or are at most `window_ms` apart.
fn near(a: &Segment, b: &Segment, window_ms: Millis) -> bool {
    a.start_ms <= b.end_ms.saturating_add(window_ms)
        && b.start_ms <= a.end_ms.saturating_add(window_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(sp: Speaker, s: Millis, e: Millis, t: &str) -> Segment {
        Segment {
            speaker: sp,
            start_ms: s,
            end_ms: e,
            text: t.into(),
        }
    }
    fn me(s: Millis, e: Millis, t: &str) -> Segment {
        seg(Speaker::Me, s, e, t)
    }
    fn others(s: Millis, e: Millis, t: &str) -> Segment {
        seg(Speaker::Others, s, e, t)
    }
    fn run(v: Vec<Segment>) -> Vec<Segment> {
        remove_echo(v, &EchoConfig::default())
    }

    #[test]
    fn default_config() {
        let c = EchoConfig::default();
        assert_eq!(c.window_ms, 1_500);
        assert!((c.min_similarity - 0.8).abs() < f64::EPSILON);
    }

    #[test]
    fn similarity_ignores_case_and_punctuation() {
        assert!((text_similarity("Chào anh!", "chào anh") - 1.0).abs() < f64::EPSILON);
        assert_eq!(text_similarity("", "..."), 0.0);
    }

    #[test]
    fn similarity_respects_diacritics() {
        assert!(text_similarity("mà", "ma") < 1.0);
    }

    #[test]
    fn drops_overlapping_echo_of_others() {
        let out = run(vec![
            others(1_000, 4_000, "Chúng ta sẽ release vào thứ Sáu."),
            me(1_200, 4_100, "chúng ta sẽ release vào thứ sáu"),
        ]);
        assert_eq!(
            out,
            vec![others(1_000, 4_000, "Chúng ta sẽ release vào thứ Sáu.")]
        );
    }

    #[test]
    fn drops_slightly_misheard_echo() {
        let out = run(vec![
            others(1_000, 4_000, "chúng ta sẽ release vào thứ sáu"),
            me(1_200, 4_100, "chúng ta sẽ release vào thứ sáo"),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].speaker, Speaker::Others);
    }

    #[test]
    fn keeps_different_overlapping_speech() {
        let input = vec![
            others(1_000, 4_000, "chúng ta sẽ release vào thứ sáu"),
            me(1_500, 3_000, "không, em nghĩ là thứ hai"),
        ];
        assert_eq!(run(input.clone()), input);
    }

    #[test]
    fn window_edges_inclusive_and_exclusive() {
        // gap of exactly 1500 ms counts as overlap
        let out = run(vec![
            others(0, 1_000, "xin chào"),
            me(2_500, 3_000, "xin chào"),
        ]);
        assert_eq!(out.len(), 1);
        // gap of 1501 ms is too far
        let out = run(vec![
            others(0, 1_000, "xin chào"),
            me(2_501, 3_000, "xin chào"),
        ]);
        assert_eq!(out.len(), 2);
        // me before others, gap 1501 ms
        let out = run(vec![
            me(0, 1_000, "xin chào"),
            others(2_501, 3_000, "xin chào"),
        ]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn short_reply_close_in_time_is_kept() {
        // "OK" from the other side, then the user genuinely answers "ok".
        let input = vec![others(0, 500, "OK."), me(1_000, 1_400, "ok")];
        assert_eq!(run(input.clone()), input);
    }

    #[test]
    fn short_echo_with_real_overlap_is_dropped() {
        let out = run(vec![others(0, 800, "OK."), me(100, 700, "ok")]);
        assert_eq!(out, vec![others(0, 800, "OK.")]);
    }

    #[test]
    fn short_text_threshold() {
        assert!(is_short_text("ok"));
        assert!(is_short_text("vâng ạ"));
        assert!(is_short_text("xinchào"));
        assert!(!is_short_text("xin chào"));
    }

    #[test]
    fn never_drops_others_segments() {
        let input = vec![others(0, 1_000, "ok"), others(0, 1_000, "ok")];
        assert_eq!(run(input.clone()), input);
    }

    #[test]
    fn me_vs_me_is_not_echo() {
        let input = vec![me(0, 1_000, "ok"), me(0, 1_000, "ok")];
        assert_eq!(run(input.clone()), input);
    }

    #[test]
    fn empty_input() {
        assert!(run(vec![]).is_empty());
    }
}
