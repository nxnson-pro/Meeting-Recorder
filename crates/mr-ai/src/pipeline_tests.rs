use super::*;
use crate::AiError;
use mr_core::transcript::RawSegment;
use std::path::PathBuf;

/// Writes `secs` of 16 kHz mono audio: loud (0.5) inside `voiced` ms ranges, silent elsewhere.
pub(crate) fn wav(dir: &Path, name: &str, secs: u32, voiced: &[(u32, u32)]) -> PathBuf {
    let path = dir.join(name);
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..secs * 16_000 {
        let ms = i / 16;
        let on = voiced.iter().any(|&(a, b)| ms >= a && ms < b);
        w.write_sample(if on { 16_384i16 } else { 0 }).unwrap();
    }
    w.finalize().unwrap();
    path
}

/// VAD that reports runs of non-zero samples (exact for the synthetic files above).
pub(crate) struct EnergyVad;
impl VoiceDetector for EnergyVad {
    fn voiced_regions(&mut self, pcm: &[f32]) -> Result<Vec<(Millis, Millis)>> {
        let mut out = Vec::new();
        let mut start = None;
        for (ms, frame) in pcm.chunks(SAMPLES_PER_MS).enumerate() {
            let on = frame.iter().any(|s| s.abs() > 0.1);
            match (on, start) {
                (true, None) => start = Some(ms as Millis),
                (false, Some(s)) => {
                    out.push((s, ms as Millis));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            out.push((s, (pcm.len() / SAMPLES_PER_MS) as Millis));
        }
        Ok(out)
    }
}

/// Transcriber that emits one segment per voiced run inside the slice, with a fixed text
/// queue so tests can assert which call produced what.
pub(crate) struct ScriptedTranscriber {
    texts: Vec<&'static str>,
    pub(crate) calls: usize,
    pub(crate) slice_lens_ms: Vec<usize>,
    pub(crate) contexts: Vec<String>,
}
impl ScriptedTranscriber {
    pub(crate) fn new(texts: &[&'static str]) -> Self {
        Self {
            texts: texts.to_vec(),
            calls: 0,
            slice_lens_ms: Vec::new(),
            contexts: Vec::new(),
        }
    }
}
impl Transcriber for ScriptedTranscriber {
    fn transcribe(&mut self, pcm: &[f32], context: &str) -> Result<Vec<RawSegment>> {
        self.slice_lens_ms.push(pcm.len() / SAMPLES_PER_MS);
        self.contexts.push(context.to_owned());
        let regions = EnergyVad.voiced_regions(pcm)?;
        let mut out = Vec::new();
        for (a, b) in regions {
            let text = self.texts.get(self.calls).copied().unwrap_or("…");
            self.calls += 1;
            out.push(RawSegment {
                start_ms: a,
                end_ms: b,
                text: text.into(),
            });
        }
        Ok(out)
    }
}

#[test]
fn two_tracks_are_labelled_ordered_and_written() {
    let dir = tempfile::tempdir().unwrap();
    // mic speaks 1–3 s, system speaks 5–8 s
    wav(dir.path(), "mic.wav", 10, &[(1_000, 3_000)]);
    wav(dir.path(), "system.wav", 10, &[(5_000, 8_000)]);
    let mut t = ScriptedTranscriber::new(&["Xin chào mọi người", "Chào bạn, bắt đầu nhé"]);
    let mut seen = Vec::new();
    let out = transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |d, n| {
        seen.push((d, n))
    })
    .unwrap();

    assert_eq!(out.segments.len(), 2);
    assert_eq!(out.segments[0].speaker, Speaker::Me);
    assert_eq!(out.segments[0].text, "Xin chào mọi người");
    assert_eq!(out.segments[1].speaker, Speaker::Others);
    assert!(out.segments[1].start_ms >= 5_000 - 300 && out.segments[1].start_ms <= 5_000);
    assert_eq!(out.duration_ms, 10_000);
    assert_eq!(seen.first(), Some(&(0, out.chunks_total)));
    assert_eq!(seen.last(), Some(&(out.chunks_total, out.chunks_total)));

    let txt = fs::read_to_string(dir.path().join("transcript.txt")).unwrap();
    assert!(txt.contains("Tôi: Xin chào mọi người"), "{txt}");
    assert!(txt.contains("Người khác: Chào bạn, bắt đầu nhé"), "{txt}");
    let srt = fs::read_to_string(dir.path().join("transcript.srt")).unwrap();
    assert!(srt.starts_with("1\n00:00:0"), "{srt}");
    let json: Vec<Segment> =
        serde_json::from_str(&fs::read_to_string(dir.path().join("transcript.json")).unwrap())
            .unwrap();
    assert_eq!(json, out.segments);
    assert!(!dir.path().join("transcript.tmp").exists());
}

#[test]
fn sync_offset_shifts_only_the_system_track() {
    let dir = tempfile::tempdir().unwrap();
    wav(dir.path(), "mic.wav", 6, &[(1_000, 2_000)]);
    wav(dir.path(), "system.wav", 6, &[(1_000, 2_000)]);
    let mut t = ScriptedTranscriber::new(&["một", "hai"]);
    let out =
        transcribe_meeting(dir.path(), 1_379, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    let me = out
        .segments
        .iter()
        .find(|s| s.speaker == Speaker::Me)
        .unwrap();
    let others = out
        .segments
        .iter()
        .find(|s| s.speaker == Speaker::Others)
        .unwrap();
    assert_eq!(others.start_ms - me.start_ms, 1_379);
}

#[test]
fn silence_produces_no_chunks_and_empty_transcript() {
    let dir = tempfile::tempdir().unwrap();
    wav(dir.path(), "mic.wav", 3, &[]);
    wav(dir.path(), "system.wav", 3, &[]);
    let mut t = ScriptedTranscriber::new(&[]);
    let out = transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    assert_eq!(out.chunks_total, 0);
    assert!(out.segments.is_empty());
    assert_eq!(t.calls, 0);
    assert!(dir.path().join("transcript.txt").exists());
}

#[test]
fn missing_system_track_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    wav(dir.path(), "mic.wav", 3, &[(500, 1_500)]);
    let mut t = ScriptedTranscriber::new(&["chỉ có mic"]);
    let out = transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    assert_eq!(out.segments.len(), 1);
    assert_eq!(out.segments[0].speaker, Speaker::Me);
}

#[test]
fn mic_echo_of_system_speech_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    // speakers bleed into the mic: same words, same time
    wav(dir.path(), "mic.wav", 6, &[(2_000, 4_000)]);
    wav(dir.path(), "system.wav", 6, &[(2_000, 4_000)]);
    let mut t = ScriptedTranscriber::new(&[
        "chúng ta chốt deadline thứ sáu",
        "chúng ta chốt deadline thứ sáu",
    ]);
    let out = transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    assert_eq!(out.segments.len(), 1);
    assert_eq!(out.segments[0].speaker, Speaker::Others);
}

#[test]
fn long_speech_is_chunked_within_whisper_limits() {
    let dir = tempfile::tempdir().unwrap();
    // 200 s of continuous speech must be cut into slices ≤ 90 s (+ padding)
    wav(dir.path(), "mic.wav", 200, &[(0, 200_000)]);
    let mut t = ScriptedTranscriber::new(&[]);
    let out = transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    assert!(out.chunks_total >= 3, "{}", out.chunks_total);
    assert!(
        t.slice_lens_ms.iter().all(|&ms| ms <= 90_000),
        "{:?}",
        t.slice_lens_ms
    );
}

#[test]
fn no_audio_at_all_is_an_error_and_keeps_old_transcript() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("transcript.txt"),
        "[00:00:01] Tôi: nội dung cũ\n",
    )
    .unwrap();
    let mut t = ScriptedTranscriber::new(&[]);
    let r = transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |_, _| {});
    assert!(matches!(r, Err(AiError::Audio { .. })));
    assert_eq!(
        fs::read_to_string(dir.path().join("transcript.txt")).unwrap(),
        "[00:00:01] Tôi: nội dung cũ\n"
    );
}

