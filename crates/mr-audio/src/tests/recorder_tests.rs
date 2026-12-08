use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::support::{read_wav, wait_for};
use crate::{
    host_time_offset_ms, AudioError, AudioSource, MockAudioSource, Recorder, StreamFormat,
};

#[test]
fn offset_math() {
    assert_eq!(
        host_time_offset_ms(Some(1_000_000_000), Some(1_250_000_000)),
        250
    );
    assert_eq!(
        host_time_offset_ms(Some(1_250_000_000), Some(1_000_000_000)),
        -250
    );
    assert_eq!(host_time_offset_ms(Some(400_000), Some(1_000_000)), 1); // 0.6 ms rounds to 1
    assert_eq!(host_time_offset_ms(None, Some(5)), 0);
    assert_eq!(host_time_offset_ms(Some(5), None), 0);
    assert_eq!(
        host_time_offset_ms(Some(u64::MAX), Some(1)),
        -18_446_744_073_710
    );
}

#[test]
fn records_two_tracks_with_offset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mic_path = dir.path().join("mic.wav");
    let sys_path = dir.path().join("system.wav");
    let mic = MockAudioSource::new("mic", 440.0, 44_100, 1, Duration::from_secs(1))
        .paced(false)
        .with_host_time_start(1_250_000_000);
    let sys = MockAudioSource::new("system", 1000.0, 48_000, 2, Duration::from_secs(2))
        .paced(false)
        .with_host_time_start(1_000_000_000);
    let flags = [mic.done_flag(), sys.done_flag()];
    let tracks: Vec<(Box<dyn AudioSource>, PathBuf)> = vec![
        (Box::new(mic), mic_path.clone()),
        (Box::new(sys), sys_path.clone()),
    ];
    let rec = Recorder::start(tracks).expect("start");
    assert_eq!(
        rec.formats(),
        vec![
            StreamFormat {
                sample_rate: 44_100,
                channels: 1
            },
            StreamFormat {
                sample_rate: 48_000,
                channels: 2
            }
        ]
    );
    assert!(wait_for(Duration::from_secs(5), || flags
        .iter()
        .all(|f| f.load(Ordering::Acquire))));
    let stats = rec.stop().expect("stop");

    assert_eq!(stats.tracks.len(), 2);
    assert_eq!(stats.tracks[0].source_name, "mic");
    assert!(stats.tracks[0].frames_written_16k.abs_diff(16_000) <= 160);
    assert!(stats.tracks[1].frames_written_16k.abs_diff(32_000) <= 320);
    assert_eq!(
        read_wav(&mic_path).1.len() as u64,
        stats.tracks[0].frames_written_16k
    );
    assert_eq!(
        read_wav(&sys_path).1.len() as u64,
        stats.tracks[1].frames_written_16k
    );
    // system (track 1) started 250 ms before mic (track 0).
    assert_eq!(stats.offsets_ms, vec![0, -250]);
    assert_eq!(stats.sync_offset_ms, -250);
}

#[test]
fn unknown_host_times_give_zero_offset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = MockAudioSource::new("a", 440.0, 16_000, 1, Duration::from_millis(50)).paced(false);
    let b = MockAudioSource::new("b", 440.0, 16_000, 1, Duration::from_millis(50)).paced(false);
    let flags = [a.done_flag(), b.done_flag()];
    let rec = Recorder::start(vec![
        (
            Box::new(a) as Box<dyn AudioSource>,
            dir.path().join("a.wav"),
        ),
        (
            Box::new(b) as Box<dyn AudioSource>,
            dir.path().join("b.wav"),
        ),
    ])
    .expect("start");
    assert!(wait_for(Duration::from_secs(5), || flags
        .iter()
        .all(|f| f.load(Ordering::Acquire))));
    let stats = rec.stop().expect("stop");
    assert_eq!(stats.sync_offset_ms, 0);
    assert_eq!(stats.offsets_ms, vec![0, 0]);
}

#[test]
fn single_track_has_zero_sync_offset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = MockAudioSource::new("a", 440.0, 16_000, 1, Duration::from_millis(50))
        .paced(false)
        .with_host_time_start(9);
    let rec = Recorder::start(vec![(
        Box::new(a) as Box<dyn AudioSource>,
        dir.path().join("a.wav"),
    )])
    .expect("start");
    let stats = rec.stop().expect("stop");
    assert_eq!(stats.sync_offset_ms, 0);
    assert_eq!(stats.offsets_ms, vec![0]);
}

