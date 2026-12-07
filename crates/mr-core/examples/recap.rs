//! Print the copyable recap of a note: `cargo run -p mr-core --example recap -- <note.md>`
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("usage: recap <note.md>")?;
    print!(
        "{}",
        mr_core::recap::recap_text(&std::fs::read_to_string(path)?)
    );
    Ok(())
}