#[test]
fn unreadable_audio_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("mic.wav"), b"not a wav").unwrap();
    let mut t = ScriptedTranscriber::new(&[]);
    let r = transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |_, _| {});
    assert!(matches!(r, Err(AiError::Audio { .. })));
}

#[test]
fn previous_chunk_text_is_passed_as_context_per_track() {
    let dir = tempfile::tempdir().unwrap();
    // two chunks on the mic track (long silence between), one on the system track
    wav(
        dir.path(),
        "mic.wav",
        200,
        &[(1_000, 80_000), (120_000, 190_000)],
    );
    wav(dir.path(), "system.wav", 10, &[(1_000, 3_000)]);
    let mut t = ScriptedTranscriber::new(&[
        "chúng ta bàn về Kubernetes",
        "tiếp tục phần deploy",
        "câu của người khác",
    ]);
    transcribe_meeting(dir.path(), 0, &mut t, &mut EnergyVad, &mut |_, _| {}).unwrap();
    assert_eq!(t.contexts.len(), 3, "{:?}", t.contexts);
    assert_eq!(t.contexts[0], "");
    assert_eq!(t.contexts[1], "chúng ta bàn về Kubernetes");
    assert_eq!(t.contexts[2], "", "context must not leak across tracks");
}

#[test]
fn tail_words_cuts_at_a_word_boundary() {
    assert_eq!(crate::tail_words("  ngắn  ", 200), "ngắn");
    assert_eq!(crate::tail_words("một hai ba bốn", 6), "ba bốn");
    assert_eq!(crate::tail_words("abcdefgh", 3), "fgh");
}

