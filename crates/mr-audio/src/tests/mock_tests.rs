use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::support::{estimate_freq, wait_for};
use crate::{downmix_to_mono, AudioError, AudioSource, CaptureSink, MockAudioSource, StreamFormat};

#[test]
fn generates_requested_frames_and_format() {
    let mut m =
        MockAudioSource::new("m", 1000.0, 48_000, 2, Duration::from_millis(500)).paced(false);
    assert_eq!(m.total_frames(), 24_000);
    let done = m.done_flag();
    let (sink, mut reader) = CaptureSink::new(1 << 20);
    let fmt = m.start(sink).expect("start");
    assert_eq!(
        fmt,
        StreamFormat {
            sample_rate: 48_000,
            channels: 2
        }
    );
    assert!(wait_for(Duration::from_secs(5), || done.load(Ordering::Acquire)));
    m.stop();
    let mut out = Vec::new();
    reader.pop_into(&mut out);
    assert_eq!(out.len(), 48_000);
    let mono = downmix_to_mono(&out, 2).expect("downmix");
    assert!((estimate_freq(&mono, 48_000) - 1000.0).abs() < 5.0);
    assert_eq!(reader.first_host_time_ns(), None);
}

#[test]
fn reports_host_times() {
    let mut m = MockAudioSource::new("m", 440.0, 16_000, 1, Duration::from_millis(100))
        .paced(false)
        .with_host_time_start(5_000_000);
    let done = m.done_flag();
    let (sink, reader) = CaptureSink::new(1 << 16);
    m.start(sink).expect("start");
    assert!(wait_for(Duration::from_secs(5), || done.load(Ordering::Acquire)));
    m.stop();
    assert_eq!(reader.first_host_time_ns(), Some(5_000_000));
}

#[test]
fn paced_mock_runs_in_real_time_and_stops_early() {
    let mut m = MockAudioSource::new("m", 440.0, 48_000, 1, Duration::from_secs(10));
    let (sink, mut reader) = CaptureSink::new(1 << 20);
    let t0 = Instant::now();
    m.start(sink).expect("start");
    std::thread::sleep(Duration::from_millis(200));
    m.stop();
    assert!(t0.elapsed() < Duration::from_secs(2));
    let mut out = Vec::new();
    reader.pop_into(&mut out);
    // ~200 ms of audio, generously bounded.
    assert!(out.len() > 4_800 && out.len() < 48_000, "got {}", out.len());
}

#[test]
fn start_twice_is_an_error() {
    let mut m = MockAudioSource::new("m", 440.0, 16_000, 1, Duration::from_millis(10)).paced(false);
    let (a, _ra) = CaptureSink::new(1024);
    let (b, _rb) = CaptureSink::new(1024);
    m.start(a).expect("start");
    assert!(matches!(m.start(b), Err(AudioError::AlreadyStarted)));
    m.stop();
}

#[test]
fn invalid_format_is_rejected() {
    let mut m = MockAudioSource::new("m", 440.0, 16_000, 0, Duration::from_millis(10));
    let (a, _r) = CaptureSink::new(1024);
    assert!(matches!(m.start(a), Err(AudioError::InvalidChannels(0))));
    let mut m = MockAudioSource::new("m", 440.0, 0, 1, Duration::from_millis(10));
    let (a, _r) = CaptureSink::new(1024);
    assert!(matches!(m.start(a), Err(AudioError::InvalidSampleRate(0))));
}

#[test]
fn name_is_reported() {
    let m = MockAudioSource::new("system", 440.0, 16_000, 1, Duration::from_millis(10));
    assert_eq!(m.name(), "system");
}
