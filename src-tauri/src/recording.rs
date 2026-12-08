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
use mr_core::transcript::{clean_speaker_name, SpeakerNames};
use mr_platform::{app_activity, system_audio_signature, SystemAudioSource, TapMode};

/// Track order in the recorder.
const MIC_TRACK: usize = 0;
const SYSTEM_TRACK: usize = 1;
/// A new device must be seen this many polls in a row (1 s apart) before switching.
const STABLE_POLLS: u8 = 2;

/// A recording in progress.
pub struct ActiveRecording {
    recorder: Recorder,
    meta: MeetingMeta,
    dir: PathBuf,
    pub started: Instant,
    pub mode: TapMode,
    mic_device: DeviceWatch,
    system_device: DeviceWatch,
}

impl ActiveRecording {
    /// Id of the meeting being recorded.
    pub fn id(&self) -> Option<MeetingId> {
        MeetingId::parse(&self.meta.id).ok()
    }

    /// Reads the tracks' sync offset while recording (see [`Recorder::sync_probe`]).
    pub fn sync_probe(&self) -> mr_audio::SyncProbe {
        self.recorder.sync_probe()
    }
}

/// Follows one track's device: debounces changes of its signature.
struct DeviceWatch {
    current: Option<String>,
    candidate: Option<String>,
    seen: u8,
}

impl DeviceWatch {
    fn new(current: Option<String>) -> Self {
        Self {
            current,
            candidate: None,
            seen: 0,
        }
    }

    /// Feeds the signature polled now; returns it once a different one has been stable.
    /// `None` (nothing to capture right now, e.g. Teams briefly without an audio client)
    /// never triggers a switch.
    fn poll(&mut self, now: Option<String>) -> Option<String> {
        let Some(now) = now else {
            self.candidate = None;
            self.seen = 0;
            return None;
        };
        if self.current.as_deref() == Some(now.as_str()) {
            self.candidate = None;
            self.seen = 0;
            return None;
        }
        if self.candidate.as_deref() == Some(now.as_str()) {
            self.seen = self.seen.saturating_add(1);
        } else {
            self.candidate = Some(now);
            self.seen = 1;
        }
        if self.seen >= STABLE_POLLS {
            self.seen = 0;
            return self.candidate.take();
        }
        None
    }
}

/// Switches a track to the current device when its device changed (headset plugged in or
/// out, Teams moved to another speaker, Teams restarted its audio process). Returns
/// messages for the user.
pub fn follow_devices(
    active: &mut ActiveRecording,
    mic_now: Option<String>,
    system_now: Option<String>,
) -> Vec<String> {
    let mut messages = Vec::new();
    if let Some(sig) = active.mic_device.poll(mic_now) {
        match active
            .recorder
            .swap_track(MIC_TRACK, Box::new(MicSource::default_device()))
        {
            Ok(_) => {
                messages.push(format!("Micro: {sig}"));
                active.mic_device.current = Some(sig);
            }
            Err(e) => eprintln!("mic switch failed: {e}"),
        }
    }
    if let Some(sig) = active.system_device.poll(system_now) {
        match active
            .recorder
            .swap_track(SYSTEM_TRACK, Box::new(SystemAudioSource::new(active.mode)))
        {
            Ok(_) => {
                messages.push("Âm thanh cuộc họp: đã theo thiết bị phát mới".to_owned());
                active.system_device.current = Some(sig);
            }
            Err(e) => eprintln!("system audio switch failed: {e}"),
        }
    }
    messages
}

/// Creates `<root>/<YYYY-MM-DD_HHMMSS_slug>/`, writes meta.json (status Recording) and starts
/// both tracks. On failure nothing keeps recording; an empty folder may remain.
/// `meeting_app` = the app the detector saw in a call; its audio is tapped. Without one (or
/// if it has no audio client any more) all system audio except this app is recorded.
pub fn start(
    root: &Path,
    origin: RecordingOrigin,
    meeting_app: Option<TapMode>,
    my_name: &str,
) -> Result<ActiveRecording, String> {
    fs::create_dir_all(root).map_err(|e| format!("không tạo được thư mục lưu: {e}"))?;
    let started_at = Local::now().fixed_offset();
    let mode = match meeting_app {
        Some(app) if matches!(app_activity(app), Ok(a) if a.running) => app,
        _ => TapMode::SystemExceptSelf,
    };
    let title = default_title(origin, mode);
    let title = title.as_str();
    let base = meeting_dir_name(&started_at, title);
    let name =
        unique_dir_name(&base, |n| root.join(n).exists()).ok_or("quá nhiều cuộc họp trùng tên")?;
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
        meeting_type: Default::default(),
        speaker_names: SpeakerNames {
            me: clean_speaker_name(my_name),
            others: String::new(),
        },
        source_app: (mode != TapMode::SystemExceptSelf).then(|| mode.label().to_owned()),
        fresh_transcript: false,
    };
    write_meta(root, &id, &meta)?;

    let mic_device = DeviceWatch::new(MicSource::default_input_name());
    let system_device = DeviceWatch::new(system_audio_signature(mode));
    let tracks: Vec<(Box<dyn AudioSource>, PathBuf)> = vec![
        (
            Box::new(MicSource::default_device()),
            meeting_file(root, &id, FileKind::Mic),
        ),
        (
            Box::new(SystemAudioSource::new(mode)),
            meeting_file(root, &id, FileKind::System),
        ),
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
    Ok(ActiveRecording {
        recorder,
        meta,
        dir,
        started: Instant::now(),
        mode,
        mic_device,
        system_device,
    })
}

