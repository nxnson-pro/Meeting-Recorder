use std::cell::Cell;
use std::fs::OpenOptions;
use std::io::Write;

use super::*;
use crate::pipeline::tests::{wav, EnergyVad};
use crate::pipeline::transcribe_meeting;
use crate::SAMPLES_PER_MS;
use mr_core::transcript::RawSegment;

const MIC: &[(u32, u32)] = &[
    (1_000, 50_000),
    (60_000, 111_000),
    (120_000, 172_000),
    (180_000, 233_000),
    (240_000, 250_000),
];
const SYSTEM: &[(u32, u32)] = &[(52_000, 58_000), (130_000, 141_000)];
const TOTAL_MS: u32 = 260_000;

/// One segment per voiced run, named after its length (independent of call order, so batch
/// and live runs that interleave tracks differently produce the same text).
#[derive(Default)]
struct LenTranscriber {
    slices_ms: Vec<usize>,
    contexts: Vec<String>,
}
impl Transcriber for LenTranscriber {
    fn transcribe(&mut self, pcm: &[f32], context: &str) -> Result<Vec<RawSegment>> {
        self.slices_ms.push(pcm.len() / SAMPLES_PER_MS);
        self.contexts.push(context.to_owned());
        Ok(EnergyVad
            .voiced_regions(pcm)?
            .into_iter()
            .map(|(a, b)| RawSegment {
                start_ms: a,
                end_ms: b,
                text: phrase(b - a),
            })
            .collect())
    }
}

/// Distinct wording per region (similar texts close in time would count as echoes).
fn phrase(len_ms: Millis) -> String {
    match len_ms {
        49_000 => "mở đầu cuộc họp".into(),
        51_000 => "báo cáo tiến độ sprint".into(),
        52_000 => "thảo luận kubernetes rollout".into(),
        53_000 => "phân công công việc tuần tới".into(),
        10_000 => "vậy là xong nhé".into(),
        6_000 => "chào cả nhóm".into(),
        11_000 => "deadline là thứ sáu".into(),
        n => format!("đoạn {n}"),
    }
}

