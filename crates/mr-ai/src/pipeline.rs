//! Meeting folder (mic.wav + system.wav) → transcript.json / .txt / .srt.
//!
//! Per track: VAD → chunks (≤ 90 s, cut in silence) → whisper per chunk → trim hard-split
//! overlaps → absolute times (+ sync offset for the system track). Then: merge both tracks,
//! drop whisper hallucinations, drop mic echoes of the system track, coalesce, write files.

use std::fs;
use std::path::Path;

use mr_core::chunking::{plan_chunks, trim_overlap, ChunkConfig};
use mr_core::clock::Millis;
use mr_core::dedup::{remove_echo, EchoConfig};
use mr_core::hallucination::filter_hallucinations;
use mr_core::srt::to_srt;
use mr_core::transcript::{
    coalesce, merge, offset_segments, to_plain_text, CoalesceConfig, Segment, Speaker,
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
        let pcm = read_wav_16k_mono(track.path)?;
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
        let pcm = read_wav_16k_mono(track.path)?;
        let mut previous = String::new();
        for (i, chunk) in chunks.iter().enumerate() {
            let from = (chunk.start_ms as usize * SAMPLES_PER_MS).min(pcm.len());
            let to = (chunk.end_ms as usize * SAMPLES_PER_MS).min(pcm.len());
            let raw =
                transcriber.transcribe(&pcm[from..to], tail_words(&previous, CONTEXT_CHARS))?;
            let raw = trim_overlap(raw, chunks, i);
            previous = raw
                .iter()
                .map(|s| s.text.trim())
                .collect::<Vec<_>>()
                .join(" ");
            let placed = offset_segments(&raw, track.speaker, chunk.start_ms, track.offset_ms);
            match track.speaker {
                Speaker::Me => mic.extend(placed),
                Speaker::Others => others.extend(placed),
            }
            done += 1;
            progress(done, chunks_total);
        }
    }

    let segments = merge(mic, others);
    let segments = filter_hallucinations(segments);
    let segments = remove_echo(segments, &EchoConfig::default());
    let segments = coalesce(segments, &CoalesceConfig::default());
    Ok(TranscriptOutput {
        segments,
        chunks_total,
        duration_ms,
    })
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
    // A fresh transcript replaces any earlier AI-corrected one and its raw backup.
    for stale in ["transcript.raw.json", "transcript.raw.txt"] {
        let _ = fs::remove_file(dir.join(stale));
    }
    write_transcript_files(dir, &out.segments)?;
    Ok(out)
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

pub(crate) fn write_atomic(path: &Path, contents: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod tests;
