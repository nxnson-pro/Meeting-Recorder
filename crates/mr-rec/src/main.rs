//! Dev CLI for Phase 2: records the mic and Teams (or whole-system) audio side by side.
//!
//!   mr-rec <out_dir> [seconds=20] [--system] [--swap-after N]
//!
//! Writes `<out_dir>/mic.wav` and `<out_dir>/system.wav` (16 kHz mono 16-bit) and prints
//! per-track stats plus the mic→system sync offset. Run it from the signed .app bundle
//! (`crates/mr-rec/macos/build-app.sh`) so macOS grants the audio permissions to it.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    use mr_audio::{AudioSource, MicSource, Recorder};
    use mr_platform::{app_activity, SystemAudioSource, TapMode};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(out_dir) = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
    else {
        eprintln!("usage: mr-rec <out_dir> [seconds] [--system]");
        return ExitCode::from(2);
    };
    let seconds: u64 = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(20);
    let mut mode = if args.iter().any(|a| a == "--system") {
        TapMode::SystemExceptSelf
    } else {
        TapMode::Teams
    };

    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        eprintln!("cannot create {}: {e}", out_dir.display());
        return ExitCode::FAILURE;
    }

    match app_activity(TapMode::Teams) {
        Ok(a) => println!(
            "teams: running={} mic={} playing={}",
            a.running, a.input_active, a.output_active
        ),
        Err(e) => println!("teams: unknown ({e})"),
    }
    if mode == TapMode::Teams && !matches!(app_activity(TapMode::Teams), Ok(a) if a.running) {
        println!("Teams has no audio client; falling back to whole-system capture");
        mode = TapMode::SystemExceptSelf;
    }

    let tracks: Vec<(Box<dyn AudioSource>, PathBuf)> = vec![
        (
            Box::new(MicSource::default_device()),
            out_dir.join("mic.wav"),
        ),
        (
            Box::new(SystemAudioSource::new(mode)),
            out_dir.join("system.wav"),
        ),
    ];
    // --swap-after N: restart both sources at N s, as the app does on a device change.
    let swap_after: Option<u64> = args
        .iter()
        .position(|a| a == "--swap-after")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok());
    let mut recorder = match Recorder::start(tracks) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("could not start recording: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "recording {seconds} s ({mode:?}); native formats: {:?}",
        recorder.formats()
    );
    match swap_after.filter(|&n| n < seconds) {
        Some(n) => {
            std::thread::sleep(Duration::from_secs(n));
            println!(
                "swap mic -> {:?}",
                recorder.swap_track(0, Box::new(MicSource::default_device()))
            );
            println!(
                "swap system -> {:?}",
                recorder.swap_track(1, Box::new(SystemAudioSource::new(mode)))
            );
            std::thread::sleep(Duration::from_secs(seconds - n));
        }
        None => std::thread::sleep(Duration::from_secs(seconds)),
    }

    match recorder.stop() {
        Ok(stats) => {
            for t in &stats.tracks {
                println!(
                    "{:<6} {:>6.1} s  dropped={}  from {:?}  -> {}",
                    t.source_name,
                    t.duration_secs(),
                    t.dropped_samples,
                    t.source_format,
                    t.path.display()
                );
            }
            println!("sync offset (system - mic): {} ms", stats.sync_offset_ms);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error while stopping: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("mr-rec is macOS-only for now");
    ExitCode::FAILURE
}
