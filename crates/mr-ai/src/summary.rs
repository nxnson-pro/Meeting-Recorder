//! transcript.txt → structured summary (LLM, map-reduce for long meetings) → note.md.
//!
//! Map results can be cached ([`MapCache`]): parts closed while recording are summarised
//! early by [`premap_closed_parts`] and only the rest plus the reduce run at the end. The map
//! prompt does not name the part total (so it stays stable), which makes notes differ
//! slightly from those of earlier builds.

use std::fs;
use std::path::{Path, PathBuf};

use mr_core::mapreduce::{
    estimate_tokens, keep_consolidated, parse_map_result, plan_summary, reduce, split_into_parts,
    MapResult, SummaryPlan, DEFAULT_PART_BUDGET_TOKENS, MAX_LLM_OUTPUT_BYTES,
};
use mr_core::note::{render_note, MeetingNote};
use mr_core::prompt::{
    map_messages_with, map_result_schema_with, reduce_messages_with, single_messages_with,
    ChatMessage,
};
use mr_core::template::SummaryOptions;
use mr_core::transcript::relabel_plain_text;
use mr_core::CoreError;
use serde_json::Value;

use crate::ollama::ChatModel;
use crate::pipeline::write_atomic;
use crate::{sha256_hex, AiError, Result};

/// Summary used when the transcript has no speech (no LLM call).
pub const EMPTY_TRANSCRIPT_SUMMARY: &str = "Không ghi nhận được nội dung hội thoại trong bản ghi.";

/// Progress: LLM calls done / total.
pub type Progress<'a> = &'a mut dyn FnMut(u32, u32);

/// Summarises a plain-text transcript (`[HH:MM:SS] Người nói: …` lines).
pub fn summarize(
    transcript: &str,
    model: &mut dyn ChatModel,
    progress: Progress<'_>,
) -> Result<MapResult> {
    summarize_with(transcript, &SummaryOptions::default(), model, progress)
}

/// [`summarize`] for a note template and speaker names (the transcript should already
/// use those names).
pub fn summarize_with(
    transcript: &str,
    opts: &SummaryOptions,
    model: &mut dyn ChatModel,
    progress: Progress<'_>,
) -> Result<MapResult> {
    summarize_cached(transcript, opts, model, None, progress)
}

/// [`summarize_with`] that takes map results from `cache` (e.g. computed while recording by
/// [`premap_closed_parts`]) and stores new ones. The reduce step always runs.
pub fn summarize_cached(
    transcript: &str,
    opts: &SummaryOptions,
    model: &mut dyn ChatModel,
    mut cache: Option<&mut dyn MapCache>,
    progress: Progress<'_>,
) -> Result<MapResult> {
    if transcript.trim().is_empty() {
        return Ok(MapResult {
            tom_tat: EMPTY_TRANSCRIPT_SUMMARY.into(),
            ..Default::default()
        });
    }
    let schema = map_result_schema_with(opts);
    match plan_summary(transcript, DEFAULT_PART_BUDGET_TOKENS) {
        SummaryPlan::Single(text) => {
            progress(0, 1);
            let r = call(model, &single_messages_with(&text, opts), &schema, true)?;
            progress(1, 1);
            Ok(r)
        }
        SummaryPlan::MapReduce { parts } => {
            let total = parts.len() as u32 + 1;
            progress(0, total);
            let mut partials = Vec::with_capacity(parts.len());
            for (i, part) in parts.iter().enumerate() {
                let msgs = map_messages_with(part, i + 1, opts);
                let cache = cache.as_mut().map(|c| &mut **c as &mut dyn MapCache);
                partials.push(map_call(model, &msgs, &schema, false, cache)?);
                progress(i as u32 + 1, total);
            }
            let merged = reduce(&partials);
            // Ask the model to consolidate; if the partials are too big for one call, give it
            // the mechanical merge instead. Any failure falls back to the mechanical merge.
            let input = if estimate_tokens(&serde_json::to_string(&partials).unwrap_or_default())
                <= DEFAULT_PART_BUDGET_TOKENS
            {
                partials
            } else {
                vec![merged.clone()]
            };
            // a consolidation that lost the parts' content (qwen3 sometimes returns only the
            // topic) gives way to the mechanical merge
            let result = match reduce_messages_with(&input, opts)
                .map_err(AiError::from)
                .and_then(|msgs| call(model, &msgs, &schema, true))
            {
                Ok(reduced) => keep_consolidated(reduced, merged),
                Err(_) => merged,
            };
            progress(total, total);
            Ok(result)
        }
    }
}

