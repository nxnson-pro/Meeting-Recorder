use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, AiError>;

#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("audio file {path}: {reason}")]
    Audio { path: PathBuf, reason: String },
    #[error("model file missing: {0}")]
    ModelMissing(PathBuf),
    #[error("model checksum mismatch for {0}")]
    ModelChecksum(PathBuf),
    #[error("speech recognition failed: {0}")]
    Whisper(String),
    #[error("voice detection failed: {0}")]
    Vad(String),
    #[error(transparent)]
    Core(#[from] mr_core::CoreError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("LLM server not reachable: {0}")]
    LlmUnavailable(String),
    #[error("LLM error: {0}")]
    Llm(String),
    #[error("cancelled")]
    Cancelled,
}
