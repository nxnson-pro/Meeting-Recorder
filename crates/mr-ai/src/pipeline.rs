//! Meeting folder (mic.wav + system.wav) → transcript.json / .txt / .srt.
//!
//! Per track: VAD → chunks (≤ 90 s, cut in silence) → whisper per chunk → trim hard-split
//! overlaps → absolute times (+ sync offset for the system track). Then: keep the mic
//! segments where the user's own voice is heard ([`crate::level`]), merge both tracks,
//! drop whisper hallucinations, drop mic echoes of the system track, coalesce, write files.

use std::fs;
use std::path::Path;

use mr_core::chunking::{plan_chunks, trim_overlap, Chunk, ChunkConfig};
use mr_core::clock::Millis;
use mr_core::dedup::{remove_echo, EchoConfig};
use mr_core::hallucination::filter_hallucinations;
use mr_core::srt::to_srt;
use mr_core::transcript::{
    coalesce, merge, offset_segments, to_plain_text, CoalesceConfig, RawSegment, Segment, Speaker,
};

use crate::{
    read_wav_16k_mono, tail_words, AiError, Result, Transcriber, VoiceDetector, CONTEXT_CHARS,
    SAMPLES_PER_MS,
};

/// Progress: chunks done / total over both tracks (total known after VAD).
pub type Progress<'a> = &'a mut dyn FnMut(u32, u32);

/// Result of [`transcribe_meeting`].
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptOutput {
    pub segments: Vec<Segment>,
    pub chunks_total: u32,
    /// Audio duration of the longer track.
    pub duration_ms: Millis,
}

/// One input track.
pub struct Track<'a> {
    pub speaker: Speaker,
    pub path: &'a Path,
    /// Added to this track's timestamps to align it with the others.
    pub offset_ms: i64,
}

