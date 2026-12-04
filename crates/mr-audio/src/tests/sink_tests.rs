use std::time::{Duration, Instant};

use crate::CaptureSink;

#[test]
fn samples_round_trip_through_ring() {
    let (mut sink, mut reader) = CaptureSink::new(16);
    sink.push_interleaved(&[0.1, 0.2, 0.3, 0.4], 0);
    let mut out = Vec::new();
    assert_eq!(reader.pop_into(&mut out), 4);
    assert_eq!(out, vec![0.1, 0.2, 0.3, 0.4]);
    assert_eq!(reader.dropped_samples(), 0);
}

#[test]
fn overflow_counts_dropped_samples_and_never_blocks() {
    let (mut sink, mut reader) = CaptureSink::new(8);
    let block = [0.5f32; 4];
    let start = Instant::now();
    for _ in 0..10 {
        sink.push_interleaved(&block, 0);
    }
    assert!(start.elapsed() < Duration::from_millis(100));
    // Ring holds 8 samples = 2 whole blocks; the other 8 blocks are dropped.
    assert_eq!(sink.dropped_samples(), 32);
    assert_eq!(reader.dropped_samples(), 32);
    let mut out = Vec::new();
    assert_eq!(reader.pop_into(&mut out), 8);
}

#[test]
fn overflow_keeps_frame_alignment() {
    // 6 slots, stereo blocks of 4 samples: the second block does not fit and is
    // dropped as a whole so the reader never sees a split frame.
    let (mut sink, mut reader) = CaptureSink::new(6);
    sink.push_interleaved(&[1.0, -1.0, 1.0, -1.0], 0);
    sink.push_interleaved(&[2.0, -2.0, 2.0, -2.0], 0);
    let mut out = Vec::new();
    reader.pop_into(&mut out);
    assert_eq!(out, vec![1.0, -1.0, 1.0, -1.0]);
    assert_eq!(reader.dropped_samples(), 4);
}

#[test]
fn first_host_time_is_recorded_once() {
    let (mut sink, reader) = CaptureSink::new(64);
    assert_eq!(reader.first_host_time_ns(), None);
    sink.push_interleaved(&[0.0; 2], 0); // unknown time is ignored
    assert_eq!(reader.first_host_time_ns(), None);
    sink.push_interleaved(&[0.0; 2], 1_000);
    sink.push_interleaved(&[0.0; 2], 2_000);
    assert_eq!(reader.first_host_time_ns(), Some(1_000));
}

#[test]
fn first_host_time_is_recorded_even_when_dropping() {
    let (mut sink, reader) = CaptureSink::new(2);
    sink.push_interleaved(&[0.0; 4], 42);
    assert_eq!(reader.first_host_time_ns(), Some(42));
}

#[test]
fn sink_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<CaptureSink>();
    assert_send::<crate::CaptureReader>();
}

#[test]
fn reader_sees_abandoned_sink() {
    let (sink, reader) = CaptureSink::new(4);
    assert!(!reader.is_abandoned());
    drop(sink);
    assert!(reader.is_abandoned());
}
