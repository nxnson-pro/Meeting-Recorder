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
    "đăng kí kênh",
    "đăng kí cho kênh",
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
    "gõ để không bỏ lỡ",
    "hãy đăng ký kênh",
    "đăng ký kênh để ủng hộ",
    "ủng hộ kênh của mình",
    "đăng ký cho kênh",
    "đăng kí cho kênh",
    "hãy đăng kí kênh",
    "cảm ơn các bạn đã theo dõi",
    "đã theo dõi và hẹn gặp lại",
    "trong những video tiếp theo",
    "những video tiếp theo",
    "nhiều video mới",
    "kênh lalaschool",
    "nhớ đăng ký kênh",
    "đăng ký kênh để nhận",
    "hãy subscribe cho",
    "thank you so much for joining",
    "các bạn có thể nhận thêm",
    "kênh la school",
    "những video mới nhất",
    "nhận thêm những video",
    "video hấp dẫn",
];

/// A word repeated more often than this in a row ("môr, môr, môr, …") is a loop.
pub const MAX_WORD_REPEATS: usize = 3;

/// A sentence with an [`OUTRO_PHRASES`] phrase is dropped when it has at most this many
/// words (or repeats the phrase).
pub const OUTRO_SENTENCE_MAX_WORDS: usize = 25;
/// Words an outro's clause may open with before its phrase ("Các bạn có thể nhận thêm").
const OUTRO_CLAUSE_LEAD: usize = 6;
/// Longest phrase [`collapse_block_loops`] looks for.
const MAX_LOOP_BLOCK: usize = 12;
/// Fewest words worth keeping in front of an outro glued to real speech.
const MIN_SPEECH_WORDS: usize = 4;

/// A mic segment at least this long with at most [`SPARSE_MAX_WORDS`] words, spoken
/// slower than one word per [`SPARSE_MS_PER_WORD`], is whisper filling noise or a far-off
/// echo ("I don't know," over 18 s of a quiet mic), not speech. Only whisper's own
/// segments are judged: it never makes one longer than [`SPARSE_MAX_DURATION_MS`].
const SPARSE_MIN_DURATION_MS: Millis = 15_000;
const SPARSE_MAX_DURATION_MS: Millis = 30_000;
const SPARSE_MAX_WORDS: usize = 6;
const SPARSE_MS_PER_WORD: Millis = 2_500;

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
        .filter_map(collapse_loops)
        .filter_map(strip_outro_sentences)
        .filter(|s| !is_sparse(s))
        .collect()
}

/// A few words stretched over a long mic segment (see [`SPARSE_MIN_DURATION_MS`]).
fn is_sparse(segment: &Segment) -> bool {
    let duration = segment.end_ms.saturating_sub(segment.start_ms);
    let words = segment.text.split_whitespace().count();
    segment.speaker == Speaker::Me
        && (SPARSE_MIN_DURATION_MS..=SPARSE_MAX_DURATION_MS).contains(&duration)
        && words <= SPARSE_MAX_WORDS
        && (words as Millis).saturating_mul(SPARSE_MS_PER_WORD) < duration
}

/// Whisper loops inside one segment too: the same word ("cái... cái... cái...") or the
/// same sentence back to back. Keeps one copy; drops the segment if only a lone looped word
/// (and at most one other word) is left.
pub fn collapse_loops(mut segment: Segment) -> Option<Segment> {
    let words: Vec<&str> = segment.text.split_whitespace().collect();
    let key = |w: &str| normalize_for_compare(w);
    let mut kept: Vec<&str> = Vec::with_capacity(words.len());
    let mut looped = false;
    let mut i = 0;
    while i < words.len() {
        let k = key(words[i]);
        let mut j = i + 1;
        while j < words.len() && !k.is_empty() && key(words[j]) == k {
            j += 1;
        }
        if j - i > MAX_WORD_REPEATS {
            looped = true;
            kept.push(words[i]);
        } else {
            kept.extend(&words[i..j]);
        }
        i = j;
    }
    let (kept, block_looped) = collapse_block_loops(&kept);
    looped |= block_looped;
    let text = kept.join(" ");
    // the same sentence twice or more in a row
    let mut sentences_kept: Vec<&str> = Vec::new();
    for sentence in sentences(&text) {
        let same = sentences_kept
            .last()
            .is_some_and(|prev| normalize_for_compare(prev) == normalize_for_compare(sentence));
        if same {
            looped = true;
        } else {
            sentences_kept.push(sentence);
        }
    }
    let text = sentences_kept.join(" ");
    if looped && normalize_for_compare(&text).split(' ').count() <= 2 {
        return None;
    }
    segment.text = text;
    Some(segment)
}