#[test]
fn empty_track_list_is_an_error() {
    assert!(matches!(
        Recorder::start(Vec::new()),
        Err(AudioError::NoTracks)
    ));
}

#[test]
fn failing_second_track_stops_first_and_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a_path = dir.path().join("a.wav");
    let a = MockAudioSource::new("a", 440.0, 16_000, 1, Duration::from_secs(30));
    let b = MockAudioSource::new("b", 440.0, 16_000, 0, Duration::from_secs(1));
    let r = Recorder::start(vec![
        (Box::new(a) as Box<dyn AudioSource>, a_path.clone()),
        (
            Box::new(b) as Box<dyn AudioSource>,
            dir.path().join("b.wav"),
        ),
    ]);
    assert!(matches!(r, Err(AudioError::InvalidChannels(0))));
    // First track was stopped and finalized, so its file is a valid WAV.
    assert!(hound::WavReader::open(&a_path).is_ok());
}

#[test]
fn live_sync_offset_is_known_once_both_tracks_started() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mic = MockAudioSource::new("mic", 440.0, 16_000, 1, Duration::from_millis(200))
        .paced(false)
        .with_host_time_start(1_250_000_000);
    let sys = MockAudioSource::new("system", 440.0, 48_000, 2, Duration::from_millis(200))
        .paced(false)
        .with_host_time_start(1_000_000_000);
    let flags = [mic.done_flag(), sys.done_flag()];
    let rec = Recorder::start(vec![
        (
            Box::new(mic) as Box<dyn AudioSource>,
            dir.path().join("mic.wav"),
        ),
        (
            Box::new(sys) as Box<dyn AudioSource>,
            dir.path().join("system.wav"),
        ),
    ])
    .expect("start");
    let probe = rec.sync_probe();
    assert!(wait_for(Duration::from_secs(5), || flags
        .iter()
        .all(|f| f.load(Ordering::Acquire))));
    assert!(wait_for(Duration::from_secs(5), || rec
        .live_sync_offset_ms()
        .is_some()));
    assert_eq!(rec.live_sync_offset_ms(), Some(-250));
    let stats = rec.stop().expect("stop");
    // same value as at stop, and the probe outlives the recorder
    assert_eq!(probe.live_sync_offset_ms(), Some(stats.sync_offset_ms));
}

#[test]
fn live_sync_offset_waits_for_a_track_without_frames() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = MockAudioSource::new("a", 440.0, 16_000, 1, Duration::from_millis(50))
        .paced(false)
        .with_host_time_start(7_000_000);
    // no host time reported: the track never counts as started
    let b = MockAudioSource::new("b", 440.0, 16_000, 1, Duration::from_millis(50)).paced(false);
    let flags = [a.done_flag(), b.done_flag()];
    let rec = Recorder::start(vec![
        (
            Box::new(a) as Box<dyn AudioSource>,
            dir.path().join("a.wav"),
        ),
        (
            Box::new(b) as Box<dyn AudioSource>,
            dir.path().join("b.wav"),
        ),
    ])
    .expect("start");
    assert!(wait_for(Duration::from_secs(5), || flags
        .iter()
        .all(|f| f.load(Ordering::Acquire))));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(rec.live_sync_offset_ms(), None);
    rec.stop().expect("stop");
}

#[test]
fn single_track_live_offset_is_zero_once_started() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = MockAudioSource::new("a", 440.0, 16_000, 1, Duration::from_millis(50))
        .paced(false)
        .with_host_time_start(9);
    let flag = a.done_flag();
    let rec = Recorder::start(vec![(
        Box::new(a) as Box<dyn AudioSource>,
        dir.path().join("a.wav"),
    )])
    .expect("start");
    assert!(wait_for(Duration::from_secs(5), || flag.load(Ordering::Acquire)));
    assert!(wait_for(Duration::from_secs(5), || rec
        .live_sync_offset_ms()
        .is_some()));
    assert_eq!(rec.live_sync_offset_ms(), Some(0));
    rec.stop().expect("stop");
}
