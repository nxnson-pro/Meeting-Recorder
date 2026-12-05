//! Manual check of the Swift bridge: prints Teams activity, then taps for N seconds and
//! prints the peak level per second. Run from a signed .app for the permission to apply.
//!   cargo run -p mr-platform --example tap_probe -- [seconds] [--system]

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--signatures") {
        use mr_platform::{system_audio_signature, TapMode};
        for app in TapMode::MEETING_APPS {
            println!("{:<8} {:?}", app.label(), system_audio_signature(app));
        }
        println!(
            "system: {:?}",
            system_audio_signature(TapMode::SystemExceptSelf)
        );
        println!("mic:    {:?}", mr_audio::MicSource::default_input_name());
        return;
    }
    let seconds: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
    let mode = if args.iter().any(|a| a == "--system") {
        mr_platform::TapMode::SystemExceptSelf
    } else {
        mr_platform::TapMode::Teams
    };

    for app in mr_platform::TapMode::MEETING_APPS {
        println!(
            "{} activity: {:?}",
            app.label(),
            mr_platform::app_activity(app)
        );
    }

    let peak = Arc::new(AtomicU32::new(0));
    let peak_rt = Arc::clone(&peak);
    let tap = match mr_platform::ProcessTap::start(mode, move |samples, _channels, _host| {
        let p = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        peak_rt.fetch_max(p.to_bits(), Ordering::Relaxed); // positive floats order like their bits
    }) {
        Ok(tap) => tap,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    println!("tapping {mode:?} at {:?}", tap.format());
    for s in 0..seconds {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let p = f32::from_bits(peak.swap(0, Ordering::Relaxed));
        println!("{s}s peak {p:.3}");
    }
    drop(tap);
    println!("stopped");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("tap_probe is macOS-only for now");
}
