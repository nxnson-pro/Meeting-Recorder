//! Whisper hallucination filter.
//!
//! Whisper tends to (a) loop the same sentence many times on silence/noise
//! and (b) emit YouTube-outro phrases learnt from training data. Both are
//! removed here.

use crate::clock::Millis;
use crate::text::normalize_for_compare;
use crate::transcript::{Segment, Speaker};

/// Phrases whisper hallucinates on silence. Matched (after normalisation) as
/// substrings of short segments only.
pub const BLACKLIST: &[&str] = &[
    "hãy subscribe cho kênh",
    "hãy đăng ký kênh",
    "đăng ký kênh để ủng hộ",
    "cảm ơn các bạn đã theo dõi",
    "cảm ơn các bạn đã xem",
    "ghiền mì gõ",
    "thanks for watching",
    "thank you for watching",
    "please subscribe",
    "subtitles by the amara org community",
];

/// Blacklisted phrases are only dropped from segments shorter than this.
pub const BLACKLIST_MAX_DURATION_MS: Millis = 4_000;

/// YouTube-outro phrases that essentially never occur in a work meeting: dropped from
/// segments up to [`STRONG_BLACKLIST_MAX_DURATION_MS`] long (whisper pads them into
/// longer sentences on trailing silence).
pub const STRONG_BLACKLIST: &[&str] = &[
    "đăng ký kênh",
    "subscribe cho kênh",
    "like và subscribe",
    "like share và subscribe",
    "bấm chuông thông báo",
    "nhấn chuông thông báo",
];

/// Outro phrases dropped sentence by sentence from segments of any length (see
/// [`strip_outro_sentences`]). Narrower than [`STRONG_BLACKLIST`]: "đăng ký kênh" can be
/// real meeting talk ("đăng ký kênh thanh toán").
pub const OUTRO_PHRASES: &[&str] = &[
    "subscribe cho kênh",
    "like và subscribe",
    "like share và subscribe",
    "bấm chuông thông báo",
    "nhấn chuông thông báo",
    "ghiền mì gõ",
    "không bỏ lỡ những video",
];

/// A sentence with an [`OUTRO_PHRASES`] phrase is dropped when it has at most this many
/// words (or repeats the phrase).
pub const OUTRO_SENTENCE_MAX_WORDS: usize = 25;

/// Upper bound for [`STRONG_BLACKLIST`] matches.
pub const STRONG_BLACKLIST_MAX_DURATION_MS: Millis = 15_000;

/// Repeats further apart than this (end to start) do not extend a run.
pub const MAX_REPEAT_GAP_MS: Millis = 2_000;

/// More than this many consecutive identical segments is a loop.
pub const MAX_CONSECUTIVE_REPEATS: usize = 3;

/// True if `segment` is short and contains a blacklisted phrase (see both lists).
pub fn is_blacklisted(segment: &Segment) -> bool {
    let duration = segment.end_ms.saturating_sub(segment.start_ms);
    if duration >= STRONG_BLACKLIST_MAX_DURATION_MS {
        return false;
    }
    let norm = normalize_for_compare(&segment.text);
    if STRONG_BLACKLIST.iter().any(|p| norm.contains(p)) {
        return true;
    }
    duration < BLACKLIST_MAX_DURATION_MS && BLACKLIST.iter().any(|p| norm.contains(p))
}

/// Removes hallucinations:
/// * a run of more than [`MAX_CONSECUTIVE_REPEATS`] consecutive segments of
///   the same speaker with identical normalised text, each at most
///   [`MAX_REPEAT_GAP_MS`] after the previous one, keeps only the first;
///   runs up to the limit are kept intact;
/// * short segments containing a [`BLACKLIST`] phrase are dropped.
///
/// "Consecutive" is evaluated per speaker, because each track is transcribed
/// separately and the merged timeline interleaves them.
pub fn filter_hallucinations(segments: Vec<Segment>) -> Vec<Segment> {
    let norms: Vec<String> = segments
        .iter()
        .map(|s| normalize_for_compare(&s.text))
        .collect();
    let mut keep = vec![true; segments.len()];

    for speaker in [Speaker::Me, Speaker::Others] {
        let idx: Vec<usize> = (0..segments.len())
            .filter(|&i| segments[i].speaker == speaker)
            .collect();
        let mut run_start = 0;
        while run_start < idx.len() {
            let mut run_end = run_start + 1;
            while run_end < idx.len()
                && norms[idx[run_end]] == norms[idx[run_start]]
                && segments[idx[run_end]]
                    .start_ms
                    .saturating_sub(segments[idx[run_end - 1]].end_ms)
                    <= MAX_REPEAT_GAP_MS
            {
                run_end += 1;
            }
            if run_end - run_start > MAX_CONSECUTIVE_REPEATS {
                for &i in &idx[run_start + 1..run_end] {
                    keep[i] = false;
                }
            }
            run_start = run_end;
        }
    }

    segments
        .into_iter()
        .zip(keep)
        .filter_map(|(s, k)| (k && !is_blacklisted(&s)).then_some(s))
        .filter_map(strip_outro_sentences)
        .collect()
}

