//! Commands for the main (history/settings) window. Every command takes a meeting id that is
//! re-validated with `MeetingId::parse` and a fixed file kind, never a path from the UI.
//!
//! Commands that touch the disk or the network are `async`: Tauri runs synchronous commands
//! on the main thread, where a slow call would freeze the window and the tray menu.

use std::path::Path;

use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::ollama::{LlmChoice, OllamaClient, DEFAULT_PORT, LLM_CATALOG};
use mr_core::job::{JobStatus, MeetingMeta, Stage};
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::template::MeetingType;
use mr_core::transcript::{relabel_plain_text, Segment, SpeakerNames};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::controller::Shared;
use crate::jobs::JobQueue;
use crate::models::{Downloader, LlmPuller};
use crate::recording::{read_meta, write_meta};
use crate::settings::SettingsStore;

/// Largest text file shown in the UI.
const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingRow {
    id: String,
    title: String,
    started_at: String,
    duration_ms: Option<i64>,
    /// recording | queued | working | done | failed
    state: &'static str,
    status_text: String,
    /// 0–100 while transcribing.
    progress: Option<u32>,
    has_note: bool,
    has_transcript: bool,
    /// transcript.raw.txt exists (the transcript was proofread by the LLM).
    has_raw: bool,
    /// mic.wav or system.wav still exists (retention may have moved them to the Trash).
    has_audio: bool,
    can_rerun: bool,
    meeting_type: MeetingType,
    speaker_names: SpeakerNames,
    source_app: Option<String>,
}

fn has_audio(root: &Path, id: &MeetingId) -> bool {
    [FileKind::Mic, FileKind::System]
        .iter()
        .any(|k| meeting_file(root, id, *k).exists())
}

fn row(root: &Path, meta: &MeetingMeta, id: &MeetingId, busy: bool) -> MeetingRow {
    let (state, status_text, progress) = match &meta.status {
        JobStatus::Recording => ("recording", "Đang ghi âm".to_owned(), None),
        JobStatus::Recorded => (
            if busy { "working" } else { "queued" },
            "Chờ tạo transcript".to_owned(),
            None,
        ),
        JobStatus::Transcribing {
            done_chunks,
            total_chunks,
        } => {
            let pct = (*total_chunks > 0).then(|| done_chunks * 100 / total_chunks);
            (
                if busy { "working" } else { "queued" },
                "Đang tạo transcript".to_owned(),
                pct,
            )
        }
        JobStatus::Transcribed => (
            if busy { "working" } else { "queued" },
            "Chờ tạo ghi chú".to_owned(),
            None,
        ),
        JobStatus::Summarizing => (
            if busy { "working" } else { "queued" },
            "Đang tạo ghi chú (AI)".to_owned(),
            None,
        ),
        JobStatus::Done => ("done", "Hoàn tất".to_owned(), None),
        JobStatus::Failed { message, .. } => ("failed", format!("Lỗi: {message}"), None),
    };
    MeetingRow {
        id: meta.id.clone(),
        title: meta.title.clone(),
        started_at: meta.started_at.to_rfc3339(),
        duration_ms: meta
            .ended_at
            .map(|e| (e - meta.started_at).num_milliseconds()),
        state,
        status_text,
        progress,
        has_note: meeting_file(root, id, FileKind::Note).exists(),
        has_transcript: meeting_file(root, id, FileKind::TranscriptTxt).exists(),
        has_raw: root
            .join(id.as_str())
            .join(mr_ai::correct::RAW_TXT)
            .exists(),
        has_audio: has_audio(root, id),
        can_rerun: !busy && !matches!(meta.status, JobStatus::Recording),
        meeting_type: meta.meeting_type,
        speaker_names: meta.speaker_names.clone(),
        source_app: meta.source_app.clone(),
    }
}

pub(crate) fn parse_id(id: &str) -> Result<MeetingId, String> {
    MeetingId::parse(id).map_err(|_| "mã cuộc họp không hợp lệ".to_owned())
}

/// All meetings, newest first.
#[tauri::command]
pub async fn list_meetings(
    shared: State<'_, Shared>,
    jobs: State<'_, JobQueue>,
) -> Result<Vec<MeetingRow>, String> {
    let root = shared.meetings_root();
    let busy = jobs.busy();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Ok(Vec::new());
    };
    let mut rows: Vec<MeetingRow> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| MeetingId::parse(&e.file_name().to_string_lossy()).ok())
        .filter_map(|id| {
            let meta = read_meta(&root, &id).ok()?;
            Some(row(&root, &meta, &id, busy.as_deref() == Some(id.as_str())))
        })
        .collect();
    rows.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(rows)
}

