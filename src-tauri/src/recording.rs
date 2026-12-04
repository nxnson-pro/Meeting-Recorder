//! Starting/stopping a meeting recording on disk: folder, meta.json, mic + system tracks.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::Local;
use mr_audio::{AudioSource, MicSource, Recorder};
use mr_core::detection::RecordingOrigin;
use mr_core::job::{JobStatus, MeetingMeta, CURRENT_SCHEMA_VERSION};
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::storage_layout::{meeting_dir_name, unique_dir_name};
use mr_platform::{teams_activity, SystemAudioSource, TapMode};

/// A recording in progress.
pub struct ActiveRecording {
    recorder: Recorder,
    meta: MeetingMeta,
    dir: PathBuf,
    pub started: Instant,
}

/// Creates `<root>/<YYYY-MM-DD_HHMMSS_slug>/`, writes meta.json (status Recording) and starts
/// both tracks. On failure nothing keeps recording; an empty folder may remain.
pub fn start(root: &Path, origin: RecordingOrigin) -> Result<ActiveRecording, String> {
    fs::create_dir_all(root).map_err(|e| format!("không tạo được thư mục lưu: {e}"))?;
    let started_at = Local::now().fixed_offset();
    let title = match origin {
        RecordingOrigin::Auto => "Cuộc họp Teams",
        RecordingOrigin::Manual => "Ghi âm",
    };
    let base = meeting_dir_name(&started_at, title);
    let name = unique_dir_name(&base, |n| root.join(n).exists()).ok_or("quá nhiều cuộc họp trùng tên")?;
    let id = MeetingId::parse(&name).map_err(|e| e.to_string())?;
    let dir = root.join(id.as_str());
    // create_dir (not _all): fails if it appeared in the meantime instead of reusing it.
    fs::create_dir(&dir).map_err(|e| format!("không tạo được thư mục cuộc họp: {e}"))?;

    let meta = MeetingMeta {
        schema_version: CURRENT_SCHEMA_VERSION,
        id: id.as_str().to_owned(),
        title: title.to_owned(),
        started_at,
        ended_at: None,
        origin,
        sync_offset_ms: 0,
        status: JobStatus::Recording,
        attempts: 0,
        whisper_model: None,
        llm_model: None,
    };
    write_meta(root, &id, &meta)?;

    // Teams-only tap when Teams has an audio client; otherwise all system audio but our own.
    let mode = match teams_activity() {
        Ok(a) if a.running => TapMode::Teams,
        _ => TapMode::SystemExceptSelf,
    };
    let tracks: Vec<(Box<dyn AudioSource>, PathBuf)> = vec![
        (Box::new(MicSource::default_device()), meeting_file(root, &id, FileKind::Mic)),
        (Box::new(SystemAudioSource::new(mode)), meeting_file(root, &id, FileKind::System)),
    ];
    let recorder = match Recorder::start(tracks) {
        Ok(r) => r,
        Err(e) => {
            // Nothing was recorded: remove the folder (meta.json only) so it does not show up
            // as an empty meeting that the job queue would then "transcribe".
            let _ = fs::remove_dir_all(&dir);
            return Err(format!("không bắt đầu ghi được: {e}"));
        }
    };
    Ok(ActiveRecording { recorder, meta, dir, started: Instant::now() })
}

/// Stops both tracks, finalizes the WAVs and marks meta.json as Recorded.
pub fn stop(root: &Path, active: ActiveRecording) -> Result<PathBuf, String> {
    let ActiveRecording { recorder, mut meta, dir, .. } = active;
    let result = recorder.stop();
    meta.ended_at = Some(Local::now().fixed_offset());
    match &result {
        Ok(stats) => {
            meta.sync_offset_ms = stats.sync_offset_ms;
            meta.status = JobStatus::Recorded;
        }
        Err(e) => {
            meta.status = JobStatus::Failed {
                stage: mr_core::job::Stage::FinalizeRecording,
                message: "lỗi khi dừng ghi âm".into(),
                retryable: true,
            };
            eprintln!("recorder stop error: {e}");
        }
    }
    let id = MeetingId::parse(&meta.id).map_err(|e| e.to_string())?;
    write_meta(root, &id, &meta)?;
    result.map(|_| dir).map_err(|e| e.to_string())
}

/// Atomic write: temp file in the same folder, then rename over meta.json.
pub fn write_meta(root: &Path, id: &MeetingId, meta: &MeetingMeta) -> Result<(), String> {
    let path = meeting_file(root, id, FileKind::Meta);
    let tmp = path.with_extension("json.tmp");
    let json = meta.to_json().map_err(|e| e.to_string())?;
    fs::write(&tmp, json).map_err(|e| format!("không ghi được meta.json: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("không ghi được meta.json: {e}"))
}

/// Reads and validates meta.json (size-capped by `MeetingMeta::from_json`).
pub fn read_meta(root: &Path, id: &MeetingId) -> Result<MeetingMeta, String> {
    let path = meeting_file(root, id, FileKind::Meta);
    let json = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let meta = MeetingMeta::from_json(&json).map_err(|e| e.to_string())?;
    if meta.id != id.as_str() {
        return Err("meta.json id does not match its folder".into());
    }
    Ok(meta)
}
