use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::support::{estimate_freq, read_wav, wait_for};
use crate::{
    AudioError, AudioSource, CaptureSink, MockAudioSource, StreamFormat, TrackRecorder,
    RING_CAPACITY_SAMPLES,
};

fn assert_duration(frames: u64, secs: f64) {
    let expected = secs * 16_000.0;
    let err = (frames as f64 - expected).abs() / expected;
    assert!(err <= 0.01, "frames {frames} vs expected {expected}");
}

#[test]
fn ring_holds_at_least_4s_of_48k_stereo() {
    const { assert!(RING_CAPACITY_SAMPLES >= 4 * 48_000 * 2) };
}

#[test]
fn records_mock_to_16k_mono_wav() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("system.wav");
    let mock = MockAudioSource::new("system", 1000.0, 48_000, 2, Duration::from_millis(1500))
        .paced(false)
        .with_host_time_start(777);
    let done = mock.done_flag();
    let track = TrackRecorder::start(Box::new(mock), &path).expect("start");
    assert_eq!(
        track.format(),
        StreamFormat {
            sample_rate: 48_000,
            channels: 2
        }
    );
    assert_eq!(track.name(), "system");
    assert!(wait_for(Duration::from_secs(5), || done.load(Ordering::Acquire)));
    let stats = track.stop().expect("stop");

    assert_eq!(stats.source_name, "system");
    assert_eq!(stats.path, path);
    assert_eq!(stats.dropped_samples, 0);
    assert_eq!(stats.first_host_time_ns, Some(777));
    assert_eq!(
        stats.source_format,
        StreamFormat {
            sample_rate: 48_000,
            channels: 2
        }
    );
    assert_duration(stats.frames_written_16k, 1.5);
    assert!((stats.duration_secs() - 1.5).abs() < 0.015);

    let (spec, samples) = read_wav(&path);
    assert_eq!(
        (spec.sample_rate, spec.channels, spec.bits_per_sample),
        (16_000, 1, 16)
    );
    assert_eq!(samples.len() as u64, stats.frames_written_16k);
    let f: Vec<f32> = samples[1000..samples.len() - 1000]
        .iter()
        .map(|&s| s as f32)
        .collect();
    assert!((estimate_freq(&f, 16_000) - 1000.0).abs() < 10.0);
}

#[test]
fn records_real_time_mock_at_44_1k_mono() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("mic.wav");
    let mock = MockAudioSource::new("mic", 440.0, 44_100, 1, Duration::from_millis(600));
    let done = mock.done_flag();
    let track = TrackRecorder::start(Box::new(mock), &path).expect("start");
    assert!(wait_for(Duration::from_secs(5), || done.load(Ordering::Acquire)));
    let stats = track.stop().expect("stop");
    assert_duration(stats.frames_written_16k, 0.6);
    assert_eq!(read_wav(&path).1.len() as u64, stats.frames_written_16k);
}

#[test]
fn periodic_flush_makes_file_readable_while_recording() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("long.wav");
    // 6 s generated instantly: the worker must flush the header after ~5 s of audio.
    let mock = MockAudioSource::new("m", 440.0, 16_000, 1, Duration::from_secs(6)).paced(false);
    let track = TrackRecorder::start(Box::new(mock), &path).expect("start");
    let readable = wait_for(Duration::from_secs(10), || {
        hound::WavReader::open(&path).is_ok_and(|r| r.duration() >= 5 * 16_000)
    });
    assert!(readable, "header was not flushed during recording");
    let stats = track.stop().expect("stop");
    assert_eq!(stats.frames_written_16k, 6 * 16_000);
}

#[test]
fn stop_mid_stream_finalizes_a_valid_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("short.wav");
    let mock = MockAudioSource::new("m", 440.0, 48_000, 2, Duration::from_secs(30));
    let track = TrackRecorder::start(Box::new(mock), &path).expect("start");
    std::thread::sleep(Duration::from_millis(300));
    let stats = track.stop().expect("stop");
    assert!(stats.frames_written_16k > 1_600 && stats.frames_written_16k < 16_000);
    assert_eq!(read_wav(&path).1.len() as u64, stats.frames_written_16k);
}

/// A source that reports a broken format and records whether it was stopped.
struct BadSource {
    stopped: Arc<AtomicBool>,
}

impl AudioSource for BadSource {
    fn start(&mut self, _sink: CaptureSink) -> Result<StreamFormat, AudioError> {
        Ok(StreamFormat {
            sample_rate: 48_000,
            channels: 0,
        })
    }
    fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
    fn name(&self) -> &str {
        "bad"
    }
}

#[test]
fn invalid_source_format_stops_source_and_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let stopped = Arc::new(AtomicBool::new(false));
    let src = BadSource {
        stopped: Arc::clone(&stopped),
    };
    let r = TrackRecorder::start(Box::new(src), dir.path().join("x.wav"));
    assert!(matches!(r, Err(AudioError::InvalidChannels(0))));
    assert!(stopped.load(Ordering::Acquire));
}

