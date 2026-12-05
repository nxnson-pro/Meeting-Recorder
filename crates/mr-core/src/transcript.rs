//! Transcript segments: offsetting per-chunk whisper output, merging the two
//! tracks, coalescing and plain-text rendering.

use serde::{Deserialize, Serialize};

use crate::clock::{format_hms, Millis};

/// Which track a segment came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    /// Microphone track (the user).
    Me,
    /// System audio track (other participants).
    Others,
}

impl Speaker {
    /// User-facing Vietnamese label.
    pub fn label(self) -> &'static str {
        match self {
            Speaker::Me => "Tôi",
            Speaker::Others => "Người khác",
        }
    }
}

/// Longest speaker name kept, in characters.
pub const MAX_SPEAKER_NAME_CHARS: usize = 40;

/// Names the user gave the two speakers; empty means the default label.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeakerNames {
    pub me: String,
    pub others: String,
}

impl SpeakerNames {
    /// The name shown for `speaker` (the default label when none was given).
    pub fn label(&self, speaker: Speaker) -> &str {
        let name = match speaker {
            Speaker::Me => self.me.trim(),
            Speaker::Others => self.others.trim(),
        };
        if name.is_empty() {
            speaker.label()
        } else {
            name
        }
    }

    pub fn is_default(&self) -> bool {
        self.me.trim().is_empty() && self.others.trim().is_empty()
    }
}

/// One line, no control characters, no `:`/`[`/`]` (they delimit transcript lines), no
/// `"`/`<`/`>` (names go into the LLM prompt in quotes),
/// at most [`MAX_SPEAKER_NAME_CHARS`] characters.
pub fn clean_speaker_name(name: &str) -> String {
    let flat: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, ':' | '[' | ']' | '"' | '<' | '>'))
        .collect();
    flat.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_SPEAKER_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Rewrites the speaker of each `[HH:MM:SS] Label: text` line from the default labels
/// to `names`. Other lines are kept as they are.
pub fn relabel_plain_text(text: &str, names: &SpeakerNames) -> String {
    if names.is_default() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        out.push_str(&relabel_line(line, names));
    }
    out
}

fn relabel_line(line: &str, names: &SpeakerNames) -> String {
    let Some(close) = line.find("] ") else {
        return line.to_owned();
    };
    if !line.starts_with('[') {
        return line.to_owned();
    }
    let (head, rest) = line.split_at(close + 2);
    for speaker in [Speaker::Me, Speaker::Others] {
        if let Some(body) = rest
            .strip_prefix(speaker.label())
            .and_then(|b| b.strip_prefix(':'))
        {
            return format!("{head}{}:{body}", names.label(speaker));
        }
    }
    line.to_owned()
}

/// A transcript segment on the meeting timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub speaker: Speaker,
    pub start_ms: Millis,
    pub end_ms: Millis,
    pub text: String,
}

/// A segment as produced by whisper, relative to the start of its chunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawSegment {
    pub start_ms: Millis,
    pub end_ms: Millis,
    pub text: String,
}

/// Converts chunk-relative whisper output into timeline segments.
///
/// Timeline time = `chunk_start_ms + raw + sync_offset_ms`, clamped at 0.
/// Whitespace (including newlines) is flattened to single spaces; segments with empty text are dropped. `end_ms` is never
/// earlier than `start_ms`.
pub fn offset_segments(
    raw: &[RawSegment],
    speaker: Speaker,
    chunk_start_ms: Millis,
    sync_offset_ms: i64,
) -> Vec<Segment> {
    let place = |t: Millis| -> Millis {
        let v = i128::from(chunk_start_ms) + i128::from(t) + i128::from(sync_offset_ms);
        Millis::try_from(v.max(0)).unwrap_or(Millis::MAX)
    };
    raw.iter()
        .filter_map(|r| {
            let text = r.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if text.is_empty() {
                return None;
            }
            let start_ms = place(r.start_ms);
            Some(Segment {
                speaker,
                start_ms,
                end_ms: place(r.end_ms).max(start_ms),
                text,
            })
        })
        .collect()
}

/// Merges both tracks into one timeline sorted by start (then end) time.
/// Ties keep `mic` before `system`.
pub fn merge(mic: Vec<Segment>, system: Vec<Segment>) -> Vec<Segment> {
    let mut all = mic;
    all.extend(system);
    // Stable sort: equal keys keep insertion order, i.e. mic first.
    all.sort_by_key(|s| (s.start_ms, s.end_ms));
    all
}

/// Limits for [`coalesce`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoalesceConfig {
    /// Maximum silence between two segments to join them.
    pub max_gap_ms: Millis,
    /// A joined segment never spans more than this.
    pub max_len_ms: Millis,
    /// A joined segment never has more characters than this.
    pub max_chars: usize,
}

impl Default for CoalesceConfig {
    fn default() -> Self {
        Self {
            max_gap_ms: 1_000,
            max_len_ms: 60_000,
            max_chars: 1_000,
        }
    }
}

/// Joins consecutive segments of the same speaker when the silence between
/// them is at most `max_gap_ms` (overlap counts as zero gap), as long as the
/// result stays within `max_len_ms` and `max_chars`; otherwise a new segment
/// starts. Input should be sorted (see [`merge`]).
pub fn coalesce(segments: Vec<Segment>, config: &CoalesceConfig) -> Vec<Segment> {
    let max_gap_ms = config.max_gap_ms;
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    for seg in segments {
        match out.last_mut() {
            Some(prev)
                if prev.speaker == seg.speaker
                    && seg.start_ms.saturating_sub(prev.end_ms) <= max_gap_ms
                    && prev.end_ms.max(seg.end_ms) - prev.start_ms <= config.max_len_ms
                    && prev.text.chars().count() + 1 + seg.text.chars().count()
                        <= config.max_chars =>
            {
                prev.end_ms = prev.end_ms.max(seg.end_ms);
                prev.text.push(' ');
                prev.text.push_str(&seg.text);
            }
            _ => out.push(seg),
        }
    }
    out
}

/// Renders `[HH:MM:SS] Label: text` lines, each terminated by `\n`.
pub fn to_plain_text(segments: &[Segment]) -> String {
    segments
        .iter()
        .map(|s| {
            format!(
                "[{}] {}: {}\n",
                format_hms(s.start_ms),
                s.speaker.label(),
                s.text
            )
        })
        .collect()
}

#[cfg(test)]
#[path = "transcript_tests.rs"]
mod tests;
