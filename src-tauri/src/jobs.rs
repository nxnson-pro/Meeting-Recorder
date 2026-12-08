//! Background processing after a recording: finalize audio → transcribe → summarize (note.md).
//! One worker thread, one meeting at a time, so whisper and the LLM never compete for RAM.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Local};
use mr_ai::correct::{correct_meeting_cached, ProofreadCache};
use mr_ai::incremental::{transcribe_meeting_incremental, LiveDir, LiveInfo, LIVE_DIR};
use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::ollama::{ChatModel, OllamaClient, DEFAULT_PORT};
use mr_ai::pipeline::{transcribe_meeting, Progress};
use mr_ai::summary::{summarize_meeting_cached, DirMapCache, MapCache};
use mr_ai::whisper::{SileroVad, WhisperOptions, WhisperTranscriber};
use mr_core::job::{next_stage_on_resume, JobStatus, MeetingMeta, Stage};
use mr_core::mapreduce::MapResult;
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::note::MeetingNote;
use mr_core::template::SummaryOptions;
use tauri::{AppHandle, Manager};

use crate::settings::{Settings, SettingsStore};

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
                    // a panic must fail this meeting, not end the queue
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        process(&app, &meetings_root, &models_dir, &id)
                    }));
                    if run.is_err() {
                        fail_after_panic(&meetings_root, &id);
                    }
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

/// Marks the meeting failed (retryable) at the stage a panic interrupted.
fn fail_after_panic(root: &Path, id: &MeetingId) {
    eprintln!("processing {} panicked", id.as_str());
    if let Ok(mut meta) = read_meta(root, id) {
        meta.status = panic_failure(&meta.status);
        let _ = write_meta(root, id, &meta);
    }
}

/// Status after a panic while the meeting was at `status`.
fn panic_failure(status: &JobStatus) -> JobStatus {
    let stage = match status {
        JobStatus::Recording => Stage::FinalizeRecording,
        JobStatus::Recorded | JobStatus::Transcribing { .. } => Stage::Transcribing,
        JobStatus::Transcribed | JobStatus::Summarizing => Stage::Summarizing,
        JobStatus::Done | JobStatus::Failed { .. } => return status.clone(),
    };
    JobStatus::Failed {
        stage,
        message: "lỗi không mong muốn khi xử lý".into(),
        retryable: true,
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
    if !app.state::<SettingsStore>().get().live_processing {
        wipe_live(&root.join(id.as_str()));
    }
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
    // waits for the live worker to let go of whisper and live/
    let _heavy = crate::heavy::lock();
    take_fresh_transcript(&root.join(id.as_str()), &mut meta.fresh_transcript);
    meta.attempts += 1;
    meta.status = JobStatus::Transcribing {
        done_chunks: 0,
        total_chunks: 0,
    };
    let _ = write_meta(root, id, meta);

    let dir = root.join(id.as_str());
    let settings = app.state::<SettingsStore>().get();
    let mut last_written = 0;
    let progress_meta = meta.clone();
    let result = run_whisper(
        models,
        &dir,
        &settings,
        meta.sync_offset_ms,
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
    );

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

/// A re-run must not reuse `live/`: deletes it (the caller holds the heavy lock) and clears
/// `fresh` once it is gone.
fn take_fresh_transcript(dir: &Path, fresh: &mut bool) {
    if *fresh {
        discard_live(dir);
        *fresh = dir.join(LIVE_DIR).exists();
    }
}

/// whisper on the whole meeting: resumes what was transcribed while recording when live
/// processing is on, else the batch pass. whisper and VAD are dropped on return.
fn run_whisper(
    models: &Path,
    dir: &Path,
    settings: &Settings,
    sync_offset_ms: i64,
    progress: Progress<'_>,
) -> mr_ai::Result<()> {
    let options = whisper_options(&settings.glossary, false);
    let mut vad = SileroVad::load(&locate(models, &SILERO_VAD)?, options.threads)?;
    let info = live_info(&options);
    let mut whisper = WhisperTranscriber::load(&locate(models, &WHISPER_TURBO_Q5)?, options)?;
    if settings.live_processing {
        let live = LiveDir::open(dir, &info)?;
        transcribe_meeting_incremental(&live, sync_offset_ms, &mut whisper, &mut vad, progress)?;
    } else {
        transcribe_meeting(dir, sync_offset_ms, &mut whisper, &mut vad, progress)?;
    }
    Ok(())
}

/// whisper options for a meeting; `live` = while recording (fewer threads, same output).
pub(crate) fn whisper_options(glossary: &str, live: bool) -> WhisperOptions {
    let base = if live {
        WhisperOptions::live()
    } else {
        WhisperOptions::default()
    };
    WhisperOptions {
        initial_prompt: glossary.to_owned(),
        ..base
    }
}

/// Fingerprint of `live/` for `options`. The live worker and the final pass both build it
/// here, so what was transcribed while recording is reused.
pub(crate) fn live_info(options: &WhisperOptions) -> LiveInfo {
    LiveInfo::new(
        WHISPER_TURBO_Q5.id,
        options.beam_size,
        options.language.as_deref(),
        &options.initial_prompt,
    )
}

/// Note template and speaker names of a meeting (same for map summaries made while
/// recording and the final note).
pub(crate) fn summary_options(meta: &MeetingMeta) -> SummaryOptions {
    SummaryOptions {
        meeting_type: meta.meeting_type,
        speakers: meta.speaker_names.clone(),
    }
}

/// Deletes `<meeting>/live/` (stale caches), waiting for whoever writes to it.
pub(crate) fn wipe_live(dir: &Path) {
    if dir.join(LIVE_DIR).exists() {
        let _heavy = crate::heavy::lock();
        discard_live(dir);
    }
}

/// Deletes `<meeting>/live/` without waiting (for a meeting that is neither recording nor
/// queued: a write racing with this only leaves a folder without `info.json`, which the
/// next [`LiveDir::open`] wipes).
pub(crate) fn discard_live(dir: &Path) {
    let live = dir.join(LIVE_DIR);
    match std::fs::remove_dir_all(&live) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("cannot delete {}: {e}", live.display());
        }
        _ => {}
    }
}