/// "note" → note.md, "transcript" → transcript.txt, "raw" → the transcript before AI
/// proofreading. Empty string if not created yet.
#[tauri::command]
pub async fn read_meeting_text(
    shared: State<'_, Shared>,
    id: String,
    kind: String,
) -> Result<String, String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    let path = match kind.as_str() {
        "note" => meeting_file(&root, &id, FileKind::Note),
        "transcript" => meeting_file(&root, &id, FileKind::TranscriptTxt),
        // fixed file name inside the validated meeting folder
        "raw" => root.join(id.as_str()).join(mr_ai::correct::RAW_TXT),
        _ => return Err("loại file không hợp lệ".into()),
    };
    let text = match std::fs::metadata(&path) {
        Err(_) => return Ok(String::new()),
        Ok(m) if m.len() > MAX_TEXT_BYTES => return Err("file quá lớn để hiển thị".into()),
        Ok(_) => std::fs::read_to_string(&path).map_err(|e| e.to_string())?,
    };
    if kind == "note" {
        return Ok(text);
    }
    let names = read_meta(&root, &id)
        .map(|m| m.speaker_names)
        .unwrap_or_default();
    Ok(relabel_plain_text(&text, &names))
}

/// Opens the meeting folder (or the meetings root when `id` is None) in Finder.
#[tauri::command]
pub async fn open_meeting_folder(
    shared: State<'_, Shared>,
    id: Option<String>,
) -> Result<(), String> {
    let root = shared.meetings_root();
    let path = match id {
        Some(id) => root.join(parse_id(&id)?.as_str()),
        None => {
            let _ = std::fs::create_dir_all(&root);
            root
        }
    };
    reveal(&path)
}

/// The author's Ko-fi page (voluntary tips). Fixed here: the UI cannot open any other URL.
const SUPPORT_URL: &str = "https://ko-fi.com/nxnson";

/// Opens the Ko-fi page in the default browser.
#[tauri::command]
pub async fn open_support_page() -> Result<(), String> {
    reveal(Path::new(SUPPORT_URL))
}

pub fn reveal(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cmd = "xdg-open";
    std::process::Command::new(cmd)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Re-runs processing: `from` = "transcript" (whisper again, then note) or "note" (LLM only).
#[tauri::command]
pub async fn rerun_meeting(
    shared: State<'_, Shared>,
    jobs: State<'_, JobQueue>,
    id: String,
    from: String,
) -> Result<(), String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    if jobs.busy().as_deref() == Some(id.as_str()) {
        return Err("cuộc họp này đang được xử lý".into());
    }
    let mut meta = read_meta(&root, &id)?;
    if matches!(meta.status, JobStatus::Recording) {
        return Err("cuộc họp đang được ghi âm".into());
    }
    meta.status = match from.as_str() {
        // Without audio, whisper would produce an empty transcript and overwrite the good one.
        "transcript" if has_audio(&root, &id) => JobStatus::Recorded,
        "transcript" => {
            return Err("file ghi âm đã bị xoá (quá 30 ngày), không tạo lại transcript được".into())
        }
        "note" if meeting_file(&root, &id, FileKind::TranscriptTxt).exists() => {
            JobStatus::Transcribed
        }
        "note" => return Err("chưa có transcript".into()),
        _ => return Err("bước không hợp lệ".into()),
    };
    meta.attempts = 0;
    if from == "transcript" {
        // a new transcript must not reuse chunks or caches from the last one: the job wipes
        // live/ under the heavy lock (never deleted here, a job may be writing it)
        meta.fresh_transcript = true;
    }
    write_meta(&root, &id, &meta)?;
    jobs.enqueue(id);
    Ok(())
}