/// Appends `[from_ms, to_ms)` of the synthetic track to a WAV whose header is never
/// finalized (sizes stay 0), like a recording in progress.
fn grow(path: &Path, voiced: &[(u32, u32)], from_ms: u32, to_ms: u32) {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    if f.metadata().unwrap().len() == 0 {
        let mut h = Vec::new();
        h.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        for v in [1u16, 1] {
            h.extend_from_slice(&v.to_le_bytes());
        }
        h.extend_from_slice(&16_000u32.to_le_bytes());
        h.extend_from_slice(&32_000u32.to_le_bytes());
        h.extend_from_slice(&2u16.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data\0\0\0\0");
        f.write_all(&h).unwrap();
    }
    let mut b = Vec::new();
    for i in from_ms * 16..to_ms * 16 {
        let ms = i / 16;
        let on = voiced.iter().any(|&(a, e)| ms >= a && ms < e);
        b.extend_from_slice(&(if on { 16_384i16 } else { 0 }).to_le_bytes());
    }
    f.write_all(&b).unwrap();
}

fn info() -> LiveInfo {
    LiveInfo::new("ggml-large-v3-turbo-q5_0", 5, Some("vi"), "Kubernetes")
}

fn never() -> bool {
    false
}

fn step(live: &LiveDir, speaker: Speaker, t: &mut dyn Transcriber) -> StepReport {
    step_track(
        live,
        speaker,
        CloseMode::OPEN,
        t,
        &mut EnergyVad,
        &never,
        &mut |_, _| {},
    )
    .unwrap()
}

/// Grows both tracks to `at` ms and runs an Open step on each.
fn record_until(
    live: &LiveDir,
    from: u32,
    at: u32,
    system: bool,
    t: &mut dyn Transcriber,
) -> (StepReport, Option<StepReport>) {
    let dir = live.meeting_dir();
    grow(&dir.join("mic.wav"), MIC, from, at);
    let mic = step(live, Speaker::Me, t);
    let sys = system.then(|| {
        grow(&dir.join("system.wav"), SYSTEM, from, at);
        step(live, Speaker::Others, t)
    });
    (mic, sys)
}

fn batch(system: bool, offset: i64) -> (TranscriptOutput, LenTranscriber) {
    let dir = tempfile::tempdir().unwrap();
    wav(dir.path(), "mic.wav", TOTAL_MS / 1_000, MIC);
    if system {
        wav(dir.path(), "system.wav", TOTAL_MS / 1_000, SYSTEM);
    }
    let mut t = LenTranscriber::default();
    let out =
        transcribe_meeting(dir.path(), offset, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    (out, t)
}

#[test]
fn live_steps_then_finalize_match_batch() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let mut t = LenTranscriber::default();
    // steps land while someone is speaking, so commits fall on batch boundaries
    let (mic, sys) = record_until(&live, 0, 100_000, true, &mut t);
    assert_eq!((mic.committed, sys.unwrap().committed), (1, 0));
    // 120–172 s still fits one 90 s chunk with the 180 s region so far: not closed yet
    let (mic, sys) = record_until(&live, 100_000, 200_000, true, &mut t);
    assert_eq!((mic.committed, sys.unwrap().committed), (1, 1));
    let (mic, _) = record_until(&live, 200_000, 245_000, true, &mut t);
    assert_eq!(mic.committed, 1);
    // stop right after the last words
    grow(&dir.path().join("mic.wav"), MIC, 245_000, TOTAL_MS);
    grow(&dir.path().join("system.wav"), SYSTEM, 245_000, TOTAL_MS);

    let mut seen = Vec::new();
    let out = transcribe_meeting_incremental(&live, 700, &mut t, &mut EnergyVad, &mut |d, n| {
        seen.push((d, n))
    })
    .unwrap();
    let (expected, bt) = batch(true, 700);
    assert_eq!(out.segments, expected.segments);
    assert_eq!(out.duration_ms, expected.duration_ms);
    assert_eq!(t.slices_ms.len(), bt.slices_ms.len(), "each chunk once");
    assert_eq!(out.chunks_total, 1, "only the tail is left at stop");
    assert_eq!(seen.first(), Some(&(0, 1)));
    assert_eq!(seen.last(), Some(&(1, 1)));
    let json: Vec<Segment> =
        serde_json::from_str(&fs::read_to_string(dir.path().join("transcript.json")).unwrap())
            .unwrap();
    assert_eq!(json, expected.segments);
    assert!(dir.path().join("transcript.srt").exists());
}

#[test]
fn resume_from_disk_transcribes_no_chunk_twice_and_keeps_context() {
    let dir = tempfile::tempdir().unwrap();
    let mut calls = 0;
    let mut contexts = Vec::new();
    for (from, at) in [(0, 100_000), (100_000, 200_000), (200_000, TOTAL_MS)] {
        // a fresh app session each time: state comes only from disk
        let live = LiveDir::open(dir.path(), &info()).unwrap();
        let mut t = LenTranscriber::default();
        record_until(&live, from, at, false, &mut t);
        calls += t.slices_ms.len();
        contexts.extend(t.contexts);
    }
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let mut t = LenTranscriber::default();
    let out =
        transcribe_meeting_incremental(&live, 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    calls += t.slices_ms.len();
    contexts.extend(t.contexts);

    let (expected, bt) = batch(false, 0);
    assert_eq!(out.segments, expected.segments);
    assert_eq!(calls, bt.slices_ms.len());
    assert_eq!(contexts, bt.contexts);
    assert_eq!(contexts[1], "mở đầu cuộc họp");
}

#[test]
fn stop_mid_step_leaves_the_chunk_uncommitted() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    grow(&dir.path().join("mic.wav"), MIC, 0, 200_000);
    let checks = Cell::new(0);
    let stop_second = || {
        checks.set(checks.get() + 1);
        checks.get() >= 2
    };
    let mut t = LenTranscriber::default();
    let r = step_track(
        &live,
        Speaker::Me,
        CloseMode::OPEN,
        &mut t,
        &mut EnergyVad,
        &stop_second,
        &mut |_, _| {},
    );
    assert!(matches!(r, Err(AiError::Cancelled)), "{r:?}");
    assert_eq!(t.slices_ms.len(), 1);
    assert_eq!(live.lines(Speaker::Me).unwrap().len(), 1);

    // the next step picks up exactly where it stopped
    let r = step(&live, Speaker::Me, &mut t);
    assert_eq!(r.committed, 1);
    assert_eq!(t.slices_ms.len(), 2);
    assert_eq!(t.contexts[1], "mở đầu cuộc họp");
}

#[test]
fn silence_only_moves_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    grow(&dir.path().join("mic.wav"), &[], 0, 30_000);
    let mut t = LenTranscriber::default();
    let r = step(&live, Speaker::Me, &mut t);
    assert_eq!(
        (r.committed, r.cursor_ms, r.available_ms),
        (0, 27_000, 30_000)
    );
    assert!(t.slices_ms.is_empty());
    let lines = live.lines(Speaker::Me).unwrap();
    assert_eq!(TrackProgress::from_lines(&lines).cursor_ms, 27_000);
    // nothing new on disk: no extra line
    step(&live, Speaker::Me, &mut t);
    assert_eq!(live.lines(Speaker::Me).unwrap().len(), 1);
}