/// Returns true on success. On failure meta.json is marked Failed (retryable).
fn summarize(app: &AppHandle, root: &Path, id: &MeetingId, meta: &mut MeetingMeta) -> bool {
    let _heavy = crate::heavy::lock();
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
    let result = write_note(&settings, &root.join(id.as_str()), id, meta);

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

/// Proofreads (if on) and writes note.md; returns the model name and the main topic.
/// Results cached in `live/` while recording are reused, and `live/` is deleted once the
/// note exists.
fn write_note(
    settings: &Settings,
    dir: &Path,
    id: &MeetingId,
    meta: &MeetingMeta,
) -> mr_ai::Result<(String, Option<String>)> {
    let mut client = OllamaClient::new(&settings.llm_model, DEFAULT_PORT)?;
    ensure_ollama(&client)?;
    let live = open_live_caches(dir, settings);
    if settings.correct_transcript {
        proofread(dir, id, settings, &mut client, live.as_ref())?;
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
        options: summary_options(meta),
    };
    let mut map_cache = live.as_ref().map(|l| DirMapCache::new(l.map_dir()));
    let cache = map_cache.as_mut().map(|c| c as &mut dyn MapCache);
    let note = summarize_meeting_cached(dir, note, &mut client, cache, &mut |_, _| {})?;
    if let Some(Err(e)) = live.as_ref().map(LiveDir::wipe) {
        eprintln!("cannot delete live/ of {}: {e}", id.as_str());
    }
    let topic = note.summary.chu_de.first().cloned();
    Ok((client.model_name().to_owned(), topic))
}

/// `live/` of a meeting transcribed with live processing (its caches), if there is one.
fn open_live_caches(dir: &Path, settings: &Settings) -> Option<LiveDir> {
    if !settings.live_processing || !dir.join(LIVE_DIR).is_dir() {
        return None;
    }
    let info = live_info(&whisper_options(&settings.glossary, false));
    LiveDir::open(dir, &info).ok()
}

/// Proofreading is a bonus: if it fails the note is still made from the raw text. Lines
/// proofread while recording come from `live/proofread.json`.
fn proofread(
    dir: &Path,
    id: &MeetingId,
    settings: &Settings,
    client: &mut OllamaClient,
    live: Option<&LiveDir>,
) -> mr_ai::Result<()> {
    let mut cache = live.map(|l| ProofreadCache::load(&l.proofread_path()));
    let result = correct_meeting_cached(
        dir,
        &settings.glossary,
        client,
        cache.as_mut(),
        &mut |_, _| {},
    );
    if let (Some(l), Some(c)) = (live, &cache) {
        let _ = c.save(&l.proofread_path());
    }
    match result {
        Ok(stats) => eprintln!("transcript correction for {}: {stats:?}", id.as_str()),
        Err(e @ mr_ai::AiError::LlmUnavailable(_)) => return Err(e),
        Err(e) => eprintln!("transcript correction failed for {}: {e}", id.as_str()),
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use mr_core::detection::RecordingOrigin;
    use mr_core::job::CURRENT_SCHEMA_VERSION;
    use mr_core::template::MeetingType;
    use mr_core::transcript::SpeakerNames;

    #[test]
    fn live_and_final_passes_share_the_fingerprint() {
        let live = whisper_options("Minh, Kubernetes", true);
        let fin = whisper_options("Minh, Kubernetes", false);
        assert_eq!(live.initial_prompt, "Minh, Kubernetes");
        assert!(live.threads <= fin.threads);
        assert_eq!(live_info(&live), live_info(&fin));
        assert_eq!(live_info(&fin).whisper_model, WHISPER_TURBO_Q5.id);
        assert_ne!(
            live_info(&fin),
            live_info(&whisper_options("Lan", false)),
            "a new glossary starts over"
        );
    }

    #[test]
    fn summary_options_follow_the_meeting() {
        let meta = MeetingMeta {
            schema_version: CURRENT_SCHEMA_VERSION,
            id: "2026-12-01_090000_a".into(),
            title: "t".into(),
            started_at: chrono::DateTime::parse_from_rfc3339("2026-12-01T09:00:00+07:00").unwrap(),
            ended_at: None,
            origin: RecordingOrigin::Manual,
            sync_offset_ms: 0,
            status: JobStatus::Recording,
            attempts: 0,
            whisper_model: None,
            llm_model: None,
            meeting_type: MeetingType::default(),
            speaker_names: SpeakerNames {
                me: "Sơn".into(),
                others: "Khách".into(),
            },
            source_app: None,
            fresh_transcript: false,
        };
        let opts = summary_options(&meta);
        assert_eq!(opts.speakers, meta.speaker_names);
        assert_eq!(opts.meeting_type, meta.meeting_type);
    }

    #[test]
    fn wipe_live_removes_only_the_live_folder() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("live/map")).unwrap();
        std::fs::write(d.path().join("live/mic.jsonl"), "{}").unwrap();
        std::fs::write(d.path().join("mic.wav"), "x").unwrap();
        wipe_live(d.path());
        assert!(!d.path().join("live").exists());
        assert!(d.path().join("mic.wav").exists());
        wipe_live(d.path()); // nothing to do
    }

    #[test]
    fn a_rerun_wipes_live_before_transcribing_and_clears_the_mark() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("live")).unwrap();
        std::fs::write(d.path().join("live/mic.jsonl"), "{}").unwrap();
        let mut fresh = false;
        take_fresh_transcript(d.path(), &mut fresh);
        assert!(
            d.path().join("live/mic.jsonl").exists(),
            "normal stop keeps live/"
        );
        fresh = true;
        take_fresh_transcript(d.path(), &mut fresh);
        assert!(!d.path().join("live").exists());
        assert!(!fresh);
    }

    #[test]
    fn a_panic_fails_the_stage_it_happened_in() {
        let failed = |st: JobStatus| match panic_failure(&st) {
            JobStatus::Failed {
                stage, retryable, ..
            } => (stage, retryable),
            other => panic!("{other:?}"),
        };
        let transcribing = JobStatus::Transcribing {
            done_chunks: 1,
            total_chunks: 4,
        };
        assert_eq!(failed(transcribing), (Stage::Transcribing, true));
        assert_eq!(failed(JobStatus::Recorded), (Stage::Transcribing, true));
        assert_eq!(failed(JobStatus::Summarizing), (Stage::Summarizing, true));
        assert_eq!(failed(JobStatus::Transcribed), (Stage::Summarizing, true));
        assert_eq!(
            failed(JobStatus::Recording),
            (Stage::FinalizeRecording, true)
        );
    }
}
