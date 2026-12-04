//! transcript.txt → structured summary (LLM, map-reduce for long meetings) → note.md.

use std::fs;
use std::path::Path;

use mr_core::mapreduce::{estimate_tokens, parse_map_result, plan_summary, reduce, MapResult, SummaryPlan, DEFAULT_PART_BUDGET_TOKENS};
use mr_core::note::{render_note, MeetingNote};
use mr_core::prompt::{map_messages, map_result_schema, reduce_messages, single_messages, ChatMessage};
use mr_core::CoreError;
use serde_json::Value;

use crate::ollama::ChatModel;
use crate::{AiError, Result};

/// Summary used when the transcript has no speech (no LLM call).
pub const EMPTY_TRANSCRIPT_SUMMARY: &str = "Không ghi nhận được nội dung hội thoại trong bản ghi.";

/// Progress: LLM calls done / total.
pub type Progress<'a> = &'a mut dyn FnMut(u32, u32);

/// Summarises a plain-text transcript (`[HH:MM:SS] Người nói: …` lines).
pub fn summarize(transcript: &str, model: &mut dyn ChatModel, progress: Progress<'_>) -> Result<MapResult> {
    if transcript.trim().is_empty() {
        return Ok(MapResult { tom_tat: EMPTY_TRANSCRIPT_SUMMARY.into(), ..Default::default() });
    }
    let schema = map_result_schema();
    match plan_summary(transcript, DEFAULT_PART_BUDGET_TOKENS) {
        SummaryPlan::Single(text) => {
            progress(0, 1);
            let r = call(model, &single_messages(&text), &schema, true)?;
            progress(1, 1);
            Ok(r)
        }
        SummaryPlan::MapReduce { parts } => {
            let total = parts.len() as u32 + 1;
            progress(0, total);
            let mut partials = Vec::with_capacity(parts.len());
            for (i, part) in parts.iter().enumerate() {
                partials.push(call(model, &map_messages(part, i + 1, parts.len()), &schema, false)?);
                progress(i as u32 + 1, total);
            }
            let merged = reduce(&partials);
            // Ask the model to consolidate; if the partials are too big for one call, give it
            // the mechanical merge instead. Any failure falls back to the mechanical merge.
            let input = if estimate_tokens(&serde_json::to_string(&partials).unwrap_or_default()) <= DEFAULT_PART_BUDGET_TOKENS {
                partials
            } else {
                vec![merged.clone()]
            };
            let result = reduce_messages(&input)
                .map_err(AiError::from)
                .and_then(|msgs| call(model, &msgs, &schema, true))
                .unwrap_or(merged);
            progress(total, total);
            Ok(result)
        }
    }
}

/// One LLM call parsed into a [`MapResult`]; retried once if the output is not valid JSON.
fn call(model: &mut dyn ChatModel, messages: &[ChatMessage], schema: &Value, last: bool) -> Result<MapResult> {
    let mut last_err = None;
    for _ in 0..2 {
        let raw = model.chat(messages, schema, last)?;
        match parse_map_result(&raw) {
            Ok(r) => return Ok(r),
            Err(e @ CoreError::InvalidLlmOutput(_)) => last_err = Some(e),
            Err(e) => return Err(e.into()),
        }
    }
    Err(last_err.map(AiError::from).unwrap_or_else(|| AiError::Llm("no output".into())))
}

/// Reads `transcript.txt` in `dir`, summarises it and writes `note.md` atomically.
/// `note` supplies title/time/duration; its `summary` is replaced.
pub fn summarize_meeting(dir: &Path, mut note: MeetingNote, model: &mut dyn ChatModel, progress: Progress<'_>) -> Result<MeetingNote> {
    let transcript = fs::read_to_string(dir.join("transcript.txt"))?;
    note.summary = summarize(&transcript, model, progress)?;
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
            Self { outputs: outputs.iter().map(|s| s.to_string()).collect(), calls: Vec::new() }
        }
    }
    impl ChatModel for Scripted {
        fn chat(&mut self, messages: &[ChatMessage], _schema: &Value, last: bool) -> Result<String> {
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
        (0..3_000).map(|i| format!("[00:{:02}:{:02}] Người khác: nội dung thảo luận số {i} về deploy và API\n", i / 60 % 60, i % 60)).collect()
    }

    #[test]
    fn short_transcript_is_one_final_call() {
        let mut m = Scripted::new(&[OK]);
        let mut seen = Vec::new();
        let r = summarize("[00:00:01] Tôi: chốt release thứ sáu nhé", &mut m, &mut |d, t| seen.push((d, t))).unwrap();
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
        assert!(matches!(summarize("[00:00:01] Tôi: a", &mut m, &mut |_, _| {}), Err(AiError::Core(CoreError::InvalidLlmOutput(_)))));
    }

    #[test]
    fn long_transcript_maps_then_reduces() {
        let t = long_transcript();
        let SummaryPlan::MapReduce { parts } = plan_summary(&t, DEFAULT_PART_BUDGET_TOKENS) else { panic!("expected map-reduce") };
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
        let SummaryPlan::MapReduce { parts } = plan_summary(&t, DEFAULT_PART_BUDGET_TOKENS) else { panic!() };
        let outputs: Vec<&str> = vec![OK; parts.len()]; // reduce call gets "unavailable"
        let mut m = Scripted::new(&outputs);
        let r = summarize(&t, &mut m, &mut |_, _| {}).unwrap();
        assert_eq!(r.quyet_dinh, vec!["Release thứ sáu"]); // de-duplicated
        assert_eq!(r.viec_can_lam.len(), 1);
    }

    #[test]
    fn map_failure_is_an_error() {
        let t = long_transcript();
        let mut m = Scripted::new(&[OK]);
        assert!(matches!(summarize(&t, &mut m, &mut |_, _| {}), Err(AiError::LlmUnavailable(_))));
    }

    #[test]
    fn meeting_note_is_written() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("transcript.txt"), "[00:00:01] Tôi: chốt release\n").unwrap();
        let note = MeetingNote {
            title: "Họp sprint".into(),
            started_at: DateTime::parse_from_rfc3339("2026-12-04T09:00:00+07:00").unwrap(),
            duration_ms: 1_800_000,
            summary: MapResult::default(),
        };
        let mut m = Scripted::new(&[OK]);
        summarize_meeting(dir.path(), note, &mut m, &mut |_, _| {}).unwrap();
        let md = fs::read_to_string(dir.path().join("note.md")).unwrap();
        assert!(md.starts_with("# Họp sprint"), "{md}");
        assert!(md.contains("Viết release note"), "{md}");
        assert!(!dir.path().join("note.md.tmp").exists());
    }
}