#[test]
fn missing_track_file_is_a_no_op_step() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let mut t = LenTranscriber::default();
    let r = step(&live, Speaker::Others, &mut t);
    assert_eq!((r.committed, r.cursor_ms, r.available_ms), (0, 0, 0));
    assert!(!live.root().join("system.jsonl").exists());
}

#[test]
fn fingerprint_change_wipes_live_dir() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    live.append(Speaker::Me, &CommittedChunk::cursor_only(0, 5_000, ""))
        .unwrap();
    fs::create_dir_all(live.map_dir()).unwrap();
    fs::write(live.map_dir().join("x.json"), "{}").unwrap();

    // same fingerprint: kept
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    assert_eq!(live.lines(Speaker::Me).unwrap().len(), 1);

    // another glossary changes whisper's output: start over
    let other = LiveInfo::new("ggml-large-v3-turbo-q5_0", 5, Some("vi"), "Kafka");
    assert_ne!(other, info());
    let live = LiveDir::open(dir.path(), &other).unwrap();
    assert!(live.lines(Speaker::Me).unwrap().is_empty());
    assert!(!live.map_dir().join("x.json").exists());
    let saved: LiveInfo =
        serde_json::from_str(&fs::read_to_string(live.root().join("info.json")).unwrap()).unwrap();
    assert_eq!(saved, other);

    // unreadable info.json: start over too
    live.append(Speaker::Me, &CommittedChunk::cursor_only(0, 5_000, ""))
        .unwrap();
    fs::write(live.root().join("info.json"), "{").unwrap();
    let live = LiveDir::open(dir.path(), &other).unwrap();
    assert!(live.lines(Speaker::Me).unwrap().is_empty());
}

#[test]
fn append_after_a_torn_write_keeps_later_lines() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let a = CommittedChunk::cursor_only(0, 1_000, "a");
    live.append(Speaker::Me, &a).unwrap();
    // crash in the middle of the next line
    let path = live.root().join("mic.jsonl");
    let mut f = OpenOptions::new().append(true).open(&path).unwrap();
    f.write_all(b"{\"start_ms\":1000,\"end").unwrap();
    let b = CommittedChunk::cursor_only(1_000, 2_000, "b");
    live.append(Speaker::Me, &b).unwrap();
    assert_eq!(live.lines(Speaker::Me).unwrap(), [a, b]);
}

