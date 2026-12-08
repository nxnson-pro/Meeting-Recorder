//! Transcription while recording.
//!
//! Each step reads the new part of a growing track (`[cursor, available)`), runs VAD, plans
//! chunks and transcribes only the chunks later audio cannot change
//! ([`plan_closed_chunks`]). Committed chunks are appended to `<meeting>/live/<track>.jsonl`
//! (track-relative, without the sync offset, which is known only at stop), so a crash or
//! restart resumes without transcribing anything twice. At stop,
//! [`transcribe_meeting_incremental`] transcribes the tails and runs the same global passes
//! as [`transcribe_meeting`](crate::pipeline::transcribe_meeting).
//!
//! `live/` also holds the proofreading cache (`proofread.json`) and cached map summaries
//! (`map/`). `info.json` fingerprints everything that changes whisper's output; a mismatch
//! wipes the folder.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use mr_core::chunking::{
    plan_closed_chunks, resume_point, Chunk, ChunkConfig, CloseMode, ClosedPlan,
};
use mr_core::clock::Millis;
use mr_core::live::{
    parse_jsonl, segments_from_lines, stable_horizon_ms, CommittedChunk, TrackProgress,
};
use mr_core::transcript::{Segment, Speaker};
use serde::{Deserialize, Serialize};

use crate::pipeline::{
    chunk_context, finish_segments, replace_transcript, transcribe_chunk, Progress,
    TranscriptOutput,
};
use crate::{
    read_wav_16k_mono_range, sha256_hex, wav_available_ms, AiError, Result, Transcriber,
    VoiceDetector,
};

/// Folder inside the meeting folder.
pub const LIVE_DIR: &str = "live";
/// Bumped when the files in `live/` change meaning.
pub const LIVE_VERSION: u32 = 1;

/// Everything that changes what whisper writes for a chunk (`live/info.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveInfo {
    pub version: u32,
    pub whisper_model: String,
    pub beam_size: i32,
    pub language: Option<String>,
    pub glossary_sha: String,
    pub chunk_config: ChunkConfig,
}

impl LiveInfo {
    /// `glossary` is whisper's initial prompt (only its hash is kept).
    pub fn new(
        whisper_model: &str,
        beam_size: i32,
        language: Option<&str>,
        glossary: &str,
    ) -> Self {
        Self {
            version: LIVE_VERSION,
            whisper_model: whisper_model.to_owned(),
            beam_size,
            language: language.map(str::to_owned),
            glossary_sha: sha256_hex(glossary.as_bytes()),
            chunk_config: ChunkConfig::default(),
        }
    }
}

/// `<meeting>/live/`, opened for one fingerprint.
#[derive(Debug, Clone)]
pub struct LiveDir {
    meeting: PathBuf,
    root: PathBuf,
}

impl LiveDir {
    /// Opens (creating it if needed) `live/` in `meeting_dir`. If it was written with another
    /// fingerprint, or `info.json` is unreadable, its contents are wiped first.
    pub fn open(meeting_dir: &Path, info: &LiveInfo) -> Result<Self> {
        let live = Self {
            meeting: meeting_dir.to_owned(),
            root: meeting_dir.join(LIVE_DIR),
        };
        let info_path = live.root.join("info.json");
        let current = fs::read_to_string(&info_path)
            .ok()
            .and_then(|s| serde_json::from_str::<LiveInfo>(&s).ok());
        if current.as_ref() != Some(info) {
            live.wipe()?;
            fs::create_dir_all(&live.root)?;
            let json = serde_json::to_string_pretty(info).map_err(std::io::Error::other)?;
            crate::pipeline::write_atomic(&info_path, &json)?;
        }
        Ok(live)
    }