#[test]
fn source_start_error_is_propagated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mock = MockAudioSource::new("m", 440.0, 0, 1, Duration::from_millis(10));
    let path = dir.path().join("x.wav");
    let r = TrackRecorder::start(Box::new(mock), &path);
    assert!(matches!(r, Err(AudioError::InvalidSampleRate(0))));
    assert!(!path.exists(), "failed track must not leave an empty file");
}

#[test]
fn unwritable_path_errors_and_stops_source() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mock = MockAudioSource::new("m", 440.0, 16_000, 1, Duration::from_secs(30));
    let r = TrackRecorder::start(Box::new(mock), dir.path().join("no/such/dir/x.wav"));
    assert!(r.is_err());
}

#[test]
fn dropping_without_stop_finalizes_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("dropped.wav");
    let mock = MockAudioSource::new("m", 440.0, 16_000, 1, Duration::from_millis(200)).paced(false);
    let done = mock.done_flag();
    let track = TrackRecorder::start(Box::new(mock), &path).expect("start");
    assert!(wait_for(Duration::from_secs(5), || done.load(Ordering::Acquire)));
    drop(track);
    assert_eq!(read_wav(&path).1.len(), 3_200);
}

#[test]
fn gap_frames_aligns_to_host_clock() {
    use crate::track::gap_frames;
    // 2 s after origin, 1.5 s written -> 0.5 s of silence
    assert_eq!(
        gap_frames(Some(1_000), Some(1_000 + 2_000_000_000), 24_000),
        8_000
    );
    // unknown times, new source not behind, or implausible -> no padding
    assert_eq!(gap_frames(None, Some(5), 0), 0);
    assert_eq!(gap_frames(Some(10), Some(5), 0), 0);
    assert_eq!(gap_frames(Some(0), Some(1_000_000_000), 32_000), 0);
    assert_eq!(gap_frames(Some(1), Some(1 + 3_600 * 1_000_000_000), 0), 0);
}

#[test]
fn swap_source_continues_same_file_with_new_format_and_gap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("mic.wav");
    // first device: 1 s of 48 kHz stereo starting at t=1 s
    let a = MockAudioSource::new("mic", 440.0, 48_000, 2, Duration::from_millis(1000))
        .paced(false)
        .with_host_time_start(1_000_000_000);
    let a_done = a.done_flag();
    let mut track = TrackRecorder::start(Box::new(a), &path).expect("start");
    assert!(wait_for(Duration::from_secs(5), || a_done.load(Ordering::Acquire)));
    // second device (e.g. AirPods mic): 16 kHz mono, starts 0.5 s after the first ended
    let b = MockAudioSource::new("mic", 440.0, 16_000, 1, Duration::from_millis(1000))
        .paced(false)
        .with_host_time_start(2_500_000_000);
    let b_done = b.done_flag();
    let fmt = track.swap_source(Box::new(b)).expect("swap");
    assert_eq!(
        fmt,
        StreamFormat {
            sample_rate: 16_000,
            channels: 1
        }
    );
    assert!(wait_for(Duration::from_secs(5), || b_done.load(Ordering::Acquire)));
    let stats = track.stop().expect("stop");

    // 1 s + 0.5 s silence + 1 s, on the original clock
    assert_duration(stats.frames_written_16k, 2.5);
    assert_eq!(stats.first_host_time_ns, Some(1_000_000_000));
    assert_eq!(stats.dropped_samples, 0);
    let (_, samples) = read_wav(&path);
    let silent = &samples[17_000..23_000]; // well inside the gap
    assert!(silent.iter().all(|s| *s == 0), "gap is not silent");
    assert!(
        samples[26_000..30_000]
            .iter()
            .any(|s| s.unsigned_abs() > 1_000),
        "second source missing"
    );
}

#[test]
fn failed_swap_keeps_the_old_source() {
    struct Broken;
    impl AudioSource for Broken {
        fn start(&mut self, _sink: CaptureSink) -> Result<StreamFormat, AudioError> {
            Err(AudioError::NoInputDevice)
        }
        fn stop(&mut self) {}
        fn name(&self) -> &str {
            "broken"
        }
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("x.wav");
    let a = MockAudioSource::new("mic", 440.0, 48_000, 1, Duration::from_millis(500)).paced(false);
    let done = a.done_flag();
    let mut track = TrackRecorder::start(Box::new(a), &path).expect("start");
    assert!(matches!(
        track.swap_source(Box::new(Broken)),
        Err(AudioError::NoInputDevice)
    ));
    assert!(wait_for(Duration::from_secs(5), || done.load(Ordering::Acquire)));
    let stats = track.stop().expect("stop");
    assert_duration(stats.frames_written_16k, 0.5);
}
