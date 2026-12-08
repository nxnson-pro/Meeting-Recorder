//! Glue between the pure detector (mr-core) and the side effects (recorder, windows, tray).
//! Every event — detector ticks, consent answers, tray clicks — goes through `dispatch`,
//! which serialises them on one mutex so the state machine sees a single ordered stream.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use mr_core::clock::Millis;
use mr_core::detection::{Action, DetectionConfig, Detector, Event};
use tauri::{AppHandle, Manager};

use crate::recording::{self, ActiveRecording};
use crate::{tray, ui};

pub struct Controller {
    detector: Detector,
    recording: Option<ActiveRecording>,
    meetings_root: PathBuf,
    /// Meeting app seen by the last detector tick (what an auto recording will tap).
    meeting_app: Option<mr_platform::TapMode>,
    /// App named in the consent prompt: an accepted auto recording taps exactly this app,
    /// even if another app started a call while the prompt was open.
    prompt_app: Option<mr_platform::TapMode>,
    /// Worker processing the recording in progress (live processing on).
    live: Option<crate::live::LiveHandle>,
}

/// Shared app state (managed by Tauri).
pub struct Shared {
    controller: Mutex<Controller>,
    clock: Instant,
}

impl Shared {
    pub fn new(meetings_root: PathBuf) -> Self {
        Self {
            controller: Mutex::new(Controller {
                detector: Detector::new(DetectionConfig::default()),
                recording: None,
                meetings_root,
                meeting_app: None,
                prompt_app: None,
                live: None,
            }),
            clock: Instant::now(),
        }
    }

    /// Monotonic milliseconds since app start (never goes backwards).
    pub fn now_ms(&self) -> Millis {
        self.clock.elapsed().as_millis() as Millis
    }

    pub fn meetings_root(&self) -> PathBuf {
        self.lock().meetings_root.clone()
    }

    pub fn is_recording(&self) -> bool {
        self.lock().recording.is_some()
    }

    /// Tap mode of the recording in progress, if any.
    pub fn recording_mode(&self) -> Option<mr_platform::TapMode> {
        self.lock().recording.as_ref().map(|r| r.mode)
    }

