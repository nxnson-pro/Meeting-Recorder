//! Local AI for MeeRe.
//!
//! - [`models`]: pinned model files (whisper, Silero VAD) and SHA-256 verification.
//! - [`Transcriber`] / [`VoiceDetector`]: traits so the pipeline is testable with fakes.
//! - [`whisper`] (feature `whisper`): whisper.cpp via `whisper-rs` (Metal on macOS).
//! - [`pipeline`]: two 16 kHz tracks → labelled, de-echoed transcript files.
//! - [`incremental`]: the same while recording, chunk by chunk, persisted in `live/`.

pub mod clip;
pub mod correct;
mod error;
pub mod incremental;
pub mod level;
pub mod models;
pub mod ollama;
pub mod pipeline;
pub mod qa;
pub mod summary;
mod wav;
#[cfg(feature = "whisper")]
pub mod whisper;

pub use error::{AiError, Result};
pub use wav::{
    is_16k_mono_pcm16_wav, read_wav_16k_mono, read_wav_16k_mono_range, wav_available_ms, WavState,
};

use mr_core::clock::Millis;
use mr_core::transcript::RawSegment;

/// Revision of what turns whisper output into committed live segments. Bump it whenever
/// whisper post-processing, hallucination filtering or VAD changes: it is part of
/// `live/info.json`, so chunks transcribed by an older build are redone.
pub const PIPELINE_REV: u32 = 3;

/// Samples per millisecond at 16 kHz.
pub const SAMPLES_PER_MS: usize = 16;

/// Speech-to-text on 16 kHz mono f32 audio. Timestamps are relative to the slice start.
pub trait Transcriber {
    /// `context` = text spoken just before this slice (same speaker track), used as a hint
    /// so sentences cut at a chunk border, names and spellings stay consistent.
    fn transcribe(&mut self, pcm_16k: &[f32], context: &str) -> Result<Vec<RawSegment>>;
}

/// Characters of previous text passed as context to the next chunk.
pub const CONTEXT_CHARS: usize = 200;

/// The last `max_chars` characters of `text`, starting at a word boundary.
pub fn tail_words(text: &str, max_chars: usize) -> &str {
    let text = text.trim();
    let count = text.chars().count();
    if count <= max_chars {
        return text;
    }
    let start = text
        .char_indices()
        .nth(count - max_chars)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let tail = &text[start..];
    // Already at a word start: keep it whole.
    if text[..start].ends_with(char::is_whitespace) {
        return tail;
    }
    match tail.find(char::is_whitespace) {
        Some(ws) if ws + 1 < tail.len() => tail[ws..].trim_start(),
        _ => tail,
    }
}

/// Lower-case hex SHA-256 (cache keys and fingerprints).
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Finds speech regions `(start_ms, end_ms)` in 16 kHz mono audio, sorted, non-overlapping.
pub trait VoiceDetector {
    fn voiced_regions(&mut self, pcm_16k: &[f32]) -> Result<Vec<(Millis, Millis)>>;
}