/// Map results by prompt, so a part summarised while recording is not summarised again.
pub trait MapCache {
    fn get(&self, key: &str) -> Option<MapResult>;
    fn put(&mut self, key: &str, result: &MapResult) -> Result<()>;
}

/// [`MapCache`] as one JSON file per key in a folder (`live/map/`).
#[derive(Debug, Clone)]
pub struct DirMapCache {
    dir: PathBuf,
}

impl DirMapCache {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn file(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }
}

impl MapCache for DirMapCache {
    /// Files larger than any model output are ignored; the rest is parsed (and cleaned) like
    /// model output.
    fn get(&self, key: &str) -> Option<MapResult> {
        let path = self.file(key);
        let len = fs::metadata(&path).ok()?.len();
        if len > MAX_LLM_OUTPUT_BYTES as u64 {
            return None;
        }
        parse_map_result(&fs::read_to_string(path).ok()?).ok()
    }

    /// Never writes through a symlinked folder.
    fn put(&mut self, key: &str, result: &MapResult) -> Result<()> {
        if fs::symlink_metadata(&self.dir).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(std::io::Error::other("map cache folder is a symlink").into());
        }
        fs::create_dir_all(&self.dir)?;
        let json = serde_json::to_string(result).map_err(std::io::Error::other)?;
        write_atomic(&self.file(key), &json)
    }
}

/// Cache key of one map call: everything the model sees (name, messages, schema).
pub fn map_cache_key(model: &str, messages: &[ChatMessage], schema: &Value) -> String {
    let messages = serde_json::to_string(messages).unwrap_or_default();
    sha256_hex(format!("{model}\n{messages}\n{schema}").as_bytes())
}

/// One map call through `cache`. A cache that cannot be written is ignored (it only saves
/// time).
fn map_call(
    model: &mut dyn ChatModel,
    messages: &[ChatMessage],
    schema: &Value,
    last: bool,
    cache: Option<&mut dyn MapCache>,
) -> Result<MapResult> {
    let Some(cache) = cache else {
        return call(model, messages, schema, last);
    };
    let key = map_cache_key(model.model_name(), messages, schema);
    if let Some(hit) = cache.get(&key) {
        return Ok(hit);
    }
    let result = call(model, messages, schema, last)?;
    let _ = cache.put(&key, &result);
    Ok(result)
}

/// While recording: summarises the parts of `prefix_text` that later lines cannot change (all
/// but the last, see `split_into_parts`) into `cache`, so the final summary only maps the
/// rest. `prefix_text` must be the stable transcript prefix as the final summary will see
/// it (proofread, relabelled with `opts.speakers`). At most `max_calls` parts are mapped
/// per run and the last call unloads the model. `should_stop` is checked before each call
/// ([`AiError::Cancelled`]; parts done so far stay cached). Returns the number of calls.
pub fn premap_closed_parts(
    prefix_text: &str,
    opts: &SummaryOptions,
    model: &mut dyn ChatModel,
    cache: &mut dyn MapCache,
    should_stop: &dyn Fn() -> bool,
    max_calls: usize,
) -> Result<usize> {
    let schema = map_result_schema_with(opts);
    let parts = split_into_parts(prefix_text, DEFAULT_PART_BUDGET_TOKENS);
    let closed = parts.len().saturating_sub(1);
    let model_name = model.model_name().to_owned();
    let todo: Vec<Vec<ChatMessage>> = parts[..closed]
        .iter()
        .enumerate()
        .map(|(i, part)| map_messages_with(part, i + 1, opts))
        .filter(|msgs| {
            cache
                .get(&map_cache_key(&model_name, msgs, &schema))
                .is_none()
        })
        .take(max_calls)
        .collect();
    for (n, msgs) in todo.iter().enumerate() {
        if should_stop() {
            return Err(AiError::Cancelled);
        }
        map_call(model, msgs, &schema, n + 1 == todo.len(), Some(&mut *cache))?;
    }
    Ok(todo.len())
}

/// One LLM call parsed into a [`MapResult`]; retried once if the output is not valid JSON.
fn call(
    model: &mut dyn ChatModel,
    messages: &[ChatMessage],
    schema: &Value,
    last: bool,
) -> Result<MapResult> {
    let mut last_err = None;
    for _ in 0..2 {
        let raw = model.chat(messages, schema, last)?;
        match parse_map_result(&raw) {
            Ok(r) => return Ok(r),
            Err(e @ CoreError::InvalidLlmOutput(_)) => last_err = Some(e),
            Err(e) => return Err(e.into()),
        }
    }
    Err(last_err
        .map(AiError::from)
        .unwrap_or_else(|| AiError::Llm("no output".into())))
}

