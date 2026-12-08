//! Transcribe a recorded meeting folder with the real whisper + Silero VAD models.
//!   cargo run --release -p mr-ai --example transcribe_dir -- <meeting_dir> [models_dir]
//! Reads sync_offset_ms from meta.json if present, and the glossary from settings.json. Prints timing and the transcript.

use std::path::PathBuf;
use std::time::Instant;

use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::pipeline::transcribe_meeting;
use mr_ai::whisper::{SileroVad, WhisperOptions, WhisperTranscriber};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(
        args.next()
            .ok_or("usage: transcribe_dir <meeting_dir> [models_dir]")?,
    );
    let models = args.next().map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join("Library/Application Support/vn.local.meetingrecorder/models")
    });
    let offset = std::fs::read_to_string(dir.join("meta.json"))
        .ok()
        .and_then(|s| mr_core::job::MeetingMeta::from_json(&s).ok())
        .map(|m| m.sync_offset_ms)
        .unwrap_or(0);

    // the app passes the user's glossary as whisper's prompt; without it the first chunks
    // of a quiet call can turn into YouTube outros, so match the app
    let glossary = models
        .parent()
        .and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("glossary")?.as_str().map(str::to_owned))
        .unwrap_or_default();

    let t0 = Instant::now();
    let options = WhisperOptions {
        initial_prompt: glossary,
        ..WhisperOptions::default()
    };
    let mut vad = SileroVad::load(&locate(&models, &SILERO_VAD)?, options.threads)?;
    let mut whisper = WhisperTranscriber::load(&locate(&models, &WHISPER_TURBO_Q5)?, options)?;
    eprintln!("models loaded in {:.1}s", t0.elapsed().as_secs_f32());

    let t1 = Instant::now();
    let out = transcribe_meeting(&dir, offset, &mut whisper, &mut vad, &mut |d, n| {
        eprintln!("chunk {d}/{n}")
    })?;
    let secs = t1.elapsed().as_secs_f32();
    eprintln!(
        "transcribed {:.1}s of audio in {:.1}s ({:.1}x realtime), {} segments, offset {offset} ms",
        out.duration_ms as f32 / 1000.0,
        secs,
        out.duration_ms as f32 / 1000.0 / secs.max(0.01),
        out.segments.len()
    );
    print!("{}", std::fs::read_to_string(dir.join("transcript.txt"))?);
    Ok(())
}
