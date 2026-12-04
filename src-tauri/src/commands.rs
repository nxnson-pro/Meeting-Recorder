//! Commands for the main (history/settings) window. Every command takes a meeting id that is
//! re-validated with `MeetingId::parse` and a fixed file kind, never a path from the UI.
//!
//! Commands that touch the disk or the network are `async`: Tauri runs synchronous commands
//! on the main thread, where a slow call would freeze the window and the tray menu.

use std::path::Path;

use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::ollama::{OllamaClient, DEFAULT_MODEL, DEFAULT_PORT};
use mr_core::job::{JobStatus, MeetingMeta, Stage};
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::controller::Shared;
use crate::jobs::JobQueue;
use crate::models::Downloader;
use crate::recording::{read_meta, write_meta};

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
}

fn has_audio(root: &Path, id: &MeetingId) -> bool {
    [FileKind::Mic, FileKind::System].iter().any(|k| meeting_file(root, id, *k).exists())
}

fn row(root: &Path, meta: &MeetingMeta, id: &MeetingId, busy: bool) -> MeetingRow {
    let (state, status_text, progress) = match &meta.status {
        JobStatus::Recording => ("recording", "Đang ghi âm".to_owned(), None),
        JobStatus::Recorded => (if busy { "working" } else { "queued" }, "Chờ tạo transcript".to_owned(), None),
        JobStatus::Transcribing { done_chunks, total_chunks } => {
            let pct = (*total_chunks > 0).then(|| done_chunks * 100 / total_chunks);
            (if busy { "working" } else { "queued" }, "Đang tạo transcript".to_owned(), pct)
        }
        JobStatus::Transcribed => (if busy { "working" } else { "queued" }, "Chờ tạo ghi chú".to_owned(), None),
        JobStatus::Summarizing => (if busy { "working" } else { "queued" }, "Đang tạo ghi chú (AI)".to_owned(), None),
        JobStatus::Done => ("done", "Hoàn tất".to_owned(), None),
        JobStatus::Failed { message, .. } => ("failed", format!("Lỗi: {message}"), None),
    };
    MeetingRow {
        id: meta.id.clone(),
        title: meta.title.clone(),
        started_at: meta.started_at.to_rfc3339(),
        duration_ms: meta.ended_at.map(|e| (e - meta.started_at).num_milliseconds()),
        state,
        status_text,
        progress,
        has_note: meeting_file(root, id, FileKind::Note).exists(),
        has_transcript: meeting_file(root, id, FileKind::TranscriptTxt).exists(),
        has_raw: root.join(id.as_str()).join(mr_ai::correct::RAW_TXT).exists(),
        has_audio: has_audio(root, id),
        can_rerun: !busy && !matches!(meta.status, JobStatus::Recording),
    }
}

fn parse_id(id: &str) -> Result<MeetingId, String> {
    MeetingId::parse(id).map_err(|_| "mã cuộc họp không hợp lệ".to_owned())
}

/// All meetings, newest first.
#[tauri::command]
pub async fn list_meetings(shared: State<'_, Shared>, jobs: State<'_, JobQueue>) -> Result<Vec<MeetingRow>, String> {
    let root = shared.meetings_root();
    let busy = jobs.busy();
    let Ok(entries) = std::fs::read_dir(&root) else { return Ok(Vec::new()) };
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
pub async fn read_meeting_text(shared: State<'_, Shared>, id: String, kind: String) -> Result<String, String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    let path = match kind.as_str() {
        "note" => meeting_file(&root, &id, FileKind::Note),
        "transcript" => meeting_file(&root, &id, FileKind::TranscriptTxt),
        // fixed file name inside the validated meeting folder
        "raw" => root.join(id.as_str()).join(mr_ai::correct::RAW_TXT),
        _ => return Err("loại file không hợp lệ".into()),
    };
    match std::fs::metadata(&path) {
        Err(_) => Ok(String::new()),
        Ok(m) if m.len() > MAX_TEXT_BYTES => Err("file quá lớn để hiển thị".into()),
        Ok(_) => std::fs::read_to_string(&path).map_err(|e| e.to_string()),
    }
}

/// Opens the meeting folder (or the meetings root when `id` is None) in Finder.
#[tauri::command]
pub fn open_meeting_folder(shared: State<'_, Shared>, id: Option<String>) -> Result<(), String> {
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

pub fn reveal(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let cmd = "xdg-open";
    std::process::Command::new(cmd).arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Re-runs processing: `from` = "transcript" (whisper again, then note) or "note" (LLM only).
#[tauri::command]
pub async fn rerun_meeting(shared: State<'_, Shared>, jobs: State<'_, JobQueue>, id: String, from: String) -> Result<(), String> {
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
        "transcript" => return Err("file ghi âm đã bị xoá (quá 30 ngày), không tạo lại transcript được".into()),
        "note" if meeting_file(&root, &id, FileKind::TranscriptTxt).exists() => JobStatus::Transcribed,
        "note" => return Err("chưa có transcript".into()),
        _ => return Err("bước không hợp lệ".into()),
    };
    meta.attempts = 0;
    write_meta(&root, &id, &meta)?;
    jobs.enqueue(id);
    Ok(())
}

/// Retries a failed meeting from the stage that failed.
#[tauri::command]
pub async fn retry_meeting(shared: State<'_, Shared>, jobs: State<'_, JobQueue>, id: String) -> Result<(), String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    let mut meta = read_meta(&root, &id)?;
    let JobStatus::Failed { stage, .. } = meta.status else { return Err("cuộc họp không ở trạng thái lỗi".into()) };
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
    ollama_model: &'static str,
    meetings_dir: String,
    models_dir: String,
}

#[tauri::command]
pub async fn ai_status(app: AppHandle, shared: State<'_, Shared>, dl: State<'_, Downloader>) -> Result<AiStatus, String> {
    let models = app.path().app_data_dir().map_err(|e| e.to_string())?.join("models");
    let ollama_ready = OllamaClient::new(DEFAULT_MODEL, DEFAULT_PORT)
        .ok()
        .and_then(|c| c.is_ready().ok())
        .unwrap_or(false);
    Ok(AiStatus {
        whisper_ready: locate(&models, &WHISPER_TURBO_Q5).is_ok(),
        vad_ready: locate(&models, &SILERO_VAD).is_ok(),
        download: dl.progress(),
        download_error: dl.last_error(),
        ollama_ready,
        ollama_model: DEFAULT_MODEL,
        meetings_dir: shared.meetings_root().display().to_string(),
        models_dir: models.display().to_string(),
    })
}

/// Downloads the missing speech models (only when the user clicks).
#[tauri::command]
pub fn download_models(app: AppHandle, shared: State<'_, Shared>, dl: State<'_, Downloader>) -> Result<(), String> {
    let models = app.path().app_data_dir().map_err(|e| e.to_string())?.join("models");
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
    if enabled { launcher.enable() } else { launcher.disable() }.map_err(|e| e.to_string())
}