    pub fn meeting_dir(&self) -> &Path {
        &self.meeting
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Proofreading cache file (see [`crate::correct::ProofreadCache`]).
    pub fn proofread_path(&self) -> PathBuf {
        self.root.join("proofread.json")
    }

    /// Cached map summaries (see [`crate::summary::DirMapCache`]).
    pub fn map_dir(&self) -> PathBuf {
        self.root.join("map")
    }

    /// Deletes `live/` (e.g. once the meeting is fully processed).
    pub fn wipe(&self) -> Result<()> {
        match fs::remove_dir_all(&self.root) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Committed lines of a track (empty if none yet).
    pub fn lines(&self, speaker: Speaker) -> Result<Vec<CommittedChunk>> {
        match fs::read_to_string(self.jsonl(speaker)) {
            Ok(text) => Ok(parse_jsonl(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// Appends one line. A line torn by a crash is closed first so this one stays readable.
    pub fn append(&self, speaker: Speaker, line: &CommittedChunk) -> Result<()> {
        let mut f = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(self.jsonl(speaker))?;
        let mut text = serde_json::to_string(line).map_err(std::io::Error::other)?;
        text.push('\n');
        if f.metadata()?.len() > 0 {
            let mut last = [0u8; 1];
            f.seek(SeekFrom::End(-1))?;
            f.read_exact(&mut last)?;
            if last[0] != b'\n' {
                text.insert(0, '\n');
            }
        }
        f.write_all(text.as_bytes())?;
        Ok(())
    }

    fn jsonl(&self, speaker: Speaker) -> PathBuf {
        self.root.join(match speaker {
            Speaker::Me => "mic.jsonl",
            Speaker::Others => "system.jsonl",
        })
    }

    fn wav(&self, speaker: Speaker) -> PathBuf {
        self.meeting.join(match speaker {
            Speaker::Me => "mic.wav",
            Speaker::Others => "system.wav",
        })
    }
}

/// Result of [`step_track`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepReport {
    /// Chunks transcribed and committed in this step.
    pub committed: usize,
    /// Track position up to which audio is done.
    pub cursor_ms: Millis,
    /// Audio on disk.
    pub available_ms: Millis,
}

/// A planned step of one track.
struct Planned {
    speaker: Speaker,
    window_start: Millis,
    available: Millis,
    context: String,
    plan: ClosedPlan,
}

/// One step on a track (`mic.wav` for [`Speaker::Me`], `system.wav` for
/// [`Speaker::Others`]): transcribes and commits the chunks `mode` allows. A missing file is
/// a no-op. `should_stop` is checked before each chunk; when it returns true the step ends
/// with [`AiError::Cancelled`] and the chunks committed so far stay committed.
pub fn step_track(
    live: &LiveDir,
    speaker: Speaker,
    mode: CloseMode,
    transcriber: &mut dyn Transcriber,
    vad: &mut dyn VoiceDetector,
    should_stop: &dyn Fn() -> bool,
    progress: Progress<'_>,
) -> Result<StepReport> {
    let Some((planned, pcm)) = plan_track(live, speaker, mode, vad)? else {
        let cursor_ms = TrackProgress::from_lines(&live.lines(speaker)?).cursor_ms;
        let available_ms = available(live, speaker)?.unwrap_or(0);
        return Ok(StepReport {
            committed: 0,
            cursor_ms,
            available_ms,
        });
    };
    let total = planned.plan.chunks.len() as u32;
    let mut done = 0;
    progress(0, total);
    let committed = run_planned(live, &planned, &pcm, transcriber, should_stop, &mut || {
        done += 1;
        progress(done, total);
    })?;
    Ok(StepReport {
        committed,
        cursor_ms: planned.plan.next_cursor,
        available_ms: planned.available,
    })
}

fn available(live: &LiveDir, speaker: Speaker) -> Result<Option<Millis>> {
    let wav = live.wav(speaker);
    if !wav.exists() {
        return Ok(None);
    }
    wav_available_ms(&wav).map(Some)
}

/// Reads the new audio of a track, runs VAD and plans it. `None` if there is nothing new.
fn plan_track(
    live: &LiveDir,
    speaker: Speaker,
    mode: CloseMode,
    vad: &mut dyn VoiceDetector,
) -> Result<Option<(Planned, Vec<f32>)>> {
    let Some(available) = available(live, speaker)? else {
        return Ok(None);
    };
    let progress = TrackProgress::from_lines(&live.lines(speaker)?);
    let window_start = progress.cursor_ms;
    if available <= window_start {
        return Ok(None);
    }
    let pcm = read_wav_16k_mono_range(&live.wav(speaker), window_start, available)?;
    let voiced: Vec<(Millis, Millis)> = vad
        .voiced_regions(&pcm)?
        .into_iter()
        .map(|(s, e)| (s + window_start, e + window_start))
        .collect();
    let plan = plan_closed_chunks(
        &voiced,
        window_start,
        available,
        mode,
        &ChunkConfig::default(),
    )?;
    let planned = Planned {
        speaker,
        window_start,
        available,
        context: progress.context,
        plan,
    };
    Ok(Some((planned, pcm)))
}

/// Transcribes and commits the planned chunks; `pcm` starts at `planned.window_start`.
fn run_planned(
    live: &LiveDir,
    planned: &Planned,
    pcm: &[f32],
    transcriber: &mut dyn Transcriber,
    should_stop: &dyn Fn() -> bool,
    on_chunk: &mut dyn FnMut(),
) -> Result<usize> {
    let plan = &planned.plan;
    // the first uncommitted chunk is a neighbour for overlap trimming
    let neighbours: Vec<Chunk> = plan.chunks.iter().copied().chain(plan.next).collect();
    let mut ctx = planned.context.clone();
    for (i, chunk) in plan.chunks.iter().enumerate() {
        if should_stop() {
            return Err(AiError::Cancelled);
        }
        let raw = transcribe_chunk(transcriber, pcm, planned.window_start, &neighbours, i, &ctx)?;
        ctx = chunk_context(&raw);
        let end_ms = plan
            .chunks
            .get(i + 1)
            .map_or(plan.next_cursor, |n| resume_point(chunk, n));
        let line = CommittedChunk {
            start_ms: chunk.start_ms,
            end_ms,
            raw,
            ctx: ctx.clone(),
        };
        live.append(planned.speaker, &line)?;
        on_chunk();
    }
    if plan.chunks.is_empty() && plan.next_cursor > planned.window_start {
        let line = CommittedChunk::cursor_only(planned.window_start, plan.next_cursor, &ctx);
        live.append(planned.speaker, &line)?;
    }
    Ok(plan.chunks.len())
}

/// Transcript of the committed audio so far, after the global passes.
#[derive(Debug, Clone, PartialEq)]
pub struct Provisional {
    pub segments: Vec<Segment>,
    /// Timeline position before which both tracks are committed; see
    /// [`mr_core::live::stable_prefix`].
    pub horizon_ms: Millis,
}

/// What the committed chunks give so far, with the system track shifted by
/// `system_offset_ms` (use the final offset, or results computed from this will not be
/// reused at stop).
pub fn provisional_segments(live: &LiveDir, system_offset_ms: i64) -> Result<Provisional> {
    let mut cursors = [None, None];
    let mut placed = [Vec::new(), Vec::new()];
    for (i, (speaker, offset)) in [(Speaker::Me, 0), (Speaker::Others, system_offset_ms)]
        .into_iter()
        .enumerate()
    {
        if !live.wav(speaker).exists() {
            continue;
        }
        let lines = live.lines(speaker)?;
        cursors[i] = Some(TrackProgress::from_lines(&lines).cursor_ms);
        placed[i] = segments_from_lines(&lines, speaker, offset);
    }
    let [mic, others] = placed;
    Ok(Provisional {
        segments: finish_segments(mic, others),
        horizon_ms: stable_horizon_ms(cursors[0], cursors[1], system_offset_ms),
    })
}

/// Finishes a meeting recorded with live transcription: transcribes what is left of each
/// track, then writes transcript.json/.txt/.srt like
/// [`transcribe_meeting`](crate::pipeline::transcribe_meeting) (`sync_offset_ms` shifts the
/// system track). `chunks_total` counts only the chunks transcribed here.
pub fn transcribe_meeting_incremental(
    live: &LiveDir,
    sync_offset_ms: i64,
    transcriber: &mut dyn Transcriber,
    vad: &mut dyn VoiceDetector,
    progress: Progress<'_>,
) -> Result<TranscriptOutput> {
    let speakers: Vec<Speaker> = [Speaker::Me, Speaker::Others]
        .into_iter()
        .filter(|&s| live.wav(s).exists())
        .collect();
    if speakers.is_empty() {
        return Err(AiError::Audio {
            path: live.wav(Speaker::Me),
            reason: "no audio track found".into(),
        });
    }
    // Pass 1: plan every tail (so total progress is known); keep no audio in memory.
    let mut duration_ms = 0;
    let mut plans = Vec::new();
    for &speaker in &speakers {
        duration_ms = duration_ms.max(available(live, speaker)?.unwrap_or(0));
        if let Some((planned, _)) = plan_track(live, speaker, CloseMode::Final, vad)? {
            plans.push(planned);
        }
    }
    let chunks_total: u32 = plans.iter().map(|p| p.plan.chunks.len() as u32).sum();
    progress(0, chunks_total);

    // Pass 2: whisper on the tails, one track in memory at a time.
    let mut done = 0;
    for planned in plans.iter().filter(|p| !p.plan.chunks.is_empty()) {
        let wav = live.wav(planned.speaker);
        let pcm = read_wav_16k_mono_range(&wav, planned.window_start, planned.available)?;
        run_planned(live, planned, &pcm, transcriber, &|| false, &mut || {
            done += 1;
            progress(done, chunks_total);
        })?;
    }

    let mic = segments_from_lines(&live.lines(Speaker::Me)?, Speaker::Me, 0);
    let others = segments_from_lines(
        &live.lines(Speaker::Others)?,
        Speaker::Others,
        sync_offset_ms,
    );
    let segments = finish_segments(mic, others);
    replace_transcript(live.meeting_dir(), &segments)?;
    Ok(TranscriptOutput {
        segments,
        chunks_total,
        duration_ms,
    })
}

#[cfg(test)]
#[path = "incremental_tests.rs"]
mod tests;
