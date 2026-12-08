//! Map-reduce summarisation planning and LLM result handling.
//!
//! Long transcripts do not fit a local model's context, so they are split
//! into parts (never mid-line), each part is summarised ("map") into a
//! [`MapResult`], and the partial results are merged ("reduce").

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::text::normalize_for_compare;

/// Transcript token budget per LLM call that fits the 10k context (see `OllamaClient`)
/// once the prompt and output are accounted for.
pub const DEFAULT_PART_BUDGET_TOKENS: usize = 5_000;

/// LLM output larger than this is rejected without parsing.
pub const MAX_LLM_OUTPUT_BYTES: usize = 256 * 1024;

/// At most this many `{` positions are tried as JSON start candidates.
pub const MAX_JSON_CANDIDATES: usize = 64;

/// One action item.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(from = "ActionItemRepr")]
pub struct ActionItem {
    /// What has to be done.
    pub viec: String,
    /// Owner, only if stated in the meeting.
    pub nguoi_phu_trach: Option<String>,
    /// Deadline, only if stated in the meeting.
    pub han: Option<String>,
}

/// Accepts either a full object or a plain string (just the task).
#[derive(Deserialize)]
#[serde(untagged)]
enum ActionItemRepr {
    Text(String),
    Full {
        #[serde(default, deserialize_with = "crate::lenient::string")]
        viec: String,
        #[serde(default)]
        nguoi_phu_trach: Option<String>,
        #[serde(default)]
        han: Option<String>,
    },
}

impl From<ActionItemRepr> for ActionItem {
    fn from(r: ActionItemRepr) -> Self {
        match r {
            ActionItemRepr::Text(viec) => ActionItem {
                viec,
                nguoi_phu_trach: None,
                han: None,
            },
            ActionItemRepr::Full {
                viec,
                nguoi_phu_trach,
                han,
            } => ActionItem {
                viec,
                nguoi_phu_trach,
                han,
            },
        }
    }
}

/// Detailed points about one topic of the meeting.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TopicNotes {
    /// Short topic name.
    #[serde(deserialize_with = "crate::lenient::string")]
    pub chu_de: String,
    /// Concrete points: positions, figures, options and why, who does what.
    #[serde(deserialize_with = "crate::lenient::list")]
    pub y: Vec<String>,
    /// What was agreed on this topic (also listed in `quyet_dinh`).
    #[serde(deserialize_with = "crate::lenient::list")]
    pub chot: Vec<String>,
}

/// Structured summary returned by the LLM (for one part or the whole meeting).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MapResult {
    /// Short prose summary.
    #[serde(deserialize_with = "crate::lenient::string")]
    pub tom_tat: String,
    /// Decisions made.
    #[serde(deserialize_with = "crate::lenient::list")]
    pub quyet_dinh: Vec<String>,
    /// Action items.
    #[serde(deserialize_with = "crate::lenient::list")]
    pub viec_can_lam: Vec<ActionItem>,
    /// Open questions.
    #[serde(deserialize_with = "crate::lenient::list")]
    pub cau_hoi_mo: Vec<String>,
    /// Main topics.
    #[serde(deserialize_with = "crate::lenient::list")]
    pub chu_de: Vec<String>,
    /// Items of the template's extra section (see `template::MeetingType`).
    #[serde(
        deserialize_with = "crate::lenient::list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub muc_rieng: Vec<String>,
    /// Detailed points grouped by topic (the body of the copyable recap).
    #[serde(deserialize_with = "crate::lenient::list")]
    pub noi_dung: Vec<TopicNotes>,
}

/// How to summarise a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SummaryPlan {
    /// The whole transcript fits in one call.
    Single(String),
    /// Summarise each part, then reduce.
    MapReduce { parts: Vec<String> },
}

/// Rough token estimate for mixed Vietnamese/English: `ceil(chars / 2.5)`.
pub fn estimate_tokens(text: &str) -> usize {
    (text.chars().count() * 2).div_ceil(5)
}