/// Transcribes the tracks of one meeting and returns the cleaned, merged segments.
/// A missing track file is skipped (e.g. recording without system audio); if every track is
/// missing this is an error, so an existing transcript is never replaced by an empty one.
///
/// Memory: only one track's samples are held at a time (a 2 h track is ≈ 460 MB of f32);
/// pass 1 keeps just the chunk plans and pass 2 re-reads each file.
pub fn transcribe_tracks(
    tracks: &[Track<'_>],
    transcriber: &mut dyn Transcriber,
    vad: &mut dyn VoiceDetector,
    progress: Progress<'_>,
) -> Result<TranscriptOutput> {
    let config = ChunkConfig::default();
    let present: Vec<&Track<'_>> = tracks.iter().filter(|t| t.path.exists()).collect();
    if present.is_empty() {
        let path = tracks
            .first()
            .map(|t| t.path.to_owned())
            .unwrap_or_default();
        return Err(AiError::Audio {
            path,
            reason: "no audio track found".into(),
        });
    }
    // Pass 1: VAD + chunk plan for every track (so total progress is known).
    let mut plans = Vec::new();
    let mut duration_ms: Millis = 0;
    for track in present {
        let pcm = read_track(track)?;
        let total_ms = (pcm.len() / SAMPLES_PER_MS) as Millis;
        duration_ms = duration_ms.max(total_ms);
        let voiced = vad.voiced_regions(&pcm)?;
        let chunks = plan_chunks(&voiced, total_ms, &config)?;
        plans.push((track, chunks));
    }
    let chunks_total = plans.iter().map(|(_, c)| c.len() as u32).sum();
    progress(0, chunks_total);

    // Pass 2: whisper per chunk, one track in memory at a time.
    let mut done = 0;
    let mut mic = Vec::new();
    let mut others = Vec::new();
    for (track, chunks) in &plans {
        if chunks.is_empty() {
            continue;
        }
        let pcm = read_track(track)?;
        let mut previous = String::new();
        for (i, chunk) in chunks.iter().enumerate() {
            let raw = transcribe_chunk(transcriber, &pcm, 0, chunks, i, &previous)?;
            previous = chunk_context(&raw);
            let placed = offset_segments(&raw, track.speaker, chunk.start_ms, track.offset_ms);
            match track.speaker {
                Speaker::Me => mic.extend(placed),
                Speaker::Others => others.extend(placed),
            }
            done += 1;
            progress(done, chunks_total);
        }
    }

    let mic = match (
        track_of(tracks, Speaker::Me),
        track_of(tracks, Speaker::Others),
    ) {
        (Some(m), Some(o)) => {
            crate::level::own_voice_only(mic, m.path, m.offset_ms, o.path, o.offset_ms)?
        }
        _ => mic,
    };
    let segments = finish_segments(mic, others);
    Ok(TranscriptOutput {
        segments,
        chunks_total,
        duration_ms,
    })
}

fn track_of<'a>(tracks: &'a [Track<'a>], speaker: Speaker) -> Option<&'a Track<'a>> {
    tracks.iter().find(|t| t.speaker == speaker)
}

/// Samples of `track`; the mic is raised to speech level (see [`crate::level`]).
fn read_track(track: &Track<'_>) -> Result<Vec<f32>> {
    let mut pcm = read_wav_16k_mono(track.path)?;
    if track.speaker == Speaker::Me {
        crate::level::boost_quiet_speech(&mut pcm);
    }
    Ok(pcm)
}

/// whisper on `chunks[index]` (track-absolute) of `pcm`, which starts at `pcm_start_ms` on the
/// track. Returns chunk-relative segments without the audio that belongs to an overlapping
/// neighbour. `previous` = [`chunk_context`] of the previous chunk of the same track.
pub fn transcribe_chunk(
    transcriber: &mut dyn Transcriber,
    pcm: &[f32],
    pcm_start_ms: Millis,
    chunks: &[Chunk],
    index: usize,
    previous: &str,
) -> Result<Vec<RawSegment>> {
    let chunk = chunks[index];
    let sample = |ms: Millis| {
        (ms.saturating_sub(pcm_start_ms) as usize)
            .saturating_mul(SAMPLES_PER_MS)
            .min(pcm.len())
    };
    let (from, to) = (sample(chunk.start_ms), sample(chunk.end_ms));
    let slice = &pcm[from..to];
    let context = tail_words(previous, CONTEXT_CHARS);
    let mut raw = transcriber.transcribe(slice, context)?;
    // whisper conditioned on the previous text sometimes loops an outro over a whole chunk of
    // real speech; one retry without that context usually hears it
    let chunk_ms = chunk.end_ms.saturating_sub(chunk.start_ms);
    if !context.is_empty() && lost_to_hallucination(&raw, chunk_ms) {
        let retry = transcriber.transcribe(slice, "")?;
        if real_words(&retry) > real_words(&raw) {
            raw = retry;
        }
    }
    Ok(trim_overlap(raw, chunks, index))
}

/// Shortest chunk worth a retry, and the fewest real words per 10 s of it that pass as heard.
const RETRY_MIN_CHUNK_MS: Millis = 10_000;
const RETRY_WORDS_PER_10S: usize = 1;

/// Most of what whisper produced for the chunk is hallucination, and little real text is left.
fn lost_to_hallucination(raw: &[RawSegment], chunk_ms: Millis) -> bool {
    let all: usize = raw.iter().map(|r| r.text.split_whitespace().count()).sum();
    let real = real_words(raw);
    chunk_ms >= RETRY_MIN_CHUNK_MS
        && real * 2 < all
        && real * 10_000 < RETRY_WORDS_PER_10S * chunk_ms as usize
}

/// Words left after the hallucination filter.
fn real_words(raw: &[RawSegment]) -> usize {
    let segments = raw
        .iter()
        .map(|r| Segment {
            speaker: Speaker::Others,
            start_ms: r.start_ms,
            end_ms: r.end_ms,
            text: r.text.clone(),
        })
        .collect();
    filter_hallucinations(segments)
        .iter()
        .map(|s| s.text.split_whitespace().count())
        .sum()
}

/// whisper context for the chunk after one that produced `raw` (empty if it was silent).
pub fn chunk_context(raw: &[RawSegment]) -> String {
    let text = raw
        .iter()
        .map(|s| s.text.trim())
        .collect::<Vec<_>>()
        .join(" ");
    tail_words(&text, CONTEXT_CHARS).to_owned()
}

/// Global passes over all placed segments: merge both tracks, drop whisper hallucinations,
/// drop mic echoes of the system track, coalesce.
pub fn finish_segments(mic: Vec<Segment>, others: Vec<Segment>) -> Vec<Segment> {
    let segments = merge(mic, others);
    let segments = filter_hallucinations(segments);
    let segments = remove_echo(segments, &EchoConfig::default());
    coalesce(segments, &CoalesceConfig::default())
}

/// Standard meeting folder: `mic.wav` (Tôi) + `system.wav` (Người khác, shifted by
/// `sync_offset_ms`). Writes transcript.json, transcript.txt and transcript.srt.
pub fn transcribe_meeting(
    dir: &Path,
    sync_offset_ms: i64,
    transcriber: &mut dyn Transcriber,
    vad: &mut dyn VoiceDetector,
    progress: Progress<'_>,
) -> Result<TranscriptOutput> {
    let mic = dir.join("mic.wav");
    let system = dir.join("system.wav");
    let tracks = [
        Track {
            speaker: Speaker::Me,
            path: &mic,
            offset_ms: 0,
        },
        Track {
            speaker: Speaker::Others,
            path: &system,
            offset_ms: sync_offset_ms,
        },
    ];
    let out = transcribe_tracks(&tracks, transcriber, vad, progress)?;
    replace_transcript(dir, &out.segments)?;
    Ok(out)
}

/// Writes a fresh transcript; it replaces any earlier AI-corrected one and its raw backup.
pub(crate) fn replace_transcript(dir: &Path, segments: &[Segment]) -> Result<()> {
    for stale in ["transcript.raw.json", "transcript.raw.txt"] {
        let _ = fs::remove_file(dir.join(stale));
    }
    write_transcript_files(dir, segments)
}

/// Writes transcript.json / .txt / .srt for `segments` (each atomically).
pub fn write_transcript_files(dir: &Path, segments: &[Segment]) -> Result<()> {
    let json =
        serde_json::to_string_pretty(segments).map_err(|e| std::io::Error::other(e.to_string()))?;
    write_atomic(&dir.join("transcript.json"), &json)?;
    write_atomic(&dir.join("transcript.txt"), &to_plain_text(segments))?;
    write_atomic(&dir.join("transcript.srt"), &to_srt(segments))?;
    Ok(())
}

/// Writes a temporary file next to `path` and renames it over `path`. The temporary file is
/// never written through a symlink (Unix); the rename replaces a link instead of following it.
pub(crate) fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(&tmp)?.write_all(contents.as_bytes())?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
pub(crate) mod tests;