#[test]
fn provisional_segments_cover_committed_audio_only() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let mut t = LenTranscriber::default();
    record_until(&live, 0, 200_000, true, &mut t);
    let p = provisional_segments(&live, 700).unwrap();
    // mic is done up to 119.8 s, system up to 197 s (+0.7 s)
    assert_eq!(p.horizon_ms, 119_800);
    let texts: Vec<&str> = p.segments.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "mở đầu cuộc họp",
            "chào cả nhóm",
            "báo cáo tiến độ sprint",
            "deadline là thứ sáu",
        ]
    );
    // without a system track the mic alone sets the horizon
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    record_until(&live, 0, 100_000, false, &mut t);
    assert_eq!(provisional_segments(&live, 0).unwrap().horizon_ms, 59_800);
}

#[test]
fn finalize_without_audio_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let mut t = LenTranscriber::default();
    let r = transcribe_meeting_incremental(&live, 0, &mut t, &mut EnergyVad, &mut |_, _| {});
    assert!(matches!(r, Err(AiError::Audio { .. })));
    assert!(!dir.path().join("transcript.txt").exists());
}

#[test]
fn long_monologue_is_forced_and_fully_transcribed() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let speech = &[(0, 330_000)];
    grow(&dir.path().join("mic.wav"), speech, 0, 310_000);
    let mut t = LenTranscriber::default();
    assert_eq!(step(&live, Speaker::Me, &mut t).committed, 3);
    grow(&dir.path().join("mic.wav"), speech, 310_000, 335_000);
    let out =
        transcribe_meeting_incremental(&live, 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    assert!(t.slices_ms.iter().all(|&ms| ms <= 90_000));
    // 3 forced pieces, then the 98 s rest is split in two at stop
    let spans: Vec<(Millis, Millis)> = out
        .segments
        .iter()
        .map(|s| (s.start_ms, s.end_ms))
        .collect();
    assert_eq!(spans.first().map(|s| s.0), Some(0));
    assert_eq!(spans.last().map(|s| s.1), Some(330_000));
    assert_eq!(t.slices_ms.len(), 5);
    assert_eq!(out.segments.len(), 5, "each piece keeps only its own words");
    assert!(
        spans.windows(2).all(|w| w[0].1 <= w[1].0 + 1_000),
        "{spans:?}"
    );
}

// --- forced / interrupted hard splits: each word exactly once, as in batch ---

/// Sample value of speech second `k` (so a transcriber can tell which second it hears).
fn word_level(ms: u32) -> i16 {
    4_000 + (ms / 1_000) as i16 * 10
}

/// Like [`grow`], but speech second `k` has its own level ([`word_level`]).
fn grow_words(path: &Path, voiced: &[(u32, u32)], from_ms: u32, to_ms: u32) {
    grow(path, &[], 0, 0);
    let mut f = OpenOptions::new().append(true).open(path).unwrap();
    let mut b = Vec::new();
    for i in from_ms * 16..to_ms * 16 {
        let ms = i / 16;
        let on = voiced.iter().any(|&(a, e)| ms >= a && ms < e);
        b.extend_from_slice(&(if on { word_level(ms) } else { 0 }).to_le_bytes());
    }
    f.write_all(&b).unwrap();
}

/// Finalized WAV of the same signal, for the batch path.
fn words_wav(dir: &Path, voiced: &[(u32, u32)], total_ms: u32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(dir.join("mic.wav"), spec).unwrap();
    for i in 0..total_ms * 16 {
        let ms = i / 16;
        let on = voiced.iter().any(|&(a, e)| ms >= a && ms < e);
        w.write_sample(if on { word_level(ms) } else { 0 }).unwrap();
    }
    w.finalize().unwrap();
}

