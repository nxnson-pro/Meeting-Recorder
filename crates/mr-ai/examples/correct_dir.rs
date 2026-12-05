//! Proofread a meeting folder's transcript with the local Ollama:
//! `cargo run -p mr-ai --example correct_dir -- <dir> [glossary]`
use std::path::PathBuf;

use mr_ai::correct::correct_meeting;
use mr_ai::ollama::{OllamaClient, DEFAULT_MODEL, DEFAULT_PORT};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("usage: correct_dir <dir> [glossary]")?,
    );
    let glossary = std::env::args().nth(2).unwrap_or_default();
    let mut client = OllamaClient::new(DEFAULT_MODEL, DEFAULT_PORT)?;
    let t = std::time::Instant::now();
    let stats = correct_meeting(&dir, &glossary, &mut client, &mut |d, n| {
        eprintln!("batch {d}/{n}")
    })?;
    eprintln!("{stats:?} in {:.1}s", t.elapsed().as_secs_f32());
    print!("{}", std::fs::read_to_string(dir.join("transcript.txt"))?);
    Ok(())
}
