//! Re-run the hallucination filter on a transcript.json and print what it drops.
//!   cargo run -q -p mr-core --example refilter -- <transcript.json>
use mr_core::hallucination::filter_hallucinations;
use mr_core::transcript::Segment;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: refilter <transcript.json>")?;
    let segs: Vec<Segment> = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    for s in &segs {
        let out = filter_hallucinations(vec![s.clone()]);
        let kept = out.first().map(|o| o.text.as_str()).unwrap_or("");
        if kept != s.text {
            let t: String = s.text.chars().take(90).collect();
            let k: String = kept.chars().take(90).collect();
            println!("[{}s] {t}\n    -> {k}\n", s.start_ms / 1000);
        }
    }
    Ok(())
}
