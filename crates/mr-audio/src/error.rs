use thiserror::Error;

/// All errors produced by the audio pipeline.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("invalid channel count: {0}")]
    InvalidChannels(u16),
    #[error("invalid sample rate: {0}")]
    InvalidSampleRate(u32),
    #[error("resampler error: {0}")]
    Resample(String),
    #[error("wav error: {0}")]
    Wav(#[from] hound::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a valid WAV file: {0}")]
    NotWav(String),
    #[error("no default input device")]
    NoInputDevice,
    #[error("input device not found: {0}")]
    DeviceNotFound(String),
    #[error("audio device error: {0}")]
    Device(String),
    #[error("unsupported sample format: {0}")]
    UnsupportedSampleFormat(String),
    #[error("source already started")]
    AlreadyStarted,
    #[error("worker thread panicked")]
    WorkerPanicked,
    #[error("recorder needs at least one track")]
    NoTracks,
}
