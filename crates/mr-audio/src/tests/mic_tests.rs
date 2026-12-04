use std::time::Duration;

use super::support::read_wav;
use crate::{AudioError, AudioSource, CaptureSink, MicSource, TrackRecorder};

#[test]
fn mic_source_names() {
    assert_eq!(MicSource::default_device().name(), "mic");
    assert_eq!(MicSource::with_device_name("USB Mic").name(), "mic");
}

#[test]
fn unknown_device_name_is_an_error() {
    let mut m = MicSource::with_device_name("definitely-not-a-real-device-7f3a");
    let (sink, _r) = CaptureSink::new(1024);
    assert!(matches!(
        m.start(sink),
        Err(AudioError::DeviceNotFound(_) | AudioError::Device(_))
    ));
}

/// Needs a real microphone (and mic permission): `cargo test -p mr-audio -- --ignored`.
#[test]
#[ignore = "requires a real microphone"]
fn records_two_seconds_from_default_mic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("mic.wav");
    let track = TrackRecorder::start(Box::new(MicSource::default_device()), &path).expect("start");
    eprintln!("mic format: {:?}", track.format());
    std::thread::sleep(Duration::from_secs(2));
    let stats = track.stop().expect("stop");
    eprintln!("mic stats: {stats:?}");
    assert!(stats.frames_written_16k.abs_diff(32_000) < 3_200);
    assert!(stats.first_host_time_ns.is_some());
    assert_eq!(read_wav(&path).1.len() as u64, stats.frames_written_16k);
}