/// Stops both tracks, finalizes the WAVs and marks meta.json as Recorded.
pub fn stop(root: &Path, active: ActiveRecording) -> Result<PathBuf, String> {
    let ActiveRecording {
        recorder,
        mut meta,
        dir,
        ..
    } = active;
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
/// Serialises every meta.json write (jobs, recorder, user edits), so they cannot interleave.
static META_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Writes meta.json for the pipeline (status, models…). The fields the user edits (title,
/// template, speaker names) are taken from the file on disk, so a job holding an older copy
/// never reverts an edit made while it ran.
pub fn write_meta(root: &Path, id: &MeetingId, meta: &MeetingMeta) -> Result<(), String> {
    let _guard = META_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut meta = meta.clone();
    if let Ok(disk) = read_meta(root, id) {
        meta.title = disk.title;
        meta.meeting_type = disk.meeting_type;
        meta.speaker_names = disk.speaker_names;
    }
    write_meta_file(root, id, &meta)
}

/// Title a new recording gets until the user (or the AI note) names it.
pub fn default_title(origin: RecordingOrigin, mode: TapMode) -> String {
    match (origin, mode) {
        (RecordingOrigin::Auto, TapMode::SystemExceptSelf) => "Cuộc họp".to_owned(),
        (RecordingOrigin::Auto, app) => format!("Cuộc họp {}", app.label()),
        (RecordingOrigin::Manual, _) => "Ghi âm".to_owned(),
    }
}

/// True for a title the app gave by default (never one the user typed).
pub fn is_default_title(title: &str) -> bool {
    title == "Ghi âm"
        || title == "Cuộc họp"
        || TapMode::MEETING_APPS
            .iter()
            .any(|m| title == default_title(RecordingOrigin::Auto, *m))
}

/// Changes the user-editable fields (under the same lock as [`write_meta`]).
pub fn update_meta_info(
    root: &Path,
    id: &MeetingId,
    change: impl FnOnce(&mut MeetingMeta) -> Result<(), String>,
) -> Result<MeetingMeta, String> {
    let _guard = META_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut meta = read_meta(root, id)?;
    change(&mut meta)?;
    write_meta_file(root, id, &meta)?;
    Ok(meta)
}

fn write_meta_file(root: &Path, id: &MeetingId, meta: &MeetingMeta) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
    use super::DeviceWatch;

    fn s(v: &str) -> Option<String> {
        Some(v.to_owned())
    }

    #[test]
    fn switches_only_after_a_stable_change() {
        let mut w = DeviceWatch::new(s("speakers"));
        assert_eq!(w.poll(s("speakers")), None);
        assert_eq!(w.poll(s("airpods")), None);
        assert_eq!(w.poll(s("airpods")), s("airpods"));
    }

    #[test]
    fn flapping_and_missing_values_do_not_switch() {
        let mut w = DeviceWatch::new(s("a"));
        assert_eq!(w.poll(s("b")), None);
        assert_eq!(w.poll(s("a")), None);
        assert_eq!(w.poll(s("b")), None);
        assert_eq!(w.poll(None), None);
        assert_eq!(w.poll(s("b")), None);
        assert_eq!(w.poll(None), None);
        assert_eq!(w.poll(None), None);
    }

    #[test]
    fn unknown_start_device_is_adopted_when_it_appears() {
        let mut w = DeviceWatch::new(None);
        assert_eq!(w.poll(s("teams@speakers")), None);
        assert_eq!(w.poll(s("teams@speakers")), s("teams@speakers"));
    }
}