/// whisper that loops a YouTube outro over the chunk whenever it is given context.
struct ContextLooper {
    contexts: Vec<String>,
}
impl Transcriber for ContextLooper {
    fn transcribe(&mut self, pcm: &[f32], context: &str) -> Result<Vec<RawSegment>> {
        self.contexts.push(context.to_owned());
        let len = (pcm.len() / SAMPLES_PER_MS) as Millis;
        if context.is_empty() {
            return Ok(vec![RawSegment {
                start_ms: 0,
                end_ms: len,
                text: "Bên admin đẩy qua quota thì mình tính theo hợp đồng".into(),
            }]);
        }
        Ok((0..len / 2_000)
            .map(|i| RawSegment {
                start_ms: i * 2_000,
                end_ms: i * 2_000 + 2_000,
                text: "Hãy subscribe cho kênh Gõ Để không bỏ lỡ nhé".into(),
            })
            .collect())
    }
}

#[test]
fn a_chunk_lost_to_an_outro_loop_is_retried_without_context() {
    let pcm = vec![0.1f32; 60_000 * SAMPLES_PER_MS];
    let chunks = [Chunk {
        start_ms: 0,
        end_ms: 60_000,
    }];
    let mut whisper = ContextLooper {
        contexts: Vec::new(),
    };
    let raw = transcribe_chunk(&mut whisper, &pcm, 0, &chunks, 0, "câu trước đó").unwrap();
    assert_eq!(whisper.contexts, ["câu trước đó", ""]);
    assert_eq!(raw.len(), 1);
    assert!(raw[0].text.starts_with("Bên admin"));
}

#[test]
fn a_chunk_with_real_speech_is_not_retried() {
    let pcm = vec![0.1f32; 60_000 * SAMPLES_PER_MS];
    let chunks = [Chunk {
        start_ms: 0,
        end_ms: 60_000,
    }];
    let mut whisper = ContextLooper {
        contexts: Vec::new(),
    };
    transcribe_chunk(&mut whisper, &pcm, 0, &chunks, 0, "").unwrap();
    assert_eq!(whisper.contexts, [""]);
}
