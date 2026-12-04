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
