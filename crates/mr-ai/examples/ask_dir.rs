//! Asks the local LLM a question about a meeting folder: `ask_dir <dir> <question> [model]`.
use mr_ai::ollama::{OllamaClient, DEFAULT_MODEL, DEFAULT_PORT};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::Path::new(&args[1]);
    let note = std::fs::read_to_string(dir.join("note.md")).unwrap_or_default();
    let transcript = std::fs::read_to_string(dir.join("transcript.txt")).unwrap_or_default();
    let model = args.get(3).map(String::as_str).unwrap_or(DEFAULT_MODEL);
    let mut client = OllamaClient::new(model, DEFAULT_PORT).expect("model");
    client.ensure_local_model().expect("local model");
    let t = std::time::Instant::now();
    match mr_ai::qa::ask(&note, &transcript, &args[2], &mut client) {
        Ok(a) => println!(
            "{:?}\n{}\ntimes: {:?}",
            t.elapsed(),
            a.tra_loi,
            a.moc_thoi_gian
        ),
        Err(e) => println!("error: {e}"),
    }
}
