//! Background processing after a recording: finalize audio → transcribe (→ summarize, phase 5).
//! One worker thread, one meeting at a time, so whisper and (later) the LLM never compete for RAM.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;

use chrono::{DateTime, Local};
use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::pipeline::transcribe_meeting;
use mr_ai::whisper::{SileroVad, WhisperOptions, WhisperTranscriber};
use mr_core::job::{next_stage_on_resume, JobStatus, MeetingMeta, Stage};
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use tauri::AppHandle;

use crate::recording::{read_meta, write_meta};
use crate::ui;

/// Handle to the worker (managed by Tauri).
pub struct JobQueue {
    tx: Mutex<Sender<MeetingId>>,
}

impl JobQueue {
    /// Starts the worker thread and queues every meeting left unfinished by a previous run.
    pub fn start(app: AppHandle, meetings_root: PathBuf, models_dir: PathBuf) -> Self {
        let (tx, rx) = channel::<MeetingId>();
        for id in pending_meetings(&meetings_root) {
            let _ = tx.send(id);
        }
        std::thread::Builder::new()
            .name("jobs".into())
            .spawn(move || {
                for id in rx {
                    process(&app, &meetings_root, &models_dir, &id);
                }
            })
            .expect("failed to spawn job thread");
        Self { tx: Mutex::new(tx) }
    }

    pub fn enqueue(&self, id: MeetingId) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(id);
        }
    }
}

/// Meetings whose meta.json says there is work left (only folder names that are valid ids).
fn pending_meetings(root: &Path) -> Vec<MeetingId> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut ids: Vec<MeetingId> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| MeetingId::parse(&e.file_name().to_string_lossy()).ok())
        .filter(|id| {
            read_meta(root, id)
                .map(|m| matches!(next_stage_on_resume(&m.status, m.attempts), Some(Stage::FinalizeRecording | Stage::Transcribing)))
                .unwrap_or(false)
        })
        .collect();
    ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    ids
}

fn process(app: &AppHandle, root: &Path, models: &Path, id: &MeetingId) {
    let Ok(mut meta) = read_meta(root, id) else { return };
    loop {
        match next_stage_on_resume(&meta.status, meta.attempts) {
            Some(Stage::FinalizeRecording) => finalize_recording(root, id, &mut meta),
            Some(Stage::Transcribing) => {
                if !transcribe(app, root, models, id, &mut meta) {
                    return;
                }
                ui::notify(app, "Đã tạo transcript", &format!("{} — mở thư mục bản ghi để xem.", meta.title));
            }
            // Phase 5 (LLM summary) plugs in here.
            Some(Stage::Summarizing) | None => return,
        }
        if write_meta(root, id, &meta).is_err() {
            return;
        }
    }
}

/// The app quit/crashed mid-recording: fix the WAV headers and mark the audio as recorded.
fn finalize_recording(root: &Path, id: &MeetingId, meta: &mut MeetingMeta) {
    let mut last_modified = None;
    for kind in [FileKind::Mic, FileKind::System] {
        let path = meeting_file(root, id, kind);
        if path.exists() {
            if let Err(e) = mr_audio::repair_wav_header(&path) {
                eprintln!("repair {}: {e}", path.display());
            }
            last_modified = last_modified.max(std::fs::metadata(&path).and_then(|m| m.modified()).ok());
        }
    }
    if meta.ended_at.is_none() {
        meta.ended_at = Some(last_modified.map(DateTime::<Local>::from).unwrap_or_else(Local::now).fixed_offset());
    }
    meta.status = JobStatus::Recorded;
}

/// Returns true on success. On failure meta.json is marked Failed (retryable).
fn transcribe(app: &AppHandle, root: &Path, models: &Path, id: &MeetingId, meta: &mut MeetingMeta) -> bool {
    meta.attempts += 1;
    meta.status = JobStatus::Transcribing { done_chunks: 0, total_chunks: 0 };
    let _ = write_meta(root, id, meta);

    let dir = root.join(id.as_str());
    let result = (|| -> mr_ai::Result<()> {
        let mut vad = SileroVad::load(&locate(models, &SILERO_VAD)?)?;
        let mut whisper = WhisperTranscriber::load(&locate(models, &WHISPER_TURBO_Q5)?, WhisperOptions::default())?;
        let mut last_written = 0;
        let progress_meta = meta.clone();
        transcribe_meeting(&dir, meta.sync_offset_ms, &mut whisper, &mut vad, &mut |done, total| {
            // persist progress every few chunks so the UI (phase 6) and crash-resume can see it
            if done == 0 || done == total || done >= last_written + 5 {
                last_written = done;
                let mut m = progress_meta.clone();
                m.status = JobStatus::Transcribing { done_chunks: done, total_chunks: total };
                let _ = write_meta(root, id, &m);
            }
        })?;
        Ok(())
        // whisper + VAD dropped here: memory freed before any LLM step
    })();

    match result {
        Ok(()) => {
            meta.status = JobStatus::Transcribed;
            meta.attempts = 0;
            meta.whisper_model = Some(WHISPER_TURBO_Q5.id.to_owned());
            true
        }
        Err(e) => {
            let missing_model = matches!(e, mr_ai::AiError::ModelMissing(_) | mr_ai::AiError::ModelChecksum(_));
            eprintln!("transcription failed for {}: {e}", id.as_str());
            meta.status = JobStatus::Failed {
                stage: Stage::Transcribing,
                message: if missing_model { "thiếu model whisper".into() } else { "lỗi khi nhận dạng giọng nói".into() },
                retryable: true,
            };
            let _ = write_meta(root, id, meta);
            ui::notify(
                app,
                "Không tạo được transcript",
                if missing_model { "Chưa có model whisper trong thư mục models." } else { "Bản ghi vẫn được giữ nguyên; app sẽ thử lại khi khởi động." },
            );
            false
        }
    }
}