/// Reads `transcript.txt` in `dir`, summarises it and writes `note.md` atomically.
/// `note` supplies title/time/duration; its `summary` is replaced.
pub fn summarize_meeting(
    dir: &Path,
    note: MeetingNote,
    model: &mut dyn ChatModel,
    progress: Progress<'_>,
) -> Result<MeetingNote> {
    summarize_meeting_cached(dir, note, model, None, progress)
}

/// [`summarize_meeting`] with map results from `cache` (see [`summarize_cached`]).
pub fn summarize_meeting_cached(
    dir: &Path,
    mut note: MeetingNote,
    model: &mut dyn ChatModel,
    cache: Option<&mut dyn MapCache>,
    progress: Progress<'_>,
) -> Result<MeetingNote> {
    let transcript = relabel_plain_text(
        &fs::read_to_string(dir.join("transcript.txt"))?,
        &note.options.speakers,
    );
    note.summary = summarize_cached(&transcript, &note.options, model, cache, progress)?;
    if note.options.meeting_type.extra_heading().is_none() {
        note.summary.muc_rieng.clear();
    }
    let tmp = dir.join("note.md.tmp");
    fs::write(&tmp, render_note(&note))?;
    fs::rename(&tmp, dir.join("note.md"))?;

    Ok(note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;

    /// Replays canned outputs and records the calls.
    struct Scripted {
        outputs: Vec<String>,
        calls: Vec<(Vec<ChatMessage>, bool)>,
    }
    impl Scripted {
        fn new(outputs: &[&str]) -> Self {
            Self {
                outputs: outputs.iter().map(|s| s.to_string()).collect(),
                calls: Vec::new(),
            }
        }
    }
    impl ChatModel for Scripted {
        fn chat(
            &mut self,
            messages: &[ChatMessage],
            _schema: &Value,
            last: bool,
        ) -> Result<String> {
            self.calls.push((messages.to_vec(), last));
            if self.outputs.is_empty() {
                return Err(AiError::LlmUnavailable("no more outputs".into()));
            }
            Ok(self.outputs.remove(0))
        }
        fn model_name(&self) -> &str {
            "scripted"
        }
    }

    const OK: &str = r#"{"tom_tat":"Nhóm chốt lịch release.","quyet_dinh":["Release thứ sáu"],"viec_can_lam":[{"viec":"Viết release note","nguoi_phu_trach":"An","han":"thứ năm"}],"cau_hoi_mo":[],"chu_de":["release"]}"#;

    fn long_transcript() -> String {
        (0..3_000)
            .map(|i| {
                format!(
                    "[00:{:02}:{:02}] Người khác: nội dung thảo luận số {i} về deploy và API\n",
                    i / 60 % 60,
                    i % 60
                )
            })
            .collect()
    }

    #[test]
    fn short_transcript_is_one_final_call() {
        let mut m = Scripted::new(&[OK]);
        let mut seen = Vec::new();
        let r = summarize(
            "[00:00:01] Tôi: chốt release thứ sáu nhé",
            &mut m,
            &mut |d, t| seen.push((d, t)),
        )
        .unwrap();
        assert_eq!(r.quyet_dinh, vec!["Release thứ sáu"]);
        assert_eq!(m.calls.len(), 1);
        assert!(m.calls[0].1, "single call must unload the model");
        assert_eq!(seen, vec![(0, 1), (1, 1)]);
    }

    #[test]
    fn empty_transcript_skips_the_llm() {
        let mut m = Scripted::new(&[]);
        let r = summarize("  \n", &mut m, &mut |_, _| {}).unwrap();
        assert_eq!(r.tom_tat, EMPTY_TRANSCRIPT_SUMMARY);
        assert!(m.calls.is_empty());
    }

    #[test]
    fn invalid_json_is_retried_once() {
        let mut m = Scripted::new(&["xin lỗi, tôi không thể", OK]);
        let r = summarize("[00:00:01] Tôi: a", &mut m, &mut |_, _| {}).unwrap();
        assert_eq!(r.tom_tat, "Nhóm chốt lịch release.");
        assert_eq!(m.calls.len(), 2);

        let mut m = Scripted::new(&["không", "vẫn không"]);
        assert!(matches!(
            summarize("[00:00:01] Tôi: a", &mut m, &mut |_, _| {}),
            Err(AiError::Core(CoreError::InvalidLlmOutput(_)))
        ));
    }

    #[test]
    fn long_transcript_maps_then_reduces() {
        let t = long_transcript();
        let SummaryPlan::MapReduce { parts } = plan_summary(&t, DEFAULT_PART_BUDGET_TOKENS) else {
            panic!("expected map-reduce")
        };
        let mut outputs: Vec<&str> = vec![OK; parts.len()];
        outputs.push(r#"{"tom_tat":"Tổng hợp.","quyet_dinh":["Release thứ sáu"],"viec_can_lam":[],"cau_hoi_mo":[],"chu_de":[]}"#);
        let mut m = Scripted::new(&outputs);
        let r = summarize(&t, &mut m, &mut |_, _| {}).unwrap();
        assert_eq!(r.tom_tat, "Tổng hợp.");
        assert_eq!(m.calls.len(), parts.len() + 1);
        assert!(m.calls[..parts.len()].iter().all(|(_, last)| !last));
        assert!(m.calls.last().unwrap().1);
    }

    #[test]
    fn failed_reduce_falls_back_to_mechanical_merge() {
        let t = long_transcript();
        let SummaryPlan::MapReduce { parts } = plan_summary(&t, DEFAULT_PART_BUDGET_TOKENS) else {
            panic!()
        };
        let outputs: Vec<&str> = vec![OK; parts.len()]; // reduce call gets "unavailable"
        let mut m = Scripted::new(&outputs);
        let r = summarize(&t, &mut m, &mut |_, _| {}).unwrap();
        assert_eq!(r.quyet_dinh, vec!["Release thứ sáu"]); // de-duplicated
        assert_eq!(r.viec_can_lam.len(), 1);
    }

    #[test]
    fn hollow_reduce_keeps_the_part_summaries() {
        let t = long_transcript();
        let SummaryPlan::MapReduce { parts } = plan_summary(&t, DEFAULT_PART_BUDGET_TOKENS) else {
            panic!()
        };
        let mut outputs: Vec<&str> = vec![OK; parts.len()];
        outputs.push(r#"{"tom_tat":"","quyet_dinh":[],"viec_can_lam":[],"cau_hoi_mo":[],"chu_de":["release"],"noi_dung":[]}"#);
        let mut m = Scripted::new(&outputs);
        let r = summarize(&t, &mut m, &mut |_, _| {}).unwrap();
        assert!(r.tom_tat.contains("Nhóm chốt lịch release."), "{r:?}");
        assert_eq!(r.quyet_dinh, vec!["Release thứ sáu"]);
        assert_eq!(r.viec_can_lam.len(), 1);
    }

    #[test]
    fn map_failure_is_an_error() {
        let t = long_transcript();
        let mut m = Scripted::new(&[OK]);
        assert!(matches!(
            summarize(&t, &mut m, &mut |_, _| {}),
            Err(AiError::LlmUnavailable(_))
        ));
    }

    #[test]
    fn meeting_note_is_written() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("transcript.txt"),
            "[00:00:01] Tôi: chốt release\n",
        )
        .unwrap();
        let note = MeetingNote {
            title: "Họp sprint".into(),
            started_at: DateTime::parse_from_rfc3339("2026-12-04T09:00:00+07:00").unwrap(),
            duration_ms: 1_800_000,
            summary: MapResult::default(),
            options: Default::default(),
        };
        let mut m = Scripted::new(&[OK]);
        summarize_meeting(dir.path(), note, &mut m, &mut |_, _| {}).unwrap();
        let md = fs::read_to_string(dir.path().join("note.md")).unwrap();
        assert!(md.starts_with("# Họp sprint"), "{md}");
        assert!(md.contains("Viết release note"), "{md}");
        assert!(!dir.path().join("note.md.tmp").exists());
    }

    #[test]
    fn template_and_names_reach_the_prompt_and_note() {
        use mr_core::template::MeetingType;
        use mr_core::transcript::SpeakerNames;
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("transcript.txt"),
            "[00:00:01] Tôi: hôm nay làm API, đang bị chặn bởi VPN\n",
        )
        .unwrap();
        let options = SummaryOptions {
            meeting_type: MeetingType::Standup,
            speakers: SpeakerNames {
                me: "Sơn".into(),
                others: String::new(),
            },
        };
        let note = MeetingNote {
            title: "Standup".into(),
            started_at: DateTime::parse_from_rfc3339("2026-12-04T09:00:00+07:00").unwrap(),
            duration_ms: 600_000,
            summary: MapResult::default(),
            options,
        };
        let out = OK.replace(
            "\"chu_de\"",
            "\"muc_rieng\":[\"VPN chặn truy cập\"],\"chu_de\"",
        );
        let mut m = Scripted::new(&[&out]);
        summarize_meeting(dir.path(), note, &mut m, &mut |_, _| {}).unwrap();
        let (msgs, _) = &m.calls[0];
        assert!(msgs[0].content.contains("daily standup"));
        assert!(msgs[1].content.contains("Sơn: hôm nay"));
        let md = fs::read_to_string(dir.path().join("note.md")).unwrap();
        assert!(md.contains("## Vướng mắc\n\n- VPN chặn truy cập"), "{md}");
        assert!(md.contains("**Thành phần:** Sơn, Người khác"), "{md}");
    }

    fn parts_of(t: &str) -> Vec<String> {
        let SummaryPlan::MapReduce { parts } = plan_summary(t, DEFAULT_PART_BUDGET_TOKENS) else {
            panic!("expected map-reduce")
        };
        parts
    }

    const REDUCED: &str =
        r#"{"tom_tat":"Tổng hợp.","quyet_dinh":[],"viec_can_lam":[],"cau_hoi_mo":[],"chu_de":[]}"#;

    #[test]
    fn cached_map_parts_skip_the_llm_but_reduce_still_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DirMapCache::new(dir.path().join("map"));
        let t = long_transcript();
        let n = parts_of(&t).len();
        let mut outputs = vec![OK; n];
        outputs.push(REDUCED);
        let mut m = Scripted::new(&outputs);
        let opts = SummaryOptions::default();
        summarize_cached(&t, &opts, &mut m, Some(&mut cache), &mut |_, _| {}).unwrap();
        assert_eq!(m.calls.len(), n + 1);

        let mut m = Scripted::new(&[REDUCED]);
        let mut seen = Vec::new();
        let r = summarize_cached(&t, &opts, &mut m, Some(&mut cache), &mut |d, k| {
            seen.push((d, k))
        })
        .unwrap();
        assert_eq!(r.tom_tat, "Tổng hợp.");
        assert_eq!(m.calls.len(), 1, "only the reduce call");
        assert!(m.calls[0].1, "reduce is the last call");
        assert_eq!(seen.last(), Some(&(n as u32 + 1, n as u32 + 1)));
    }

    #[test]
    fn premapped_closed_parts_are_reused_by_the_final_summary() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DirMapCache::new(dir.path().join("map"));
        let t = long_transcript();
        let full_parts = parts_of(&t);
        // recording is two thirds in
        let prefix: String = t.lines().take(2_000).map(|l| format!("{l}\n")).collect();
        let closed = split_into_parts(&prefix, DEFAULT_PART_BUDGET_TOKENS).len() - 1;
        assert!(closed >= 1 && closed < full_parts.len());

        let opts = SummaryOptions::default();
        let mut m = Scripted::new(&vec![OK; closed]);
        assert_eq!(
            premap_closed_parts(&prefix, &opts, &mut m, &mut cache, &|| false, usize::MAX).unwrap(),
            closed
        );
        assert_eq!(m.calls.len(), closed);
        assert!(m.calls[..closed - 1].iter().all(|(_, last)| !last));
        assert!(
            m.calls[closed - 1].1,
            "unload the model after a pre-map burst"
        );
        // nothing new: no call
        assert_eq!(
            premap_closed_parts(&prefix, &opts, &mut m, &mut cache, &|| false, usize::MAX).unwrap(),
            0
        );

        let mut outputs = vec![OK; full_parts.len() - closed];
        outputs.push(REDUCED);
        let mut m = Scripted::new(&outputs);
        summarize_cached(&t, &opts, &mut m, Some(&mut cache), &mut |_, _| {}).unwrap();
        assert_eq!(m.calls.len(), full_parts.len() - closed + 1);
    }

    #[test]
    fn speaker_name_change_misses_the_cache() {
        use mr_core::transcript::{relabel_plain_text, SpeakerNames};
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DirMapCache::new(dir.path().join("map"));
        let t = long_transcript();
        let opts = SummaryOptions::default();
        let mut m = Scripted::new(&vec![OK; 20]);
        premap_closed_parts(&t, &opts, &mut m, &mut cache, &|| false, usize::MAX).unwrap();

        let named = SummaryOptions {
            speakers: SpeakerNames {
                me: String::new(),
                others: "Lan".into(),
            },
            ..Default::default()
        };
        let renamed = relabel_plain_text(&t, &named.speakers);
        let n = parts_of(&renamed).len();
        let mut outputs = vec![OK; n];
        outputs.push(REDUCED);
        let mut m = Scripted::new(&outputs);
        summarize_cached(&renamed, &named, &mut m, Some(&mut cache), &mut |_, _| {}).unwrap();
        assert_eq!(m.calls.len(), n + 1, "every part is mapped again");
    }

    #[test]
    fn map_cache_key_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DirMapCache::new(dir.path().join("map"));
        let msgs = mr_core::prompt::map_messages("[00:00:01] Tôi: a\n", 1);
        let schema = map_result_schema_with(&SummaryOptions::default());
        let k = map_cache_key("qwen", &msgs, &schema);
        assert_ne!(k, map_cache_key("llama", &msgs, &schema));
        assert_ne!(
            k,
            map_cache_key(
                "qwen",
                &mr_core::prompt::map_messages("[00:00:01] Tôi: a\n", 2),
                &schema
            )
        );
        assert!(cache.get(&k).is_none());
        let r = parse_map_result(OK).unwrap();
        cache.put(&k, &r).unwrap();
        assert_eq!(cache.get(&k), Some(r));
        fs::write(dir.path().join("map").join(format!("{k}.json")), "{ torn").unwrap();
        assert!(cache.get(&k).is_none());
    }

    #[test]
    fn premap_is_capped_per_run_and_unloads_after_its_last_call() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DirMapCache::new(dir.path().join("map"));
        let t = long_transcript();
        let closed = parts_of(&t).len() - 1;
        assert!(closed >= 3, "{closed}");
        let opts = SummaryOptions::default();
        let mut m = Scripted::new(&vec![OK; closed]);
        let n = premap_closed_parts(&t, &opts, &mut m, &mut cache, &|| false, 2).unwrap();
        assert_eq!(n, 2);
        let lasts: Vec<bool> = m.calls.iter().map(|c| c.1).collect();
        assert_eq!(lasts, [false, true]);
        // the next run goes on with the parts left
        let n = premap_closed_parts(&t, &opts, &mut m, &mut cache, &|| false, 2).unwrap();
        assert_eq!(n, 2.min(closed - 2));
    }

    #[test]
    fn premap_stops_between_parts() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DirMapCache::new(dir.path().join("map"));
        let t = long_transcript();
        let opts = SummaryOptions::default();
        let mut m = Scripted::new(&vec![OK; 20]);
        let r = premap_closed_parts(&t, &opts, &mut m, &mut cache, &|| true, usize::MAX);
        assert!(matches!(r, Err(AiError::Cancelled)), "{r:?}");
        assert!(m.calls.is_empty());
        let checks = std::cell::Cell::new(0);
        let second = || {
            checks.set(checks.get() + 1);
            checks.get() > 1
        };
        let r = premap_closed_parts(&t, &opts, &mut m, &mut cache, &second, usize::MAX);
        assert!(matches!(r, Err(AiError::Cancelled)), "{r:?}");
        assert_eq!(m.calls.len(), 1, "one part done and cached");
        assert_eq!(fs::read_dir(dir.path().join("map")).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn map_cache_never_writes_through_a_symlinked_folder() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), dir.path().join("map")).unwrap();
        let mut cache = DirMapCache::new(dir.path().join("map"));
        assert!(cache.put("k", &parse_map_result(OK).unwrap()).is_err());
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    }

    #[test]
    fn map_cache_files_are_size_capped_and_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DirMapCache::new(dir.path().to_owned());
        fs::write(
            dir.path().join("a.json"),
            r#"{"tom_tat":"  Chốt lịch.  ","quyet_dinh":["", " Release "]}"#,
        )
        .unwrap();
        let r = cache.get("a").unwrap();
        assert_eq!(r.tom_tat, "Chốt lịch.");
        assert_eq!(r.quyet_dinh, ["Release"]);
        let big = fs::File::create(dir.path().join("b.json")).unwrap();
        big.set_len(mr_core::mapreduce::MAX_LLM_OUTPUT_BYTES as u64 + 1)
            .unwrap();
        assert!(cache.get("b").is_none());
    }
}