/// Retries a failed meeting from the stage that failed.
#[tauri::command]
pub async fn retry_meeting(
    shared: State<'_, Shared>,
    jobs: State<'_, JobQueue>,
    id: String,
) -> Result<(), String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    let mut meta = read_meta(&root, &id)?;
    let JobStatus::Failed { stage, .. } = meta.status else {
        return Err("cuộc họp không ở trạng thái lỗi".into());
    };
    meta.status = match stage {
        Stage::FinalizeRecording => JobStatus::Recording,
        Stage::Transcribing => JobStatus::Recorded,
        Stage::Summarizing => JobStatus::Transcribed,
    };
    meta.attempts = 0;
    write_meta(&root, &id, &meta)?;
    jobs.enqueue(id);
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStatus {
    whisper_ready: bool,
    vad_ready: bool,
    /// Bytes downloaded / total while a download runs.
    download: Option<(u64, u64)>,
    download_error: Option<String>,
    ollama_ready: bool,
    ollama_model: String,
    meetings_dir: String,
    models_dir: String,
}

#[tauri::command]
pub async fn ai_status(
    app: AppHandle,
    shared: State<'_, Shared>,
    dl: State<'_, Downloader>,
    settings: State<'_, SettingsStore>,
) -> Result<AiStatus, String> {
    let models = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("models");
    let llm = settings.get().llm_model;
    let probe = llm.clone();
    let ollama_ready = tauri::async_runtime::spawn_blocking(move || {
        OllamaClient::new(&probe, DEFAULT_PORT)
            .ok()
            .and_then(|c| c.is_ready().ok())
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    Ok(AiStatus {
        whisper_ready: locate(&models, &WHISPER_TURBO_Q5).is_ok(),
        vad_ready: locate(&models, &SILERO_VAD).is_ok(),
        download: dl.progress(),
        download_error: dl.last_error(),
        ollama_ready,
        ollama_model: llm,
        meetings_dir: shared.meetings_root().display().to_string(),
        models_dir: models.display().to_string(),
    })
}

/// Downloads the missing speech models (only when the user clicks).
#[tauri::command]
pub async fn download_models(
    app: AppHandle,
    shared: State<'_, Shared>,
    dl: State<'_, Downloader>,
) -> Result<(), String> {
    let models = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("models");
    let root = shared.meetings_root();
    let handle = app.clone();
    dl.start(models, move || {
        // Meetings that failed for lack of a model are transcribed now.
        crate::jobs::retry_failed(&handle, &root, Stage::Transcribing);
    })
}

/// Whether the app starts at login (needed for automatic meeting detection).
#[tauri::command]
pub fn get_autostart(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let launcher = app.autolaunch();
    if enabled {
        launcher.enable().map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        crate::relaunch::ensure_keep_alive(&app.package_info().name);
        Ok(())
    } else {
        launcher.disable().map_err(|e| e.to_string())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmModels {
    /// Free models the app suggests, with whether each is already pulled.
    catalog: Vec<CatalogRow>,
    /// Other models the user pulled with Ollama themselves.
    other_installed: Vec<String>,
    selected: String,
    ollama_running: bool,
    /// Ollama's program is on this computer (it may just not be running).
    ollama_installed: bool,
    /// Progress of the one-click Ollama install, and why the last one failed.
    ollama_install: Option<crate::ollama_setup::InstallStatus>,
    ollama_install_error: Option<String>,
    /// (model, bytes done, total) while a pull runs.
    pulling: Option<(String, u64, u64)>,
    pull_error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRow {
    #[serde(flatten)]
    choice: LlmChoice,
    installed: bool,
}

/// Choices for the summary/proofreading model.
#[tauri::command]
pub async fn llm_models(
    settings: State<'_, SettingsStore>,
    puller: State<'_, LlmPuller>,
    installer: State<'_, crate::ollama_setup::OllamaInstaller>,
) -> Result<LlmModels, String> {
    let client =
        OllamaClient::new(mr_ai::ollama::DEFAULT_MODEL, DEFAULT_PORT).map_err(|e| e.to_string())?;
    // blocking socket call: keep it off the async workers so a stalled server cannot starve them
    let installed = tauri::async_runtime::spawn_blocking(move || client.installed_models())
        .await
        .map_err(|e| e.to_string())?;
    let ollama_running = installed.is_ok();
    let installed = installed.unwrap_or_default();
    let has = |name: &str| {
        installed
            .iter()
            .any(|m| m == name || *m == format!("{name}:latest"))
    };
    Ok(LlmModels {
        catalog: LLM_CATALOG
            .iter()
            .map(|c| CatalogRow {
                choice: *c,
                installed: has(c.name),
            })
            .collect(),
        other_installed: installed
            .iter()
            .filter(|m| !LLM_CATALOG.iter().any(|c| c.name == m.as_str()))
            // embedding models cannot chat
            .filter(|m| !m.contains("embed"))
            .cloned()
            .collect(),
        selected: settings.get().llm_model,
        ollama_running,
        ollama_installed: crate::jobs::ollama_binary().is_some(),
        ollama_install: installer.status(),
        ollama_install_error: installer.last_error(),
        pulling: puller.progress(),
        pull_error: puller.last_error(),
    })
}

/// Downloads a model with Ollama (only when the user clicks).
#[tauri::command]
pub async fn pull_llm_model(
    app: AppHandle,
    shared: State<'_, Shared>,
    puller: State<'_, LlmPuller>,
    name: String,
) -> Result<(), String> {
    // Only the suggested models: any other name could make Ollama fetch from an arbitrary
    // registry host. Users can still `ollama pull` other models themselves.
    if !LLM_CATALOG.iter().any(|c| c.name == name) {
        return Err("chỉ tải được các model trong danh sách".into());
    }
    let root = shared.meetings_root();
    let handle = app.clone();
    let pulled = name.clone();
    puller.start(name, move || {
        // Notes that failed because the chosen model was missing are made now (the choice
        // is read now: the user may have picked the model while it downloaded).
        if handle.state::<SettingsStore>().get().llm_model == pulled {
            crate::jobs::retry_failed(&handle, &root, Stage::Summarizing);
        }
    })
}

/// Removes an installed Ollama model (only when the user clicks and confirms).
#[tauri::command]
pub async fn delete_llm_model(
    puller: State<'_, LlmPuller>,
    jobs: State<'_, JobQueue>,
    settings: State<'_, SettingsStore>,
    name: String,
) -> Result<(), String> {
    let client =
        OllamaClient::new(&name, DEFAULT_PORT).map_err(|_| "tên model không hợp lệ".to_owned())?;
    if puller.progress().is_some() {
        return Err("đang tải model, đợi tải xong rồi xoá".into());
    }
    if jobs.busy().is_some() && settings.get().llm_model == name {
        return Err("model đang được dùng để tạo ghi chú, đợi xong rồi xoá".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        // only a model the server lists as installed (and local) can be removed
        let installed = client
            .installed_models()
            .map_err(|_| "Ollama chưa chạy".to_owned())?;
        if !installed.iter().any(|m| m == &name) {
            return Err("model chưa được cài".to_owned());
        }
        client
            .delete()
            .map_err(|e| format!("không xoá được model: {e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Largest note or transcript the editor saves (same as what the UI shows).
const MAX_EDIT_BYTES: usize = MAX_TEXT_BYTES as usize;
/// Longest single transcript line after editing.
const MAX_LINE_CHARS: usize = 5000;

/// Editing is allowed only when no job will touch the files again by itself: the meeting is
/// done and not being processed. (A failed meeting is retried at launch or after a model
/// download, which would overwrite the edit.) Rerunning is a user action that the UI
/// disables while editing and confirms before replacing edited text.
fn editable(root: &Path, id: &MeetingId, jobs: &JobQueue) -> Result<(), String> {
    if jobs.busy().as_deref() == Some(id.as_str()) {
        return Err("cuộc họp đang được xử lý, đợi xong rồi sửa".into());
    }
    match read_meta(root, id)?.status {
        JobStatus::Done => Ok(()),
        _ => Err("chỉ sửa được khi cuộc họp đã xử lý xong".into()),
    }
}

/// Saves the note edited by the user (Markdown).
#[tauri::command]
pub async fn save_note(
    shared: State<'_, Shared>,
    jobs: State<'_, JobQueue>,
    id: String,
    text: String,
) -> Result<(), String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    editable(&root, &id, &jobs)?;
    if text.len() > MAX_EDIT_BYTES {
        return Err("ghi chú quá dài".into());
    }
    let text = if text.ends_with('\n') {
        text
    } else {
        format!("{text}\n")
    };
    write_text_atomic(&meeting_file(&root, &id, FileKind::Note), &text)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptLine {
    speaker: String,
    start_ms: u64,
    end_ms: u64,
    text: String,
}

/// The transcript as lines (speaker and time fixed, text editable).
#[tauri::command]
pub async fn get_transcript_lines(
    shared: State<'_, Shared>,
    id: String,
) -> Result<Vec<TranscriptLine>, String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    let segments = read_segments(&root.join(id.as_str()))?;
    let names = read_meta(&root, &id)
        .map(|m| m.speaker_names)
        .unwrap_or_default();
    Ok(segments
        .into_iter()
        .map(|s| TranscriptLine {
            speaker: names.label(s.speaker).to_owned(),
            start_ms: s.start_ms,
            end_ms: s.end_ms,
            text: s.text,
        })
        .collect())
}

/// Saves edited transcript text: one entry per existing line, in order; an empty entry
/// deletes that line. Speakers and times are kept, so the note can be made again from it.
#[tauri::command]
pub async fn save_transcript_lines(
    shared: State<'_, Shared>,
    jobs: State<'_, JobQueue>,
    id: String,
    texts: Vec<String>,
) -> Result<(), String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    editable(&root, &id, &jobs)?;
    let dir = root.join(id.as_str());
    let segments = apply_line_edits(read_segments(&dir)?, texts)?;
    mr_ai::pipeline::write_transcript_files(&dir, &segments).map_err(|e| e.to_string())
}

pub(crate) fn read_segments(dir: &Path) -> Result<Vec<Segment>, String> {
    let path = dir.join("transcript.json");
    match std::fs::metadata(&path) {
        Err(_) => return Err("chưa có transcript".into()),
        Ok(m) if m.len() > MAX_TEXT_BYTES => return Err("transcript quá lớn".into()),
        Ok(_) => {}
    }
    let raw = std::fs::read(&path).map_err(|e| e.to_string())?;
    serde_json::from_slice(&raw).map_err(|e| format!("transcript.json hỏng: {e}"))
}

fn apply_line_edits(segments: Vec<Segment>, texts: Vec<String>) -> Result<Vec<Segment>, String> {
    if texts.len() != segments.len() {
        return Err("transcript đã thay đổi, mở lại rồi sửa".into());
    }
    if texts.iter().map(String::len).sum::<usize>() > MAX_EDIT_BYTES {
        return Err("transcript quá dài".into());
    }
    let mut out = Vec::with_capacity(segments.len());
    for (mut seg, text) in segments.into_iter().zip(texts) {
        // one line per segment: line breaks and control characters become spaces
        let clean: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.is_empty() {
            continue;
        }
        if clean.chars().count() > MAX_LINE_CHARS {
            return Err(format!(
                "một câu dài quá {MAX_LINE_CHARS} ký tự, hãy tách bớt"
            ));
        }
        seg.text = clean;
        out.push(seg);
    }
    Ok(out)
}

pub(crate) fn write_text_atomic(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    // unique name, created fresh: never follows a file or link planted at a fixed temp path
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}-{nanos}.tmp", std::process::id()));
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&tmp, path));
    if result.is_err() {
        // e.g. note.md open in another program on Windows
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(|e| format!("không lưu được (file đang mở ở chương trình khác?): {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mr_core::transcript::Speaker;

    fn seg(speaker: Speaker, start_ms: u64, text: &str) -> Segment {
        Segment {
            speaker,
            start_ms,
            end_ms: start_ms + 1000,
            text: text.into(),
        }
    }

    #[test]
    fn line_edits_keep_speakers_and_times() {
        let segs = vec![
            seg(Speaker::Me, 0, "xin chao"),
            seg(Speaker::Others, 2000, "ok"),
            seg(Speaker::Me, 4000, "bye"),
        ];
        let out = apply_line_edits(
            segs,
            vec![
                "Xin chào\nmọi người ".into(),
                "  ".into(),
                "Tạm biệt\u{7}!".into(),
            ],
        )
        .unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            (out[0].speaker, out[0].start_ms, out[0].text.as_str()),
            (Speaker::Me, 0, "Xin chào mọi người")
        );
        assert_eq!(
            (out[1].start_ms, out[1].text.as_str()),
            (4000, "Tạm biệt !")
        );
        let too_long = apply_line_edits(
            vec![seg(Speaker::Me, 0, "a")],
            vec!["x".repeat(MAX_LINE_CHARS + 1)],
        );
        assert!(too_long.is_err());
    }

    #[test]
    fn line_count_must_match() {
        let segs = vec![seg(Speaker::Me, 0, "a")];
        assert!(apply_line_edits(segs.clone(), vec![]).is_err());
        assert!(apply_line_edits(segs, vec!["a".into(), "b".into()]).is_err());
    }
}
