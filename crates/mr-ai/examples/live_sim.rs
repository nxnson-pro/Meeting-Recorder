//! Simulate live processing on a finished meeting: grow copies of its WAVs step by step,
//! run the live steps, then time the final pass that runs after "stop".
//!   cargo run --release -p mr-ai --example live_sim -- <meeting_dir> <work_dir> [step_min]
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use mr_ai::incremental::{step_track, transcribe_meeting_incremental, LiveDir, LiveInfo};
use mr_ai::models::{locate, SILERO_VAD, WHISPER_TURBO_Q5};
use mr_ai::whisper::{SileroVad, WhisperOptions, WhisperTranscriber};
use mr_core::chunking::CloseMode;
use mr_core::transcript::Speaker;

/// Copies the first `ms` of audio (header untouched, like a recording in progress).
fn grow(src: &Path, dst: &Path, ms: u64) -> std::io::Result<bool> {
    let mut f = fs::File::open(src)?;
    let total = f.metadata()?.len();
    let want = (44 + ms * 32).min(total);
    let have = fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    if want > have {
        let mut buf = vec![0u8; (want - have) as usize];
        std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(have))?;
        f.read_exact(&mut buf)?;
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dst)?
            .write_all(&buf)?;
    }
    Ok(want >= total)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let src = PathBuf::from(args.next().ok_or("meeting_dir")?);
    let work = PathBuf::from(args.next().ok_or("work_dir")?);
    let step_ms: u64 = args.next().map(|s| s.parse()).transpose()?.unwrap_or(5) * 60_000;
    // STEP_S=20 matches the app's live tick
    let step_ms = match std::env::var("STEP_S")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
    {
        Some(secs) => secs * 1_000,
        None => step_ms,
    };
    let home = PathBuf::from(std::env::var("HOME")?);
    let app = home.join("Library/Application Support/vn.local.meetingrecorder");
    let glossary = fs::read_to_string(app.join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("glossary")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    let models = app.join("models");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work)?;
    let meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(src.join("meta.json"))?)?;
    let offset = meta["sync_offset_ms"].as_i64().unwrap_or(0);

    let live_opts = WhisperOptions {
        initial_prompt: glossary.clone(),
        ..WhisperOptions::live()
    };
    let info = LiveInfo::new(
        "turbo-q5",
        live_opts.beam_size,
        live_opts.language.as_deref(),
        &glossary,
    );
    let live = LiveDir::open(&work, &info)?;
    let mut vad = SileroVad::load(&locate(&models, &SILERO_VAD)?, live_opts.threads)?;
    let mut whisper = WhisperTranscriber::load(&locate(&models, &WHISPER_TURBO_Q5)?, live_opts)?;

    let t_live = Instant::now();
    let mut ms = 0;
    loop {
        ms += step_ms;
        let mut done = true;
        for name in ["mic.wav", "system.wav"] {
            done &= grow(&src.join(name), &work.join(name), ms)?;
        }
        for sp in [Speaker::Me, Speaker::Others] {
            let r = step_track(
                &live,
                sp,
                CloseMode::OPEN,
                &mut whisper,
                &mut vad,
                &|| false,
                &mut |_, _| {},
            )?;
            eprintln!(
                "{} min {:?}: +{} chunks, cursor {} s / {} s",
                ms / 60_000,
                sp,
                r.committed,
                r.cursor_ms / 1000,
                r.available_ms / 1000
            );
        }
        if done {
            break;
        }
    }
    eprintln!("live steps: {:.0}s", t_live.elapsed().as_secs_f32());
    drop(whisper);

    let opts = WhisperOptions {
        initial_prompt: glossary.clone(),
        ..WhisperOptions::default()
    };
    let t_final = Instant::now();
    let mut vad = SileroVad::load(&locate(&models, &SILERO_VAD)?, opts.threads)?;
    let mut whisper = WhisperTranscriber::load(&locate(&models, &WHISPER_TURBO_Q5)?, opts)?;
    let out =
        transcribe_meeting_incremental(&live, offset, &mut whisper, &mut vad, &mut |d, n| {
            eprintln!("final chunk {d}/{n}")
        })?;
    eprintln!(
        "final pass after stop: {:.1}s, {} segments",
        t_final.elapsed().as_secs_f32(),
        out.segments.len()
    );
    Ok(())
}
