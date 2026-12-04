//! Background processing after a recording: finalize audio → transcribe → summarize (note.md).
//! One worker thread, one meeting at a time, so whisper and the LLM never compete for RAM.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Local};
use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::ollama::{ChatModel, OllamaClient, DEFAULT_MODEL, DEFAULT_PORT};
use mr_ai::summary::summarize_meeting;
use mr_ai::pipeline::transcribe_meeting;
use mr_ai::whisper::{SileroVad, WhisperOptions, WhisperTranscriber};
use mr_core::job::{next_stage_on_resume, JobStatus, MeetingMeta, Stage};
use mr_core::mapreduce::MapResult;
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::note::MeetingNote;
use tauri::AppHandle;

use crate::recording::{read_meta, write_meta};
use crate::ui;

/// Handle to the worker (managed by Tauri).
pub struct JobQueue {
    tx: Mutex<Sender<MeetingId>>,
    /// Meeting the worker is processing right now.
    busy: Arc<Mutex<Option<String>>>,
}

impl JobQueue {
    /// Starts the worker thread and queues every meeting left unfinished by a previous run.
    pub fn start(app: AppHandle, meetings_root: PathBuf, models_dir: PathBuf) -> Self {
        let (tx, rx) = channel::<MeetingId>();
        for id in pending_meetings(&meetings_root) {
            let _ = tx.send(id);
        }
        let busy = Arc::new(Mutex::new(None));
        let worker_busy = Arc::clone(&busy);
        std::thread::Builder::new()
            .name("jobs".into())
            .spawn(move || {
                for id in rx {
                    set_busy(&worker_busy, Some(id.as_str().to_owned()));
                    process(&app, &meetings_root, &models_dir, &id);
                    set_busy(&worker_busy, None);
                }
            })
            .expect("failed to spawn job thread");
        Self { tx: Mutex::new(tx), busy }
    }

    /// Id of the meeting being processed, if any.
    pub fn busy(&self) -> Option<String> {
        self.busy.lock().ok().and_then(|b| b.clone())
    }

    pub fn enqueue(&self, id: MeetingId) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(id);
        }
    }
}

fn set_busy(busy: &Mutex<Option<String>>, value: Option<String>) {
    if let Ok(mut b) = busy.lock() {
        *b = value;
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
                .map(|m| next_stage_on_resume(&m.status, m.attempts).is_some())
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
            Some(Stage::Summarizing) => {
                if !summarize(app, root, id, &mut meta) {
                    return;
                }
                ui::notify(app, "Đã tạo ghi chú cuộc họp", &format!("{} — note.md đã sẵn sàng.", meta.title));
            }
            None => return,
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

/// Returns true on success. On failure meta.json is marked Failed (retryable).
fn summarize(app: &AppHandle, root: &Path, id: &MeetingId, meta: &mut MeetingMeta) -> bool {
    meta.attempts += 1;
    meta.status = JobStatus::Summarizing;
    let _ = write_meta(root, id, meta);

    let result = (|| -> mr_ai::Result<String> {
        let mut client = OllamaClient::new(DEFAULT_MODEL, DEFAULT_PORT)?;
        ensure_ollama(&client)?;
        let duration_ms = meta
            .ended_at
            .map(|e| (e - meta.started_at).num_milliseconds().max(0) as u64)
            .unwrap_or(0);
        let note = MeetingNote { title: meta.title.clone(), started_at: meta.started_at, duration_ms, summary: MapResult::default() };
        summarize_meeting(&root.join(id.as_str()), note, &mut client, &mut |_, _| {})?;
        Ok(client.model_name().to_owned())
    })();

    match result {
        Ok(model) => {
            meta.status = JobStatus::Done;
            meta.attempts = 0;
            meta.llm_model = Some(model);
            true
        }
        Err(e) => {
            eprintln!("summary failed for {}: {e}", id.as_str());
            let (message, body) = match e {
                mr_ai::AiError::LlmUnavailable(_) => (
                    "Ollama chưa chạy hoặc chưa có model",
                    "Mở Ollama (hoặc chạy `ollama serve`) và `ollama pull qwen2.5:7b-instruct`; app sẽ thử lại khi khởi động.",
                ),
                _ => ("lỗi khi tạo ghi chú", "Transcript vẫn được giữ nguyên; app sẽ thử lại khi khởi động."),
            };
            meta.status = JobStatus::Failed { stage: Stage::Summarizing, message: message.into(), retryable: true };
            let _ = write_meta(root, id, meta);
            ui::notify(app, "Không tạo được ghi chú", body);
            false
        }
    }
}

/// Makes sure the local Ollama server answers with the model pulled; starts `ollama serve`
/// (installed binary only, never downloads anything) if nothing listens yet.
fn ensure_ollama(client: &OllamaClient) -> mr_ai::Result<()> {
    if client.is_ready()? {
        return Ok(());
    }
    let mut candidates: Vec<PathBuf> =
        ["/opt/homebrew/bin/ollama", "/usr/local/bin/ollama", "/Applications/Ollama.app/Contents/Resources/ollama"]
            .iter()
            .map(PathBuf::from)
            .collect();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.insert(0, PathBuf::from(local).join(r"Programs\Ollama\ollama.exe"));
    }
    if let Some(bin) = candidates.iter().find(|p| p.exists()) {
        let _ = std::process::Command::new(bin)
            .arg("serve")
            .env("OLLAMA_HOST", "127.0.0.1:11434")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(500));
            if client.is_ready()? {
                return Ok(());
            }
        }
    }
    Err(mr_ai::AiError::LlmUnavailable("ollama not ready".into()))
}