    /// Called by the detector loop before each tick.
    pub fn set_meeting_app(&self, app: Option<mr_platform::TapMode>) {
        self.lock().meeting_app = app;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Controller> {
        // A panic while holding the lock must not brick the app: keep using the state.
        self.controller.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Side effects that touch windows/notifications. They run after the lock is released:
/// window creation hops to the main thread, which may itself be waiting for the lock.
enum UiEffect {
    ShowConsent(u64, Option<mr_platform::TapMode>),
    CloseConsent,
    Notify(&'static str, String),
    /// Queue post-processing (transcription) for a finished recording.
    Process(std::path::PathBuf),
}

/// Feeds one event to the detector and applies the resulting actions.
/// Recording start/stop happen under the lock; UI effects afterwards.
pub fn dispatch(app: &AppHandle, event: Event) {
    let shared = app.state::<Shared>();
    let settings = app
        .try_state::<crate::settings::SettingsStore>()
        .map(|s| s.get())
        .unwrap_or_default();
    let env = Env {
        app,
        my_name: &settings.my_name,
        live_processing: settings.live_processing,
    };
    let mut effects = Vec::new();
    let elapsed = {
        let mut ctl = shared.lock();
        let mut queue = ctl.detector.handle(event);
        while !queue.is_empty() {
            let mut follow_up = Vec::new();
            for action in queue {
                if let Some(ev) = apply(&mut ctl, &shared, action, &env, &mut effects) {
                    follow_up.extend(ctl.detector.handle(ev));
                }
            }
            queue = follow_up;
        }
        ctl.recording
            .as_ref()
            .map(|r| r.started.elapsed().as_secs())
    };
    for effect in effects {
        match effect {
            UiEffect::ShowConsent(id, meeting_app) => ui::show_consent(app, id, meeting_app),
            UiEffect::CloseConsent => ui::close_consent(app),
            UiEffect::Notify(title, body) => ui::notify(app, title, &body),
            UiEffect::Process(dir) => {
                let id = dir
                    .file_name()
                    .and_then(|n| mr_core::meeting_id::MeetingId::parse(&n.to_string_lossy()).ok());
                if let (Some(id), Some(jobs)) = (id, app.try_state::<crate::jobs::JobQueue>()) {
                    jobs.enqueue(id);
                }
            }
        }
    }
    tray::refresh(app, elapsed);
}

/// Runs `dispatch` off the calling thread (for handlers on the main thread, e.g. the tray).
pub fn dispatch_async(app: &AppHandle, event: Event) {
    let app = app.clone();
    std::thread::spawn(move || dispatch(&app, event));
}

/// What `apply` needs besides the controller.
struct Env<'a> {
    app: &'a AppHandle,
    my_name: &'a str,
    live_processing: bool,
}

/// Applies one action; may return an event to feed back (e.g. recording failed).
fn apply(
    ctl: &mut Controller,
    shared: &Shared,
    action: Action,
    env: &Env<'_>,
    fx: &mut Vec<UiEffect>,
) -> Option<Event> {
    match action {
        Action::ShowPrompt { prompt_id } => {
            ctl.prompt_app = ctl.meeting_app;
            fx.push(UiEffect::ShowConsent(prompt_id, ctl.prompt_app));
            let app = ctl.prompt_app.map(|m| m.label()).unwrap_or("họp");
            let scope = if ctl.prompt_app == Some(mr_platform::TapMode::Browser) {
                " (sẽ ghi toàn bộ âm thanh của trình duyệt, kể cả các tab khác)"
            } else {
                ""
            };
            fx.push(UiEffect::Notify(
                "Phát hiện cuộc họp",
                format!("Cuộc gọi {app}: ghi âm cuộc họp này?{scope} Trả lời trong cửa sổ ở góc màn hình."),
            ));
            None
        }
        Action::DismissPrompt => {
            fx.push(UiEffect::CloseConsent);
            None
        }
        Action::StartRecording { origin } => {
            if ctl.recording.is_some() {
                return None;
            }
            if crate::storage::is_relocating() {
                fx.push(UiEffect::Notify(
                    "Không ghi âm được",
                    "Đang đổi thư mục lưu, thử lại sau khi app khởi động lại.".into(),
                ));
                return Some(Event::RecordingFailed {
                    at_ms: shared.now_ms(),
                });
            }
            // manual: the user did not pick an app, so record all system audio except this app
            let app = match origin {
                mr_core::detection::RecordingOrigin::Auto => ctl.prompt_app.take(),
                mr_core::detection::RecordingOrigin::Manual => None,
            };
            match recording::start(&ctl.meetings_root, origin, app, env.my_name) {
                Ok(active) => {
                    if env.live_processing {
                        ctl.live = start_live(env.app, &ctl.meetings_root, &active);
                    }
                    ctl.recording = Some(active);
                    None
                }
                Err(message) => {
                    fx.push(UiEffect::Notify("Không ghi âm được", message));
                    Some(Event::RecordingFailed {
                        at_ms: shared.now_ms(),
                    })
                }
            }
        }
        Action::StopRecording => {
            // the worker first, so it is not reading a WAV while it is being finalized
            if let Some(live) = ctl.live.take() {
                live.stop();
            }
            if let Some(active) = ctl.recording.take() {
                match recording::stop(&ctl.meetings_root, active) {
                    Ok(dir) => {
                        fx.push(UiEffect::Notify(
                            "Đã lưu bản ghi",
                            "Đang tạo transcript…".into(),
                        ));
                        fx.push(UiEffect::Process(dir));
                    }
                    Err(message) => fx.push(UiEffect::Notify("Lỗi khi lưu bản ghi", message)),
                }
            }
            None
        }
        Action::NotifyEnded => {
            fx.push(UiEffect::Notify(
                "Cuộc họp đã kết thúc",
                "Đã dừng ghi âm tự động.".into(),
            ));
            None
        }
    }
}

/// Starts the live worker for a recording that just started.
fn start_live(
    app: &AppHandle,
    root: &std::path::Path,
    active: &ActiveRecording,
) -> Option<crate::live::LiveHandle> {
    let id = active.id()?;
    crate::live::LiveHandle::spawn(app.clone(), root, id, active.sync_probe())
}

/// Device poll while recording: switches tracks whose device changed (see
/// `recording::follow_devices`). Signatures are computed by the caller, outside the lock.
pub fn device_poll(app: &AppHandle, mic_now: Option<String>, system_now: Option<String>) {
    let shared = app.state::<Shared>();
    let messages = {
        let mut ctl = shared.lock();
        match ctl.recording.as_mut() {
            Some(active) => recording::follow_devices(active, mic_now, system_now),
            None => Vec::new(),
        }
    };
    if !messages.is_empty() {
        ui::notify(app, "Đã chuyển thiết bị âm thanh", &messages.join("\n"));
    }
}