/// One segment "w<k>" per speech second heard in full; a second cut by the slice edge is
/// not recognised (as whisper mangles half a word).
#[derive(Default)]
struct WordTranscriber {
    calls: usize,
}
impl Transcriber for WordTranscriber {
    fn transcribe(&mut self, pcm: &[f32], _context: &str) -> Result<Vec<RawSegment>> {
        self.calls += 1;
        let level = |ms: usize| (pcm[ms * SAMPLES_PER_MS] * 32_768.0).round() as i32;
        let total = pcm.len() / SAMPLES_PER_MS;
        let mut out = Vec::new();
        let mut start = 0;
        for ms in 1..=total {
            if ms < total && level(ms) == level(start) {
                continue;
            }
            if level(start) != 0 && ms - start == 1_000 {
                out.push(RawSegment {
                    start_ms: start as Millis,
                    end_ms: ms as Millis,
                    text: format!("w{}", (level(start) - 4_000) / 10),
                });
            }
            start = ms;
        }
        Ok(out)
    }
}

fn words(segments: &[Segment]) -> Vec<String> {
    segments
        .iter()
        .flat_map(|s| s.text.split_whitespace().map(str::to_owned))
        .collect()
}

const MONOLOGUE: &[(u32, u32)] = &[(0, 400_000)];
const MONOLOGUE_END: u32 = 420_000;

fn expected_words() -> Vec<String> {
    (0..400).map(|k| format!("w{k}")).collect()
}

fn batch_words() -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    words_wav(dir.path(), MONOLOGUE, MONOLOGUE_END);
    let mut t = WordTranscriber::default();
    let out = transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    words(&out.segments)
}

fn finish_monologue(live: &LiveDir, from: u32) -> Vec<String> {
    grow_words(
        &live.meeting_dir().join("mic.wav"),
        MONOLOGUE,
        from,
        MONOLOGUE_END,
    );
    let mut t = WordTranscriber::default();
    let out =
        transcribe_meeting_incremental(live, 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    words(&out.segments)
}

#[test]
fn batch_hears_every_word_of_the_monologue_once() {
    assert_eq!(batch_words(), expected_words());
}

#[test]
fn forced_cut_keeps_every_word_exactly_once_like_batch() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    grow_words(&dir.path().join("mic.wav"), MONOLOGUE, 0, 310_000);
    let mut t = WordTranscriber::default();
    assert_eq!(step(&live, Speaker::Me, &mut t).committed, 3, "forced");
    assert_eq!(finish_monologue(&live, 310_000), batch_words());
}

#[test]
fn cut_left_by_a_stop_mid_run_keeps_every_word_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    // pieces of 78.75 s: the cut (78.25 s) falls inside the word at 78 s
    grow_words(&dir.path().join("mic.wav"), MONOLOGUE, 0, 312_000);
    let checks = Cell::new(0);
    let stop_second = || {
        checks.set(checks.get() + 1);
        checks.get() >= 2
    };
    let mut t = WordTranscriber::default();
    let r = step_track(
        &live,
        Speaker::Me,
        CloseMode::OPEN,
        &mut t,
        &mut EnergyVad,
        &stop_second,
        &mut |_, _| {},
    );
    assert!(matches!(r, Err(AiError::Cancelled)), "{r:?}");
    assert_eq!(live.lines(Speaker::Me).unwrap().len(), 1);
    // a fresh session resumes from disk, steps once more, then stops
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    grow_words(&dir.path().join("mic.wav"), MONOLOGUE, 312_000, 330_000);
    step(&live, Speaker::Me, &mut t);
    assert_eq!(finish_monologue(&live, 330_000), expected_words());
}

// --- per-step window cap ---

/// 25 min of talk with one turn across the 10 min mark (575–625 s).
fn long_meeting() -> Vec<(u32, u32)> {
    (0..25u32)
        .filter(|&k| k != 10)
        .map(|k| match k {
            9 => (575_000, 625_000),
            _ => (k * 60_000 + 1_000, k * 60_000 + 41_000 + k * 500),
        })
        .collect()
}