/// A run of the same 2–[`MAX_LOOP_BLOCK`]-word phrase more than [`MAX_WORD_REPEATS`]
/// times with no full stop ("Gõ Để không bỏ lỡ … Gõ Để không bỏ lỡ …") keeps one copy;
/// a cut-off copy at the end of the run goes too.
fn collapse_block_loops<'a>(words: &[&'a str]) -> (Vec<&'a str>, bool) {
    let keys: Vec<String> = words.iter().map(|w| normalize_for_compare(w)).collect();
    let mut out = Vec::with_capacity(words.len());
    let mut looped = false;
    let mut i = 0;
    'outer: while i < words.len() {
        for n in 2..=MAX_LOOP_BLOCK {
            let mut reps = 1;
            while i + (reps + 1) * n <= words.len()
                && keys[i + reps * n..i + (reps + 1) * n] == keys[i..i + n]
            {
                reps += 1;
            }
            if reps > MAX_WORD_REPEATS {
                looped = true;
                out.extend(&words[i..i + n]);
                let mut next = i + reps * n;
                // a truncated last copy
                let partial = (words.len() - next).min(n);
                if partial > 0 && keys[next..next + partial] == keys[i..i + partial] {
                    next += partial;
                }
                i = next;
                continue 'outer;
            }
        }
        out.push(words[i]);
        i += 1;
    }
    (out, looped)
}

/// Whisper also pads silence into long segments of YouTube outros ("Hãy subscribe cho
/// kênh … Hãy subscribe cho kênh …"), sometimes glued to real speech. Drops each sentence
/// that has an [`OUTRO_PHRASES`] phrase and is short or repeats it; `None` if nothing is
/// left.
pub fn strip_outro_sentences(mut segment: Segment) -> Option<Segment> {
    let is_outro = |sentence: &str| {
        let norm = normalize_for_compare(sentence);
        let hits: usize = OUTRO_PHRASES.iter().map(|p| norm.matches(p).count()).sum();
        hits > 0 && (hits >= 2 || norm.split(' ').count() <= OUTRO_SENTENCE_MAX_WORDS)
    };
    let norm = normalize_for_compare(&segment.text);
    if !OUTRO_PHRASES.iter().any(|p| norm.contains(p)) {
        return Some(segment);
    }
    let kept: Vec<String> = sentences(&segment.text)
        .into_iter()
        .filter_map(|s| {
            if !is_outro(s) {
                Some(s.to_owned())
            } else {
                speech_before_outro(s)
            }
        })
        .collect();
    let text = kept.join(" ").trim().to_owned();
    if normalize_for_compare(&text).is_empty() {
        return None;
    }
    segment.text = text;
    Some(segment)
}

