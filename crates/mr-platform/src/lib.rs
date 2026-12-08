//! Platform-specific system-audio capture and meeting signals.
//!
//! macOS (14.2+): Core Audio process taps via the Swift bridge in `macos-bridge/`.
//! Windows (untested): WASAPI loopback of the default output + Teams mic-use detection.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{app_activity, system_audio_signature, ProcessTap, SystemAudioSource};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{app_activity, system_audio_signature, SystemAudioSource};

/// Lowers the calling thread's priority for background work (live transcription), so audio
/// capture and the UI win under load. Best-effort: errors are ignored.
pub fn lower_current_thread_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: only changes the QoS class of the calling thread.
    unsafe {
        let _ = libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    #[cfg(target_os = "windows")]
    windows::lower_current_thread_priority();
}

/// What a process tap records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TapMode {
    /// Only Microsoft Teams' audio (all of its audio client processes).
    Teams,
    /// Everything the system plays, except this app (fallback).
    SystemExceptSelf,
    /// Only Zoom's audio.
    Zoom,
    /// Only Zalo's audio.
    Zalo,
    /// A web browser (Google Meet and other web calls; the whole browser is recorded).
    Browser,
}

impl TapMode {
    /// Meeting apps the detector can watch, in priority order when several use the mic.
    pub const MEETING_APPS: [TapMode; 4] = [
        TapMode::Teams,
        TapMode::Zoom,
        TapMode::Zalo,
        TapMode::Browser,
    ];

    /// Name shown to the user ("Phát hiện cuộc họp {label}", meeting title).
    pub fn label(self) -> &'static str {
        match self {
            TapMode::Teams => "Teams",
            TapMode::Zoom => "Zoom",
            TapMode::Zalo => "Zalo",
            TapMode::Browser => "Google Meet / trình duyệt",
            TapMode::SystemExceptSelf => "âm thanh hệ thống",
        }
    }
}

/// The first watched app that is in a call (using the mic); else the first with an audio
/// client. `activity` is queried for each app of `watched` in [`TapMode::MEETING_APPS`] order.
pub fn pick_meeting_app(
    watched: &[TapMode],
    mut activity: impl FnMut(TapMode) -> AppActivity,
) -> Option<(TapMode, AppActivity)> {
    let all: Vec<(TapMode, AppActivity)> = TapMode::MEETING_APPS
        .iter()
        .filter(|m| watched.contains(m))
        .map(|&m| (m, activity(m)))
        .collect();
    all.iter()
        .find(|(_, a)| a.running && a.input_active)
        .or_else(|| all.iter().find(|(_, a)| a.running))
        .copied()
}

/// Native format of a tapped stream (interleaved f32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

/// A meeting app's audio activity, sampled for meeting detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AppActivity {
    /// A process of the app has a Core Audio client.
    pub running: bool,
    /// The app is capturing from an input device (in a call, mic open).
    pub input_active: bool,
    /// The app is playing audio.
    pub output_active: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(running: bool, input: bool) -> AppActivity {
        AppActivity {
            running,
            input_active: input,
            output_active: false,
        }
    }

    #[test]
    fn app_in_a_call_wins_over_one_that_only_plays() {
        let all = TapMode::MEETING_APPS;
        let picked = pick_meeting_app(&all, |m| match m {
            TapMode::Teams => act(true, false),
            TapMode::Zoom => act(true, true),
            _ => act(false, false),
        });
        assert_eq!(picked.map(|p| p.0), Some(TapMode::Zoom));
        let picked = pick_meeting_app(&all, |m| act(m == TapMode::Browser, false));
        assert_eq!(picked.map(|p| p.0), Some(TapMode::Browser));
        assert_eq!(pick_meeting_app(&all, |_| act(false, false)), None);
    }

    #[test]
    fn lowering_priority_is_harmless() {
        let t = std::thread::spawn(|| {
            lower_current_thread_priority();
            lower_current_thread_priority();
            1 + 1
        });
        assert_eq!(t.join().unwrap(), 2);
    }

    #[test]
    fn unwatched_apps_are_ignored() {
        let picked = pick_meeting_app(&[TapMode::Teams], |m| act(true, m == TapMode::Zoom));
        assert_eq!(picked, Some((TapMode::Teams, act(true, false))));
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("could not start audio tap: {0}")]
    TapStart(String),
    #[error("could not query audio state: {0}")]
    Query(String),
}