#[test]
fn open_step_reads_at_most_ten_minutes_and_never_cuts_at_the_window_end() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let voiced = long_meeting();
    let total = 1_500_000;
    grow(&dir.path().join("mic.wav"), &voiced, 0, total);
    let mut t = LenTranscriber::default();
    let r = step(&live, Speaker::Me, &mut t);
    assert_eq!(r.available_ms, total as Millis);
    // the turn crossing 600 s waits for the next window
    assert_eq!(r.cursor_ms, 574_800);
    assert!(t.slices_ms.iter().sum::<usize>() <= 600_000);
    let mut steps = 1;
    while step(&live, Speaker::Me, &mut t).committed > 0 {
        steps += 1;
    }
    assert!(steps >= 3, "{steps}");
    let out =
        transcribe_meeting_incremental(&live, 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();

    let batch_dir = tempfile::tempdir().unwrap();
    wav(batch_dir.path(), "mic.wav", total / 1_000, &voiced);
    let mut bt = LenTranscriber::default();
    let expected =
        transcribe_meeting(batch_dir.path(), 0, &mut bt, &mut EnergyVad, &mut |_, _| {}).unwrap();
    assert_eq!(out.segments, expected.segments);
    assert_eq!(t.slices_ms, bt.slices_ms, "same chunks as batch");
}

// --- formats the live reader does not handle ---

#[test]
fn float_wav_falls_back_to_the_batch_pass() {
    let dir = tempfile::tempdir().unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(dir.path().join("mic.wav"), spec).unwrap();
    for i in 0..TOTAL_MS * 16 {
        let ms = i / 16;
        let on = MIC.iter().any(|&(a, e)| ms >= a && ms < e);
        w.write_sample(if on { 0.5f32 } else { 0.0 }).unwrap();
    }
    w.finalize().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let mut t = LenTranscriber::default();
    let out =
        transcribe_meeting_incremental(&live, 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    let (expected, _) = batch(false, 0);
    assert_eq!(out.segments, expected.segments);
}

// --- fingerprint and file safety ---

#[test]
fn pipeline_revision_is_part_of_the_fingerprint() {
    assert_eq!(info().pipeline_rev, crate::PIPELINE_REV);
    assert_eq!(info().version, LIVE_VERSION);
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    live.append(Speaker::Me, &CommittedChunk::cursor_only(0, 5_000, ""))
        .unwrap();
    let older = LiveInfo {
        pipeline_rev: crate::PIPELINE_REV + 1,
        ..info()
    };
    let live = LiveDir::open(dir.path(), &older).unwrap();
    assert!(live.lines(Speaker::Me).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn symlinked_live_folder_is_replaced_and_its_target_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("keep.txt"), "x").unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), dir.path().join(LIVE_DIR)).unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    live.append(Speaker::Me, &CommittedChunk::cursor_only(0, 5_000, ""))
        .unwrap();
    assert!(!fs::symlink_metadata(live.root()).unwrap().is_symlink());
    assert!(elsewhere.path().join("keep.txt").exists());
    assert!(!elsewhere.path().join("mic.jsonl").exists());
    assert!(!elsewhere.path().join("info.json").exists());
}

#[cfg(unix)]
#[test]
fn appends_never_follow_a_symlinked_track_file() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    let target = dir.path().join("victim.txt");
    fs::write(&target, "keep").unwrap();
    std::os::unix::fs::symlink(&target, live.root().join("mic.jsonl")).unwrap();
    let r = live.append(Speaker::Me, &CommittedChunk::cursor_only(0, 5_000, ""));
    assert!(r.is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
}

#[test]
fn nul_in_saved_context_reaches_the_transcriber_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let live = LiveDir::open(dir.path(), &info()).unwrap();
    live.append(Speaker::Me, &CommittedChunk::cursor_only(0, 1_000, "a\0b"))
        .unwrap();
    grow(&dir.path().join("mic.wav"), MIC, 0, 100_000);
    let mut t = LenTranscriber::default();
    step(&live, Speaker::Me, &mut t);
    assert_eq!(t.contexts.first().map(String::as_str), Some("a b"));
}