/// Real speech that runs into an outro with no full stop between them ("… xong nó add vô
/// xong cái là Các bạn có thể nhận thêm những video mới nhất."): the words before the
/// outro's clause, if there are at least [`MIN_SPEECH_WORDS`] of them.
fn speech_before_outro(sentence: &str) -> Option<String> {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    let has_phrase = |ws: &[&str]| {
        let norm = normalize_for_compare(&ws.join(" "));
        OUTRO_PHRASES.iter().any(|p| norm.contains(p))
    };
    let hit_end = (0..words.len()).find(|&i| has_phrase(&words[..=i]))?;
    let hit_start = (0..=hit_end)
        .rev()
        .find(|&j| has_phrase(&words[j..=hit_end]))?;
    // outros open their clause with a capital ("Các bạn …", "Hãy …"): cut there if close
    let cut = (hit_start.saturating_sub(OUTRO_CLAUSE_LEAD)..=hit_start)
        .rev()
        .find(|&j| words[j].chars().next().is_some_and(char::is_uppercase))
        .unwrap_or(hit_start);
    let prefix = &words[..cut];
    let prefix_text = prefix.join(" ");
    let real_words = normalize_for_compare(&prefix_text)
        .split(' ')
        .filter(|w| !w.is_empty())
        .count();
    // a looped outro ("Kênh Gõ Để không bỏ lỡ nhé Hãy subscribe … Gõ Để không bỏ lỡ nhé")
    // repeats its own lead-in later on: that is no speech
    let tail = normalize_for_compare(&prefix[prefix.len().saturating_sub(3)..].join(" "));
    let rest = normalize_for_compare(&words[cut..].join(" "));
    if tail.is_empty() || rest.contains(&tail) {
        return None;
    }
    (real_words >= MIN_SPEECH_WORDS).then(|| {
        let trimmed = prefix_text.trim_end_matches([',', ' ']);
        format!("{trimmed}.")
    })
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
        // seen on the Teams track: 16 s, longer than the duration-limited lists allow
        assert_eq!(
            strip_outro_sentences(long("Các bạn hãy đăng ký kênh để ủng hộ kênh của mình nhé")),
            None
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
    fn loops_inside_a_segment_are_collapsed() {
        let one = |t: &str| collapse_loops(me(0, t)).map(|s| s.text);
        assert_eq!(one("Hệ môr, môr, môr, môr, môr, môr, môr."), None);
        assert_eq!(
            one("cái... cái... cái... cái... cái... Cái siêu-cell test cho phần này").as_deref(),
            Some("cái... siêu-cell test cho phần này")
        );
        assert_eq!(
            one("Chốt rồi nhé. Chốt rồi nhé. Còn phần discount thì sao?").as_deref(),
            Some("Chốt rồi nhé. Còn phần discount thì sao?")
        );
        // ordinary repetition is speech
        assert_eq!(
            one("Vâng vâng vâng, đúng rồi.").as_deref(),
            Some("Vâng vâng vâng, đúng rồi.")
        );
        assert_eq!(one("Ok.").as_deref(), Some("Ok."));
    }

    #[test]
    fn thanks_for_watching_outros_are_dropped() {
        for t in [
            "Cảm ơn các bạn đã theo dõi và hẹn gặp lại các bạn trong những video tiếp theo.",
            "Cảm ơn các bạn đã theo dõi và hẹn gặp lại. Cảm ơn các bạn đã theo dõi và hẹn gặp lại.",
            "Cảm ơn các bạn đã theo dõi và hẹn gặp lạng. Cảm ơn các bạn đã theo dõi và hẹn gặp lạng.",
            "Các bạn có thể nhận thêm những video mới nhất. Các bạn có thể nhận thêm những video mới nhất.",
        ] {
            let s = Segment {
                speaker: Speaker::Others,
                start_ms: 0,
                end_ms: 30_000,
                text: t.into(),
            };
            assert_eq!(filter_hallucinations(vec![s]), Vec::new(), "{t}");
        }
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
    #[test]
    fn real_speech_glued_to_an_outro_is_kept() {
        let mut text = String::from(
            "đúng rồi, cái khúc phức tạp đấy nó reside, nó detach, xong nó add vô xong cái là",
        );
        for _ in 0..40 {
            text.push_str(" cái");
        }
        text.push_str(" Các bạn có thể nhận thêm những video mới nhất, nhưng mà không thể nhận thêm những video mới nhất.");
        let out = filter_hallucinations(vec![Segment {
            speaker: Speaker::Others,
            start_ms: 0,
            end_ms: 38_000,
            text,
        }]);
        assert_eq!(
            texts(&out),
            ["đúng rồi, cái khúc phức tạp đấy nó reside, nó detach, xong nó add vô xong cái là cái."]
        );
    }
    #[test]
    fn a_looped_phrase_without_full_stops_is_collapsed() {
        let mut looped = "Gõ Để không bỏ lỡ nhận hộ kênh ".repeat(9);
        looped.push_str("Gõ Để không bỏ lỡ nh");
        assert!(filter_hallucinations(vec![me(0, &looped)]).is_empty());
        let kept = filter_hallucinations(vec![me(
            0,
            "Mình chốt lại nhé chốt lại nhé chốt lại nhé chốt lại nhé chốt lại nhé là thứ hai deploy",
        )]);
        assert_eq!(texts(&kept), ["Mình chốt lại nhé là thứ hai deploy"]);
    }

    fn span(sp: Speaker, start: Millis, end: Millis, t: &str) -> Segment {
        Segment {
            speaker: sp,
            start_ms: start,
            end_ms: end,
            text: t.into(),
        }
    }

    #[test]
    fn outros_seen_on_a_quiet_mic_are_dropped() {
        for text in [
            "Các bạn hãy đăng kí cho kênh lalaschool.",
            "Các bạn hãy đoàn ký kênh La School Để không bảo lỡ nhé",
            "Các bạn có thể tạo ra những video tiếp theo, để tạo ra những video tiếp theo.",
            "Các bạn có thể nhận thêm nhiều video mới nhé.",
            "Các bạn có thể nhớ đăng ký kênh để nhận thêm.",
            "Hãy subscribe cho kê nghe Gõ Để khône",
            "DEMOCRATIC SCREEPT: Thank you so much for joining us today.",
            "Các bạn có thể nhận thêm những bài hát của cơ hội,",
            "Các bạn có thể nhận thêm video đi xem.",
        ] {
            let out = filter_hallucinations(vec![span(Speaker::Me, 0, 30_000, text)]);
            assert!(out.is_empty(), "{text} -> {out:?}");
        }
    }

    #[test]
    fn a_few_words_over_a_long_segment_are_dropped() {
        let out = filter_hallucinations(vec![
            span(Speaker::Me, 0, 18_000, "I don't know,"),
            span(Speaker::Me, 20_000, 50_000, "I don't know, I don't know."),
        ]);
        assert!(out.is_empty(), "{out:?}");
        // the other side's track and joined (non-whisper) spans are not judged
        let kept = vec![
            span(Speaker::Others, 0, 18_000, "Ok anh"),
            span(Speaker::Me, 20_000, 60_000, "Dạ. Ok anh."),
        ];
        assert_eq!(filter_hallucinations(kept.clone()), kept);
    }

    #[test]
    fn short_or_dense_replies_are_kept() {
        let input = vec![
            span(Speaker::Me, 0, 1_000, "Dạ"),
            span(Speaker::Me, 2_000, 14_000, "Dạ đúng rồi anh"),
            span(
                Speaker::Me,
                10_000,
                30_000,
                "dạ cái này cái này để em đi confirm, đi check thật nha",
            ),
            span(Speaker::Others, 40_000, 52_000, "Ôi, à, lòng nhanh đấy"),
        ];
        assert_eq!(filter_hallucinations(input.clone()), input);
    }
}
