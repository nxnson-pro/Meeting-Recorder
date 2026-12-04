use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};

use super::support::read_wav;
use crate::{repair_wav_header, AudioError, WavSink};

fn tmp() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

#[test]
fn writes_16k_mono_pcm16_and_reads_back() {
    let dir = tmp();
    let path = dir.path().join("a.wav");
    let mut w = WavSink::create(&path).expect("create");
    w.write_samples(&[0.0, 0.5, -0.5, 1.0, -1.0])
        .expect("write");
    assert_eq!(w.frames_written(), 5);
    assert_eq!(w.finalize().expect("finalize"), 5);

    let (spec, s) = read_wav(&path);
    assert_eq!(spec.sample_rate, 16_000);
    assert_eq!(spec.channels, 1);
    assert_eq!(spec.bits_per_sample, 16);
    assert_eq!(spec.sample_format, hound::SampleFormat::Int);
    assert_eq!(s, vec![0, 16_384, -16_384, 32_767, -32_767]);
}

#[test]
fn clamps_out_of_range_and_nan() {
    let dir = tmp();
    let path = dir.path().join("c.wav");
    let mut w = WavSink::create(&path).expect("create");
    w.write_samples(&[1.5, -3.0, f32::NAN, f32::INFINITY])
        .expect("write");
    w.finalize().expect("finalize");
    let (_, s) = read_wav(&path);
    assert_eq!(s, vec![32_767, -32_767, 0, 32_767]);
}

#[test]
fn flush_leaves_a_readable_file_before_finalize() {
    let dir = tmp();
    let path = dir.path().join("f.wav");
    let mut w = WavSink::create(&path).expect("create");
    w.write_samples(&[0.25; 1600]).expect("write");
    w.flush().expect("flush");
    let (_, s) = read_wav(&path);
    assert_eq!(s.len(), 1600);
    std::mem::forget(w); // simulate a crash: never finalized
}

/// Write a valid file of `n` samples and return its path.
fn valid_file(dir: &tempfile::TempDir, name: &str, n: usize) -> std::path::PathBuf {
    let path = dir.path().join(name);
    let mut w = WavSink::create(&path).expect("create");
    w.write_samples(&vec![0.1; n]).expect("write");
    w.finalize().expect("finalize");
    path
}

#[test]
fn repair_is_noop_on_valid_file() {
    let dir = tmp();
    let path = valid_file(&dir, "v.wav", 100);
    let before = std::fs::read(&path).expect("read");
    let report = repair_wav_header(&path).expect("repair");
    assert!(!report.repaired);
    assert_eq!(report.new_data_size, 200);
    assert_eq!(std::fs::read(&path).expect("read"), before);
}

#[test]
fn repair_fixes_zeroed_sizes() {
    let dir = tmp();
    let path = valid_file(&dir, "z.wav", 1000);
    let len = std::fs::metadata(&path).expect("meta").len();
    {
        let mut f = OpenOptions::new().write(true).open(&path).expect("open");
        f.seek(SeekFrom::Start(4)).expect("seek");
        f.write_all(&0u32.to_le_bytes()).expect("riff");
        f.seek(SeekFrom::Start(len - 2000 - 4)).expect("seek");
        f.write_all(&0u32.to_le_bytes()).expect("data");
    }
    let report = repair_wav_header(&path).expect("repair");
    assert!(report.repaired);
    assert_eq!(report.old_data_size, 0);
    assert_eq!(report.new_data_size, 2000);
    assert_eq!(report.new_riff_size as u64, len - 8);
    let (_, s) = read_wav(&path);
    assert_eq!(s.len(), 1000);
}

#[test]
fn repair_recovers_samples_appended_after_last_flush() {
    let dir = tmp();
    let path = dir.path().join("t.wav");
    let mut w = WavSink::create(&path).expect("create");
    w.write_samples(&[0.2; 500]).expect("write");
    w.flush().expect("flush");
    std::mem::forget(w);
    {
        // Raw samples written after the flush plus a torn half sample.
        let mut f = OpenOptions::new().append(true).open(&path).expect("open");
        for _ in 0..300 {
            f.write_all(&1000i16.to_le_bytes()).expect("append");
        }
        f.write_all(&[0x7f]).expect("torn byte");
    }
    let report = repair_wav_header(&path).expect("repair");
    assert!(report.repaired);
    assert_eq!(report.new_data_size, 1600);
    assert_eq!(report.truncated_bytes, 1);
    let (_, s) = read_wav(&path);
    assert_eq!(s.len(), 800);
    assert_eq!(s[799], 1000);
}

#[test]
fn repair_rejects_garbage() {
    let dir = tmp();
    let path = dir.path().join("g.wav");
    std::fs::write(&path, b"this is definitely not a wav file at all......").expect("write");
    assert!(matches!(
        repair_wav_header(&path),
        Err(AudioError::NotWav(_))
    ));
    std::fs::write(&path, b"RI").expect("write");
    assert!(matches!(
        repair_wav_header(&path),
        Err(AudioError::NotWav(_))
    ));
}

#[test]
fn repair_missing_file_is_io_error() {
    let dir = tmp();
    let r = repair_wav_header(dir.path().join("missing.wav"));
    assert!(matches!(r, Err(AudioError::Io(_))));
}

#[test]
fn repair_is_noop_on_valid_empty_file() {
    let dir = tmp();
    let path = valid_file(&dir, "e.wav", 0);
    let report = repair_wav_header(&path).expect("repair");
    assert!(!report.repaired);
    assert_eq!(report.new_data_size, 0);
}
