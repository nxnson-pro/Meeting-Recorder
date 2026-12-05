//! Background processing after a recording: finalize audio → transcribe → summarize (note.md).
//! One worker thread, one meeting at a time, so whisper and the LLM never compete for RAM.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Local};
use mr_ai::correct::correct_meeting;
use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::ollama::{ChatModel, OllamaClient, DEFAULT_PORT};
use mr_ai::pipeline::transcribe_meeting;
use mr_ai::summary::summarize_meeting;
use mr_ai::whisper::{SileroVad, WhisperOptions, WhisperTranscriber};
use mr_core::job::{next_stage_on_resume, JobStatus, MeetingMeta, Stage};
use mr_core::mapreduce::MapResult;
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::note::MeetingNote;
use mr_core::template::SummaryOptions;
use tauri::{AppHandle, Manager};

use crate::settings::SettingsStore;

use crate::controller::Shared;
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
                    // the meetings folder is being moved: hold the job (the app restarts and
                    // queues it again from the new folder). Busy is set before the flag is
                    // checked again, so the move either sees this job or the job sees the flag.
                    loop {
                        while crate::storage::is_relocating() {
                            std::thread::sleep(std::time::Duration::from_secs(1));
                        }
                        set_busy(&worker_busy, Some(id.as_str().to_owned()));
                        if !crate::storage::is_relocating() {
                            break;
                        }
                        set_busy(&worker_busy, None);
                    }
                    process(&app, &meetings_root, &models_dir, &id);
                    set_busy(&worker_busy, None);
                }
            })
            .expect("failed to spawn job thread");
        Self {
            tx: Mutex::new(tx),
            busy,
        }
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
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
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

