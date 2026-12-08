//! Summarise a meeting folder with the local Ollama: `cargo run -p mr-ai --example summarize_dir -- <dir>`
use std::path::PathBuf;

use mr_ai::ollama::{OllamaClient, DEFAULT_MODEL, DEFAULT_PORT};
use mr_ai::summary::summarize_meeting;
use mr_core::job::MeetingMeta;
use mr_core::note::MeetingNote;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("usage: summarize_dir <meeting dir>")?,
    );
    let meta = MeetingMeta::from_json(&std::fs::read_to_string(dir.join("meta.json"))?)?;
    let duration_ms = meta
        .ended_at
        .map(|e| (e - meta.started_at).num_milliseconds().max(0) as u64)
        .unwrap_or(0);
    let note = MeetingNote {
        title: meta.title,
        started_at: meta.started_at,
        duration_ms,
        summary: Default::default(),
        // same options as the app's summarize stage
        options: mr_core::template::SummaryOptions {
            meeting_type: meta.meeting_type,
            speakers: meta.speaker_names.clone(),
        },
    };
    let model = std::env::var("MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned());
    let mut client = OllamaClient::new(&model, DEFAULT_PORT)?;
    let t = std::time::Instant::now();
    summarize_meeting(&dir, note, &mut client, &mut |d, n| {
        eprintln!("llm calls {d}/{n}")
    })?;
    eprintln!("done in {:.1}s", t.elapsed().as_secs_f32());
    print!("{}", std::fs::read_to_string(dir.join("note.md"))?);
    Ok(())
}