/// Splits transcript lines into parts whose estimated tokens are at most
/// `budget_tokens` (guaranteed for `budget_tokens >= 1`). Lines are kept
/// whole when they fit; a line over budget is hard-split at word
/// boundaries. Blank lines are dropped; each kept line ends with `\n`.
pub fn split_into_parts(transcript: &str, budget_tokens: usize) -> Vec<String> {
    let tokens_for = |chars: usize| (chars * 2).div_ceil(5);
    // Longest content (excluding the newline) that fits the budget.
    let max_line_chars = (budget_tokens * 5 / 2).saturating_sub(1).max(1);
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut current_chars = 0usize;
    let pieces = transcript
        .lines()
        .filter(|l| !l.trim().is_empty())
        .flat_map(|l| split_line(l, max_line_chars));
    for line in pieces {
        let line_chars = line.chars().count() + 1; // + newline
        if current_chars > 0 && tokens_for(current_chars + line_chars) > budget_tokens {
            parts.push(std::mem::take(&mut current));
            current_chars = 0;
        }
        current.push_str(&line);
        current.push('\n');
        current_chars += line_chars;
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// Splits one line into pieces of at most `max_chars` characters, breaking
/// at whitespace when possible and inside a word only when the word alone is
/// too long. A line that already fits is returned unchanged.
fn split_line(line: &str, max_chars: usize) -> Vec<String> {
    if line.chars().count() <= max_chars {
        return vec![line.to_string()];
    }
    let mut pieces = Vec::new();
    let mut cur = String::new();
    let mut cur_chars = 0usize;
    for word in line.split_whitespace() {
        let chars: Vec<char> = word.chars().collect();
        for chunk in chars.chunks(max_chars) {
            let needed = if cur_chars == 0 {
                chunk.len()
            } else {
                cur_chars + 1 + chunk.len()
            };
            if cur_chars > 0 && needed > max_chars {
                pieces.push(std::mem::take(&mut cur));
                cur_chars = 0;
            }
            if cur_chars > 0 {
                cur.push(' ');
                cur_chars += 1;
            }
            cur.extend(chunk);
            cur_chars += chunk.len();
        }
    }
    if !cur.is_empty() {
        pieces.push(cur);
    }
    pieces
}

/// Chooses single-shot or map-reduce summarisation.
pub fn plan_summary(transcript: &str, budget_tokens: usize) -> SummaryPlan {
    if estimate_tokens(transcript) <= budget_tokens {
        SummaryPlan::Single(transcript.to_string())
    } else {
        SummaryPlan::MapReduce {
            parts: split_into_parts(transcript, budget_tokens),
        }
    }
}

/// Parses LLM output into a [`MapResult`], tolerating markdown fences and
/// prose before/after the JSON object. Strings are trimmed, empty list
/// entries removed, and empty owner/deadline become `None`.
pub fn parse_map_result(raw: &str) -> Result<MapResult> {
    const KEYS: [&str; 6] = [
        "noi_dung",
        "tom_tat",
        "quyet_dinh",
        "viec_can_lam",
        "cau_hoi_mo",
        "chu_de",
    ];
    if raw.len() > MAX_LLM_OUTPUT_BYTES {
        return Err(CoreError::TooLarge {
            limit: MAX_LLM_OUTPUT_BYTES,
        });
    }
    let mut last_err = "no JSON object found".to_string();
    for (i, _) in raw.match_indices('{').take(MAX_JSON_CANDIDATES) {
        let mut stream =
            serde_json::Deserializer::from_str(&raw[i..]).into_iter::<serde_json::Value>();
        let Some(Ok(value)) = stream.next() else {
            continue;
        };
        let Some(obj) = value.as_object() else {
            continue;
        };
        if !KEYS.iter().any(|k| obj.contains_key(*k)) {
            continue;
        }
        match serde_json::from_value::<MapResult>(value) {
            Ok(r) => return Ok(clean(r)),
            Err(e) => last_err = crate::error::json_error_summary(&e),
        }
    }
    Err(CoreError::InvalidLlmOutput(last_err))
}

fn clean_list(v: Vec<String>) -> Vec<String> {
    v.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Values a model writes instead of leaving a field empty.
pub const NO_VALUE: &[&str] = &[
    "null",
    "none",
    "n/a",
    "na",
    "-",
    "—",
    "không",
    "không có",
    "không rõ",
    "chưa rõ",
    "chưa có",
];

/// True for an empty value or a placeholder from [`NO_VALUE`].
pub fn is_no_value(s: &str) -> bool {
    let t = s.trim().trim_end_matches('.').to_lowercase();
    t.is_empty() || NO_VALUE.contains(&t.as_str())
}

fn clean_opt(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !is_no_value(s))
}

fn clean(r: MapResult) -> MapResult {
    MapResult {
        muc_rieng: clean_list(r.muc_rieng),
        tom_tat: r.tom_tat.trim().to_string(),
        quyet_dinh: clean_list(r.quyet_dinh),
        viec_can_lam: r
            .viec_can_lam
            .into_iter()
            .map(|a| ActionItem {
                viec: a.viec.trim().to_string(),
                nguoi_phu_trach: clean_opt(a.nguoi_phu_trach),
                han: clean_opt(a.han),
            })
            .filter(|a| !a.viec.is_empty())
            .collect(),
        cau_hoi_mo: clean_list(r.cau_hoi_mo),
        chu_de: clean_list(r.chu_de),
        noi_dung: r
            .noi_dung
            .into_iter()
            .map(|t| TopicNotes {
                chu_de: t.chu_de.trim().to_string(),
                y: clean_list(t.y),
                chot: clean_list(t.chot)
                    .into_iter()
                    .map(drop_agreed_prefix)
                    .collect(),
            })
            .filter(|t| !t.chu_de.is_empty() && !(t.y.is_empty() && t.chot.is_empty()))
            .collect(),
    }
}

/// "Đã chốt mức 5%" -> "Mức 5%": the note already shows these under "Đã chốt".
fn drop_agreed_prefix(item: String) -> String {
    const PREFIXES: [&str; 6] = [
        "đã chốt",
        "chốt",
        "đã thống nhất",
        "thống nhất",
        "hai bên thống nhất",
        "hai bên đã thống nhất",
    ];
    let lower = item.to_lowercase();
    let Some(p) = PREFIXES
        .iter()
        .filter(|p| lower.starts_with(**p))
        .max_by_key(|p| p.len())
    else {
        return item;
    };
    // the lower-case prefix has the same byte length as the original here (Vietnamese
    // letters lower-case to letters of the same length)
    let rest = item
        .get(p.len()..)
        .unwrap_or("")
        .trim_start_matches([':', ' ', ','])
        .trim_start_matches("là ");
    let mut chars = rest.chars();
    match chars.next() {
        Some(first) if rest.chars().count() >= 3 => first.to_uppercase().chain(chars).collect(),
        _ => item,
    }
}

/// Merges partial results: summaries are joined by blank lines; list items
/// are de-duplicated case/punctuation-insensitively keeping the first form;
/// duplicate action items fill in a missing owner/deadline from later ones.
/// The model's consolidation of the part summaries, unless it lost them: a result without a
/// summary, or without topic details the parts had, gives way to the mechanical `merged`;
/// otherwise any field it left empty is taken from `merged`.
pub fn keep_consolidated(reduced: MapResult, merged: MapResult) -> MapResult {
    let hollow = reduced.tom_tat.trim().is_empty()
        || (reduced.noi_dung.is_empty() && !merged.noi_dung.is_empty());
    if hollow {
        return merged;
    }
    fn fill<T>(kept: Vec<T>, lost: Vec<T>) -> Vec<T> {
        if kept.is_empty() {
            lost
        } else {
            kept
        }
    }
    MapResult {
        tom_tat: reduced.tom_tat,
        quyet_dinh: fill(reduced.quyet_dinh, merged.quyet_dinh),
        viec_can_lam: fill(reduced.viec_can_lam, merged.viec_can_lam),
        cau_hoi_mo: fill(reduced.cau_hoi_mo, merged.cau_hoi_mo),
        chu_de: fill(reduced.chu_de, merged.chu_de),
        muc_rieng: fill(reduced.muc_rieng, merged.muc_rieng),
        noi_dung: reduced.noi_dung,
    }
}

pub fn reduce(results: &[MapResult]) -> MapResult {
    let tom_tat = results
        .iter()
        .map(|r| r.tom_tat.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let merge_list = |pick: fn(&MapResult) -> &Vec<String>| -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        results
            .iter()
            .flat_map(|r| pick(r).iter())
            .filter(|s| seen.insert(normalize_for_compare(s)))
            .cloned()
            .collect()
    };
    let mut actions: Vec<ActionItem> = Vec::new();
    for a in results.iter().flat_map(|r| r.viec_can_lam.iter()) {
        let key = normalize_for_compare(&a.viec);
        match actions
            .iter_mut()
            .find(|x| normalize_for_compare(&x.viec) == key)
        {
            Some(existing) => {
                if existing.nguoi_phu_trach.is_none() {
                    existing.nguoi_phu_trach.clone_from(&a.nguoi_phu_trach);
                }
                if existing.han.is_none() {
                    existing.han.clone_from(&a.han);
                }
            }
            None => actions.push(a.clone()),
        }
    }
    // same topic in several parts: one topic, points in order, without repeats
    let mut topics: Vec<TopicNotes> = Vec::new();
    for t in results.iter().flat_map(|r| r.noi_dung.iter()) {
        let key = normalize_for_compare(&t.chu_de);
        let at = match topics
            .iter()
            .position(|x| normalize_for_compare(&x.chu_de) == key)
        {
            Some(i) => i,
            None => {
                topics.push(TopicNotes {
                    chu_de: t.chu_de.clone(),
                    ..Default::default()
                });
                topics.len() - 1
            }
        };
        let topic = &mut topics[at];
        for (from, to) in [(&t.y, &mut topic.y), (&t.chot, &mut topic.chot)] {
            for item in from {
                let k = normalize_for_compare(item);
                if !to.iter().any(|x| normalize_for_compare(x) == k) {
                    to.push(item.clone());
                }
            }
        }
    }
    MapResult {
        noi_dung: topics,
        tom_tat,
        quyet_dinh: merge_list(|r| &r.quyet_dinh),
        viec_can_lam: actions,
        cau_hoi_mo: merge_list(|r| &r.cau_hoi_mo),
        chu_de: merge_list(|r| &r.chu_de),
        muc_rieng: merge_list(|r| &r.muc_rieng),
    }
}

#[cfg(test)]
#[path = "mapreduce_tests.rs"]
mod tests;
