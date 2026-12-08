//! Audio capture pipeline for MeeRe.
//!
//! Data flow per track:
//! `AudioSource` (real-time thread) -> [`CaptureSink`] (lock-free ring, no alloc)
//! -> worker thread: [`Downmixer`] -> [`Resampler16k`] -> [`WavSink`] (16 kHz mono i16).

mod dsp;
mod error;
mod format;
mod mic;
#[cfg(any(test, feature = "mock"))]
mod mock;
mod recorder;
mod resample;
mod sink;
mod source;
mod track;
mod wav;

#[cfg(test)]
mod tests;

pub use dsp::{downmix_to_mono, Downmixer};
pub use error::AudioError;
pub use format::{StreamFormat, TARGET_SAMPLE_RATE};
pub use mic::MicSource;
#[cfg(any(test, feature = "mock"))]
pub use mock::MockAudioSource;
pub use recorder::{host_time_offset_ms, Recorder, RecorderStats, SyncProbe};
pub use resample::Resampler16k;
pub use sink::{CaptureReader, CaptureSink};
pub use source::AudioSource;
pub use track::{TrackRecorder, TrackStats, RING_CAPACITY_SAMPLES};
pub use wav::{repair_wav_header, RepairReport, WavSink};

/// Crate-wide result alias.
pub type Result<T> = std::result::Result<T, AudioError>;