/// whisper (≈1 GB, all cores) and the LLM compete with live capture for CPU/RAM; on a CPU-only
/// machine (Windows) that causes audio dropouts. Heavy stages wait until recording stops.
fn wait_while_recording(app: &AppHandle) {
    let shared = app.state::<Shared>();
    while shared.is_recording() {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

fn process(app: &AppHandle, root: &Path, models: &Path, id: &MeetingId) {
    let Ok(mut meta) = read_meta(root, id) else {
        return;
    };
    loop {
        let stage = next_stage_on_resume(&meta.status, meta.attempts);
        if matches!(stage, Some(Stage::Transcribing | Stage::Summarizing)) {
            wait_while_recording(app);
        }
        match stage {
            Some(Stage::FinalizeRecording) => finalize_recording(root, id, &mut meta),
            Some(Stage::Transcribing) => {
                if !transcribe(app, root, models, id, &mut meta) {
                    return;
                }
                ui::notify(
                    app,
                    "Đã tạo transcript",
                    &format!("{} — mở thư mục bản ghi để xem.", meta.title),
                );
            }
            Some(Stage::Summarizing) => {
                if !summarize(app, root, id, &mut meta) {
                    return;
                }
                ui::notify(
                    app,
                    "Đã tạo ghi chú cuộc họp",
                    &format!("{} — note.md đã sẵn sàng.", meta.title),
                );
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
            last_modified =
                last_modified.max(std::fs::metadata(&path).and_then(|m| m.modified()).ok());
        }
    }
    if meta.ended_at.is_none() {
        meta.ended_at = Some(
            last_modified
                .map(DateTime::<Local>::from)
                .unwrap_or_else(Local::now)
                .fixed_offset(),
        );
    }
    meta.status = JobStatus::Recorded;
}

/// Returns true on success. On failure meta.json is marked Failed (retryable).
fn transcribe(
    app: &AppHandle,
    root: &Path,
    models: &Path,
    id: &MeetingId,
    meta: &mut MeetingMeta,
) -> bool {
    meta.attempts += 1;
    meta.status = JobStatus::Transcribing {
        done_chunks: 0,
        total_chunks: 0,
    };
    let _ = write_meta(root, id, meta);

    let dir = root.join(id.as_str());
    let result = (|| -> mr_ai::Result<()> {
        let mut vad = SileroVad::load(&locate(models, &SILERO_VAD)?)?;
        let settings = app.state::<SettingsStore>().get();
        let options = WhisperOptions {
            initial_prompt: settings.glossary,
            ..WhisperOptions::default()
        };
        let mut whisper = WhisperTranscriber::load(&locate(models, &WHISPER_TURBO_Q5)?, options)?;
        let mut last_written = 0;
        let progress_meta = meta.clone();
        transcribe_meeting(
            &dir,
            meta.sync_offset_ms,
            &mut whisper,
            &mut vad,
            &mut |done, total| {
                // persist progress every few chunks so the UI (phase 6) and crash-resume can see it
                if done == 0 || done == total || done >= last_written + 5 {
                    last_written = done;
                    let mut m = progress_meta.clone();
                    m.status = JobStatus::Transcribing {
                        done_chunks: done,
                        total_chunks: total,
                    };
                    let _ = write_meta(root, id, &m);
                }
            },
        )?;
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
            let missing_model = matches!(
                e,
                mr_ai::AiError::ModelMissing(_) | mr_ai::AiError::ModelChecksum(_)
            );
            eprintln!("transcription failed for {}: {e}", id.as_str());
            meta.status = JobStatus::Failed {
                stage: Stage::Transcribing,
                message: if missing_model {
                    "thiếu model whisper".into()
                } else {
                    "lỗi khi nhận dạng giọng nói".into()
                },
                retryable: true,
            };
            let _ = write_meta(root, id, meta);
            ui::notify(
                app,
                "Không tạo được transcript",
                if missing_model {
                    "Chưa có model whisper trong thư mục models."
                } else {
                    "Bản ghi vẫn được giữ nguyên; app sẽ thử lại khi khởi động."
                },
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

    // the user may have renamed the meeting (or its speakers) since the job started
    if let Ok(disk) = read_meta(root, id) {
        meta.title = disk.title;
        meta.meeting_type = disk.meeting_type;
        meta.speaker_names = disk.speaker_names;
    }
    let settings = app.state::<SettingsStore>().get();
    let result = (|| -> mr_ai::Result<(String, Option<String>)> {
        let mut client = OllamaClient::new(&settings.llm_model, DEFAULT_PORT)?;
        ensure_ollama(&client)?;
        let dir = root.join(id.as_str());
        if settings.correct_transcript {
            // Proofreading is a bonus: if it fails the note is still made from the raw text.
            match correct_meeting(&dir, &settings.glossary, &mut client, &mut |_, _| {}) {
                Ok(stats) => eprintln!("transcript correction for {}: {stats:?}", id.as_str()),
                Err(e @ mr_ai::AiError::LlmUnavailable(_)) => return Err(e),
                Err(e) => eprintln!("transcript correction failed for {}: {e}", id.as_str()),
            }
        }
        let duration_ms = meta
            .ended_at
            .map(|e| (e - meta.started_at).num_milliseconds().max(0) as u64)
            .unwrap_or(0);
        let note = MeetingNote {
            title: meta.title.clone(),
            started_at: meta.started_at,
            duration_ms,
            summary: MapResult::default(),
            options: SummaryOptions {
                meeting_type: meta.meeting_type,
                speakers: meta.speaker_names.clone(),
            },
        };
        let note = summarize_meeting(&dir, note, &mut client, &mut |_, _| {})?;
        let topic = note.summary.chu_de.first().cloned();
        Ok((client.model_name().to_owned(), topic))
    })();

    match result {
        Ok((model, topic)) => {
            // name a still-default title after the main topic; keep the note header in step
            // with a rename made while the note was being written
            if let Ok(title) = crate::meeting_info::after_note(root, id, topic.as_deref()) {
                meta.title = title;
            }
            meta.status = JobStatus::Done;
            meta.attempts = 0;
            meta.llm_model = Some(model);
            true
        }
        Err(e) => {
            eprintln!("summary failed for {}: {e}", id.as_str());
            let (message, body) = match e {
                mr_ai::AiError::LlmUnavailable(_) => (
                    format!("Ollama chưa chạy hoặc chưa có model {}", settings.llm_model),
                    format!(
                        "Mở Ollama và tải model {} (trong AI & cài đặt); app sẽ thử lại khi khởi động.",
                        settings.llm_model
                    ),
                ),
                _ => (
                    "lỗi khi tạo ghi chú".to_owned(),
                    "Transcript vẫn được giữ nguyên; app sẽ thử lại khi khởi động.".to_owned(),
                ),
            };
            meta.status = JobStatus::Failed {
                stage: Stage::Summarizing,
                message,
                retryable: true,
            };
            let _ = write_meta(root, id, meta);
            ui::notify(app, "Không tạo được ghi chú", &body);
            false
        }
    }
}

/// Makes sure the local Ollama server answers with the model pulled; starts `ollama serve`
/// (installed binary only, never downloads anything) if nothing listens yet.
/// Ready = server up, model pulled, and the model runs on this machine (never a cloud model).
pub(crate) fn ensure_ollama(client: &OllamaClient) -> mr_ai::Result<()> {
    let ready = client.is_ready()? || (start_ollama_server(client) && client.is_ready()?);
    if !ready {
        return Err(mr_ai::AiError::LlmUnavailable("ollama not ready".into()));
    }
    client.ensure_local_model()
}

/// Starts `ollama serve` (installed binary only, never downloads anything) if no server
/// answers yet; true once one answers.
pub fn start_ollama_server(client: &OllamaClient) -> bool {
    if client.server_up() {
        return true;
    }
    if let Some(bin) = ollama_binary() {
        let _ = background_command(bin)
            .arg("serve")
            .env("OLLAMA_HOST", "127.0.0.1:11434")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(500));
            if client.server_up() {
                return true;
            }
        }
    }
    false
}

/// The installed `ollama` program, if any (Homebrew, the official app, or the Windows
/// installer's per-user folder).
pub fn ollama_binary() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = [
        "/opt/homebrew/bin/ollama",
        "/usr/local/bin/ollama",
        "/Applications/Ollama.app/Contents/Resources/ollama",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        // where MeeRe installs Ollama when /Applications is not writable
        candidates
            .push(PathBuf::from(home).join("Applications/Ollama.app/Contents/Resources/ollama"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.insert(0, PathBuf::from(local).join(r"Programs\Ollama\ollama.exe"));
    }
    candidates.into_iter().find(|p| p.exists())
}

/// A command that never opens a console window (Windows) for a background tool.
pub fn background_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Re-queues meetings that failed at `stage` (e.g. transcription without a model, after the
/// model has been downloaded). Returns how many were queued.
pub fn retry_failed(app: &AppHandle, root: &Path, stage: Stage) -> usize {
    let Some(jobs) = app.try_state::<JobQueue>() else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut queued = 0;
    for id in entries
        .filter_map(|e| e.ok())
        .filter_map(|e| MeetingId::parse(&e.file_name().to_string_lossy()).ok())
    {
        let Ok(mut meta) = read_meta(root, &id) else {
            continue;
        };
        if !matches!(&meta.status, JobStatus::Failed { stage: s, .. } if *s == stage) {
            continue;
        }
        meta.status = match stage {
            Stage::FinalizeRecording => JobStatus::Recording,
            Stage::Transcribing => JobStatus::Recorded,
            Stage::Summarizing => JobStatus::Transcribed,
        };
        meta.attempts = 0;
        if write_meta(root, &id, &meta).is_ok() {
            jobs.enqueue(id);
            queued += 1;
        }
    }
    queued
}