/// Whisper also pads silence into long segments of YouTube outros ("Hãy subscribe cho
/// kênh … Hãy subscribe cho kênh …"), sometimes glued to real speech. Drops each sentence
/// that has an [`OUTRO_PHRASES`] phrase and is short or repeats it; `None` if nothing is
/// left.
pub fn strip_outro_sentences(mut segment: Segment) -> Option<Segment> {
    let is_outro = |sentence: &str| {
        let norm = normalize_for_compare(sentence);
        let hits: usize = STRONG_BLACKLIST
            .iter()
            .map(|p| norm.matches(p).count())
            .sum();
        hits > 0 && (hits >= 2 || norm.split(' ').count() <= OUTRO_SENTENCE_MAX_WORDS)
    };
    let norm = normalize_for_compare(&segment.text);
    if !OUTRO_PHRASES.iter().any(|p| norm.contains(p)) {
        return Some(segment);
    }
    let kept: Vec<&str> = sentences(&segment.text)
        .into_iter()
        .filter(|s| !is_outro(s))
        .collect();
    let text = kept.join(" ").trim().to_owned();
    if normalize_for_compare(&text).is_empty() {
        return None;
    }
    segment.text = text;
    Some(segment)
}

/// Sentences of `text`, each with its closing `.`, `!`, `?` or `…`.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if matches!(c, '.' | '!' | '?' | '…') {
            let end = i + c.len_utf8();
            if text[end..].starts_with(char::is_whitespace) || end == text.len() {
                out.push(text[start..end].trim());
                start = end;
            }
        }
    }
    out.push(text[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(sp: Speaker, s: Millis, t: &str) -> Segment {
        Segment {
            speaker: sp,
            start_ms: s,
            end_ms: s + 1_000,
            text: t.into(),
        }
    }
    fn me(s: Millis, t: &str) -> Segment {
        seg(Speaker::Me, s, t)
    }
    fn texts(v: &[Segment]) -> Vec<&str> {
        v.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn long_outro_segments_are_dropped_and_real_speech_is_kept() {
        let long = |t: &str| Segment {
            speaker: Speaker::Me,
            start_ms: 0,
            end_ms: 60_000,
            text: t.into(),
        };
        // seen on a silent mic: unpunctuated loop, 60 s long
        let looped = "Kênh Gõ Để không bỏ lỡ nhé Hãy subscribe cho kênh Gõ Để không bỏ lỡ nhé \
                      Hãy subscribe cho kênh Gõ Để không bỏ lỡ nhé Hãy subscribe cho kênh Gõ Để khône.";
        assert_eq!(strip_outro_sentences(long(looped)), None);
        assert_eq!(
            strip_outro_sentences(long(
                "Các bạn hãy subscribe cho kênh Ghiền Mì Gõ Để không bỏ lỡ những video hấp dẫn"
            )),
            None
        );
        let mixed = "Hãy subscribe cho kênh Gõ Để không bỏ lỡ nhạc. Hãy subscribe cho kênh Gõ Để không bỏ lỡ nhạc. \
                     Nhưng Tuấn đang test đúng không? Tài liệu em update rồi.";
        assert_eq!(
            strip_outro_sentences(long(mixed))
                .map(|s| s.text)
                .as_deref(),
            Some("Nhưng Tuấn đang test đúng không? Tài liệu em update rồi.")
        );
        let normal = "Mình sẽ đăng ký kênh thanh toán VNPAY cho khách hàng doanh nghiệp tuần này.";
        assert_eq!(
            strip_outro_sentences(long(normal))
                .map(|s| s.text)
                .as_deref(),
            Some(normal)
        );
    }

    #[test]
    fn blacklist_entries_are_already_normalised() {
        for p in BLACKLIST
            .iter()
            .chain(STRONG_BLACKLIST)
            .chain(OUTRO_PHRASES)
        {
            assert_eq!(normalize_for_compare(p), *p);
        }
    }

    #[test]
    fn widely_spaced_repeats_are_not_a_loop() {
        // A real conversation: "Vâng" every 10 s is genuine, not a loop.
        let input: Vec<Segment> = (0..6).map(|i| me(i * 10_000, "Vâng.")).collect();
        assert_eq!(filter_hallucinations(input.clone()), input);
    }

    #[test]
    fn repeat_gap_boundary() {
        // gaps of exactly MAX_REPEAT_GAP_MS still count as a loop
        let at = |i: u64| i * (1_000 + MAX_REPEAT_GAP_MS);
        let input: Vec<Segment> = (0..4).map(|i| me(at(i), "lặp")).collect();
        assert_eq!(filter_hallucinations(input).len(), 1);
        // one wider gap breaks the run into 2 + 2 -> all kept
        let input = vec![
            me(0, "lặp"),
            me(1_000, "lặp"),
            me(5_001, "lặp"),
            me(6_001, "lặp"),
        ];
        assert_eq!(filter_hallucinations(input).len(), 4);
    }

    #[test]
    fn three_repeats_are_kept() {
        let input = vec![me(0, "ok"), me(1_000, "OK."), me(2_000, "ok")];
        assert_eq!(filter_hallucinations(input.clone()), input);
    }

    #[test]
    fn more_than_three_repeats_keep_only_first() {
        let input = vec![
            me(0, "Cảm ơn."),
            me(1_000, "cảm ơn"),
            me(2_000, "cảm ơn"),
            me(3_000, "cảm ơn"),
            me(4_000, "tiếp theo"),
        ];
        let out = filter_hallucinations(input);
        assert_eq!(texts(&out), ["Cảm ơn.", "tiếp theo"]);
        assert_eq!(out[0].start_ms, 0);
    }

    #[test]
    fn repeats_are_tracked_per_speaker_across_interleaving() {
        let o = |s, t| seg(Speaker::Others, s, t);
        let input = vec![
            me(0, "a"),
            o(500, "x"),
            me(1_000, "a"),
            o(1_500, "y"),
            me(2_000, "a"),
            me(3_000, "a"),
        ];
        assert_eq!(texts(&filter_hallucinations(input)), ["a", "x", "y"]);
    }

    #[test]
    fn separate_runs_are_independent() {
        let mut input: Vec<Segment> = (0..4).map(|i| me(i * 1_000, "lặp")).collect();
        input.push(me(5_000, "khác"));
        input.extend((6..10).map(|i| me(i * 1_000, "lặp")));
        assert_eq!(texts(&filter_hallucinations(input)), ["lặp", "khác", "lặp"]);
    }

    #[test]
    fn short_blacklisted_segments_are_dropped() {
        for phrase in [
            "Hãy subscribe cho kênh Ghiền Mì Gõ để không bỏ lỡ",
            "Thanks for watching!",
            "Cảm ơn các bạn đã theo dõi.",
        ] {
            assert!(
                filter_hallucinations(vec![me(0, phrase)]).is_empty(),
                "{phrase}"
            );
        }
    }

    #[test]
    fn long_segment_with_blacklisted_phrase_is_kept() {
        let s = Segment {
            speaker: Speaker::Others,
            start_ms: 0,
            end_ms: BLACKLIST_MAX_DURATION_MS,
            text: "thanks for watching the demo, now let's discuss the API".into(),
        };
        assert!(!is_blacklisted(&s));
        assert_eq!(filter_hallucinations(vec![s.clone()]), vec![s]);
    }

    #[test]
    fn padded_channel_outro_is_dropped() {
        // seen on real trailing silence (≈9 s segment)
        let s = Segment {
            speaker: Speaker::Me,
            start_ms: 29_000,
            end_ms: 38_000,
            text: "Nếu không, đăng ký kênh của các bộ phim và đăng ký kênh để xem lại.".into(),
        };
        assert!(filter_hallucinations(vec![s]).is_empty());
        let long = Segment {
            speaker: Speaker::Me,
            start_ms: 0,
            end_ms: STRONG_BLACKLIST_MAX_DURATION_MS,
            text: "đăng ký kênh".into(),
        };
        assert!(!is_blacklisted(&long));
    }

    #[test]
    fn normal_speech_is_kept() {
        let input = vec![me(0, "Cảm ơn anh, em sẽ gửi báo cáo")];
        assert_eq!(filter_hallucinations(input.clone()), input);
    }

    #[test]
    fn empty_input() {
        assert!(filter_hallucinations(vec![]).is_empty());
    }
}
