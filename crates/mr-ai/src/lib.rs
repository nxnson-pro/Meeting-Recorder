//! Local AI for Meeting Recorder.
//!
//! - [`models`]: pinned model files (whisper, Silero VAD) and SHA-256 verification.
//! - [`Transcriber`] / [`VoiceDetector`]: traits so the pipeline is testable with fakes.
//! - [`whisper`] (feature `whisper`): whisper.cpp via `whisper-rs` (Metal on macOS).
//! - [`pipeline`]: two 16 kHz tracks → labelled, de-echoed transcript files.

mod error;
pub mod models;
pub mod ollama;
pub mod summary;
pub mod pipeline;
mod wav;
#[cfg(feature = "whisper")]
pub mod whisper;

pub use error::{AiError, Result};
pub use wav::read_wav_16k_mono;

use mr_core::clock::Millis;
use mr_core::transcript::RawSegment;

/// Samples per millisecond at 16 kHz.
pub const SAMPLES_PER_MS: usize = 16;

/// Speech-to-text on 16 kHz mono f32 audio. Timestamps are relative to the slice start.
pub trait Transcriber {
    fn transcribe(&mut self, pcm_16k: &[f32]) -> Result<Vec<RawSegment>>;
}

/// Finds speech regions `(start_ms, end_ms)` in 16 kHz mono audio, sorted, non-overlapping.
pub trait VoiceDetector {
    fn voiced_regions(&mut self, pcm_16k: &[f32]) -> Result<Vec<(Millis, Millis)>>;
}
