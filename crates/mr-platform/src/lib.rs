//! Platform-specific system-audio capture and meeting signals.
//!
//! macOS (14.2+): Core Audio process taps via the Swift bridge in `macos-bridge/`.
//! Windows (untested): WASAPI loopback of the default output + Teams mic-use detection.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{system_audio_signature, teams_activity, ProcessTap, SystemAudioSource};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{system_audio_signature, teams_activity, SystemAudioSource};

/// What a process tap records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapMode {
    /// Only Microsoft Teams' audio (all of its audio client processes).
    Teams,
    /// Everything the system plays, except this app (fallback).
    SystemExceptSelf,
}

/// Native format of a tapped stream (interleaved f32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

/// Teams audio activity, sampled for meeting detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TeamsActivity {
    /// A Teams process has a Core Audio client.
    pub running: bool,
    /// Teams is capturing from an input device (in a call, mic open).
    pub input_active: bool,
    /// Teams is playing audio.
    pub output_active: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("could not start audio tap: {0}")]
    TapStart(String),
    #[error("could not query audio state: {0}")]
    Query(String),
}
