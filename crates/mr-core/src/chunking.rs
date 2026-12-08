//! Splits a track into whisper-sized chunks using VAD voiced regions.
//!
//! Chunk boundaries are placed in silence so that no word is cut, except
//! when a single voiced region is longer than the maximum chunk size; that
//! region is hard-split with an overlap.
//!
//! Steps:
//! 1. normalise regions: clamp to `[0, total]`, drop empty ones, sort, and
//!    merge regions separated by less than `min_gap_ms` (micro-pauses are not
//!    real silence, and this folds tiny fragments into their neighbours);
//! 2. greedily pack consecutive regions into chunks no longer than `max_ms`;
//! 3. pad each chunk by up to `pad_ms` into the surrounding silence, never
//!    past the midpoint of a gap, the track bounds, or `max_ms` in total.
//!
//! Silence-only stretches between chunks are skipped entirely, which saves
//! whisper time and avoids hallucinations on silence.

use serde::{Deserialize, Serialize};

use crate::clock::Millis;
use crate::error::{CoreError, Result};
use crate::transcript::RawSegment;

/// A chunk of the track to transcribe, `[start_ms, end_ms)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    pub start_ms: Millis,
    pub end_ms: Millis,
}

/// Chunking parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkConfig {
    /// Maximum chunk length.
    pub max_ms: Millis,
    /// Overlap between hard-split pieces of an over-long voiced region.
    pub overlap_ms: Millis,
    /// Voiced regions separated by less than this are merged.
    pub min_gap_ms: Millis,
    /// Silence padding added around each chunk when available.
    pub pad_ms: Millis,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            max_ms: 90_000,
            overlap_ms: 1_000,
            min_gap_ms: 500,
            pad_ms: 200,
        }
    }
}

/// Plans chunks for a track of `total_ms` given VAD voiced regions
/// `(start_ms, end_ms)`. Returns an error if `max_ms == 0` or
/// `overlap_ms >= max_ms`.
pub fn plan_chunks(
    voiced: &[(Millis, Millis)],
    total_ms: Millis,
    config: &ChunkConfig,
) -> Result<Vec<Chunk>> {
    validate(config)?;
    let regions = normalize_regions(voiced, total_ms, config.min_gap_ms);
    let packed = pack(&regions, config);
    Ok(pad(&packed, total_ms, config))
}

fn validate(config: &ChunkConfig) -> Result<()> {
    if config.max_ms == 0 || config.overlap_ms >= config.max_ms {
        return Err(CoreError::InvalidConfig(
            "chunk max_ms must be > 0 and > overlap_ms",
        ));
    }
    Ok(())
}

fn normalize_regions(
    voiced: &[(Millis, Millis)],
    total_ms: Millis,
    min_gap_ms: Millis,
) -> Vec<Chunk> {
    let mut v: Vec<Chunk> = voiced
        .iter()
        .map(|&(s, e)| Chunk {
            start_ms: s.min(total_ms),
            end_ms: e.min(total_ms),
        })
        .filter(|c| c.end_ms > c.start_ms)
        .collect();
    v.sort_by_key(|c| (c.start_ms, c.end_ms));
    let mut out: Vec<Chunk> = Vec::with_capacity(v.len());
    for c in v {
        match out.last_mut() {
            Some(prev)
                if c.start_ms < prev.end_ms.saturating_add(min_gap_ms)
                    || c.start_ms <= prev.end_ms =>
            {
                prev.end_ms = prev.end_ms.max(c.end_ms);
            }
            _ => out.push(c),
        }
    }
    out
}

fn pack(regions: &[Chunk], config: &ChunkConfig) -> Vec<Chunk> {
    let mut out = Vec::new();
    let mut cur: Option<Chunk> = None;
    for r in regions {
        if r.end_ms - r.start_ms > config.max_ms {
            out.extend(cur.take());
            let mut pieces = hard_split(*r, config);
            cur = pieces.pop();
            out.extend(pieces);
            continue;
        }
        match cur.as_mut() {
            Some(c) if r.end_ms - c.start_ms <= config.max_ms => c.end_ms = r.end_ms,
            _ => {
                out.extend(cur.take());
                cur = Some(*r);
            }
        }
    }
    out.extend(cur);
    out
}

/// Splits an over-long region into the minimum number `n` of equal pieces
/// that each fit `max_ms` while consecutive pieces overlap by `overlap_ms`:
/// `n = ceil((len - overlap) / (max - overlap))`. Equal sizes avoid a tiny
/// tail piece (whisper hallucinates on very short audio).
fn hard_split(r: Chunk, config: &ChunkConfig) -> Vec<Chunk> {
    let (max, ov) = (config.max_ms, config.overlap_ms);
    let len = r.end_ms - r.start_ms;
    let n = (len - ov).div_ceil(max - ov);
    let piece = len.saturating_add((n - 1).saturating_mul(ov)).div_ceil(n);
    let step = piece - ov;
    (0..n)
        .map(|i| {
            let start = r.start_ms + i * step;
            let end = if i + 1 == n { r.end_ms } else { start + piece };
            Chunk {
                start_ms: start,
                end_ms: end,
            }
        })
        .collect()
}

fn pad(chunks: &[Chunk], total_ms: Millis, config: &ChunkConfig) -> Vec<Chunk> {
    let midpoint = |a: Millis, b: Millis| a + (b - a) / 2;
    chunks
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let lo = match i.checked_sub(1).map(|j| chunks[j]) {
                Some(p) if p.end_ms <= c.start_ms => midpoint(p.end_ms, c.start_ms),
                Some(_) => c.start_ms,
                None => 0,
            };
            let hi = match chunks.get(i + 1) {
                Some(n) if c.end_ms <= n.start_ms => midpoint(c.end_ms, n.start_ms),
                Some(_) => c.end_ms,
                None => total_ms,
            };
            let room_before = (c.start_ms - lo).min(config.pad_ms);
            let room_after = (hi - c.end_ms).min(config.pad_ms);
            let budget = config.max_ms.saturating_sub(c.end_ms - c.start_ms);
            let before = room_before.min(budget / 2);
            let after = room_after.min(budget - before);
            Chunk {
                start_ms: c.start_ms - before,
                end_ms: c.end_ms + after,
            }
        })
        .collect()
}

/// Cut point between two adjacent chunks that overlap (pieces of a hard
/// split): the middle of the overlap. `None` if they do not overlap.
pub fn overlap_cut(prev: &Chunk, next: &Chunk) -> Option<Millis> {
    (next.start_ms < prev.end_ms).then(|| next.start_ms + (prev.end_ms - next.start_ms) / 2)
}

/// Removes whisper segments of chunk `index` that belong to a neighbouring
/// overlapping chunk, so overlap audio is transcribed only once.
///
/// `segments` are chunk-relative (as whisper returns them). A segment is kept
/// if its midpoint (on the timeline) is at or after the cut with the previous
/// chunk and before the cut with the next chunk. Chunks without overlap, and
/// an out-of-range `index`, leave `segments` unchanged.
pub fn trim_overlap(segments: Vec<RawSegment>, chunks: &[Chunk], index: usize) -> Vec<RawSegment> {
    let Some(chunk) = chunks.get(index) else {
        return segments;
    };
    let lower = index
        .checked_sub(1)
        .and_then(|i| chunks.get(i))
        .and_then(|prev| overlap_cut(prev, chunk));
    let upper = chunks
        .get(index + 1)
        .and_then(|next| overlap_cut(chunk, next));
    segments
        .into_iter()
        .filter(|s| {
            let mid = midpoint(chunk.start_ms, s);
            lower.is_none_or(|cut| mid >= cut) && upper.is_none_or(|cut| mid < cut)
        })
        .collect()
}

/// The lower half of [`trim_overlap`] for a chunk starting at `chunk_start_ms` whose previous
/// (overlapping) chunk was planned in an earlier window: keeps segments whose midpoint is at
/// or after `cut_ms`.
pub fn trim_before(
    segments: Vec<RawSegment>,
    chunk_start_ms: Millis,
    cut_ms: Millis,
) -> Vec<RawSegment> {
    segments
        .into_iter()
        .filter(|s| midpoint(chunk_start_ms, s) >= cut_ms)
        .collect()
}

/// Timeline midpoint of a chunk-relative segment.
fn midpoint(chunk_start_ms: Millis, s: &RawSegment) -> Millis {
    chunk_start_ms
        .saturating_add(s.start_ms)
        .saturating_add(s.end_ms.saturating_sub(s.start_ms) / 2)
}

/// How far [`plan_closed_chunks`] may commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseMode {
    /// The track is still growing: commit only chunks that later audio cannot change.
    Open {
        /// Audio this close to the end is never committed (VAD may not have seen an onset).
        guard_ms: Millis,
        /// A trailing chunk (no successor yet) is committed only from this length on.
        min_commit_ms: Millis,
        /// A monologue longer than this commits all but its last hard-split piece.
        force_ms: Millis,
    },
    /// The track is complete: commit everything.
    Final,
}

impl CloseMode {
    /// Defaults for recording: 3 s guard, 45 s trailing chunk, force after 5 min.
    pub const OPEN: CloseMode = CloseMode::Open {
        guard_ms: 3_000,
        min_commit_ms: 45_000,
        force_ms: 300_000,
    };
}

/// Result of [`plan_closed_chunks`]; all times are track-absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedPlan {
    /// Chunks that are final; transcribe them now.
    pub chunks: Vec<Chunk>,
    /// First planned chunk that is not committed: the neighbour for [`trim_overlap`].
    pub next: Option<Chunk>,
    /// Start of the next window (everything before it is done).
    pub next_cursor: Millis,
    /// Set when `next` overlaps the last committed chunk (a forced hard split): the next
    /// window starts at `next`'s start and its first chunk keeps only segments from this cut
    /// on ([`trim_before`]), as [`trim_overlap`] does in batch.
    pub next_cut: Option<Millis>,
}

/// Plans the window `[window_start, available_ms)` of a growing track (see [`plan_chunks`])
/// and returns the chunks no later audio can change. `voiced_abs` are track-absolute.
///
/// `Open`: a chunk is closed once a non-overlapping chunk follows it and it ends at least
/// `guard_ms` before `available_ms`; the trailing chunk (or hard-split run) only when it is
/// at least `min_commit_ms` long and followed by `guard_ms` of silence; a hard-split run
/// over `force_ms` commits all but its last piece (see [`ClosedPlan::next_cut`]).
/// `Final`: everything; from `window_start == 0` this equals [`plan_chunks`].
pub fn plan_closed_chunks(
    voiced_abs: &[(Millis, Millis)],
    window_start: Millis,
    available_ms: Millis,
    mode: CloseMode,
    config: &ChunkConfig,
) -> Result<ClosedPlan> {
    let total = available_ms.saturating_sub(window_start);
    let (packed, padded) = plan_window(voiced_abs, window_start, total, config)?;
    let (count, guard) = match mode {
        CloseMode::Final => (padded.len(), 0),
        CloseMode::Open {
            guard_ms,
            min_commit_ms,
            force_ms,
        } => {
            let count = open_commit_count(
                &packed,
                &padded,
                total,
                guard_ms,
                min_commit_ms,
                force_ms,
                config.max_ms,
            );
            (count, guard_ms)
        }
    };
    let shift = |c: &Chunk| Chunk {
        start_ms: c.start_ms + window_start,
        end_ms: c.end_ms + window_start,
    };
    let chunks: Vec<Chunk> = padded[..count].iter().map(shift).collect();
    let next = padded.get(count).map(shift);
    let next_cursor = next.map_or_else(
        || {
            let done = chunks.last().map_or(0, |c| c.end_ms);
            window_start
                .max(available_ms.saturating_sub(guard))
                .max(done)
        },
        |n| n.start_ms,
    );
    let next_cut = chunks
        .last()
        .zip(next)
        .and_then(|(c, n)| overlap_cut(c, &n));
    Ok(ClosedPlan {
        chunks,
        next,
        next_cursor,
        next_cut,
    })
}

/// Packed and padded chunks of a window of `total` ms (window-relative).
fn plan_window(
    voiced_abs: &[(Millis, Millis)],
    window_start: Millis,
    total: Millis,
    config: &ChunkConfig,
) -> Result<(Vec<Chunk>, Vec<Chunk>)> {
    validate(config)?;
    let relative: Vec<(Millis, Millis)> = voiced_abs
        .iter()
        .map(|&(s, e)| {
            (
                s.saturating_sub(window_start),
                e.saturating_sub(window_start),
            )
        })
        .collect();
    let regions = normalize_regions(&relative, total, config.min_gap_ms);
    let packed = pack(&regions, config);
    let padded = pad(&packed, total, config);
    Ok((packed, padded))
}

/// Number of window chunks to commit in `Open` mode. A monologue over `force_ms` commits all
/// but its last hard-split piece. A trailing run is closed once it is long enough, or once the
/// track is `max_ms` past its start (batch packing could no longer add to it).
fn open_commit_count(
    packed: &[Chunk],
    padded: &[Chunk],
    total: Millis,
    guard_ms: Millis,
    min_commit_ms: Millis,
    force_ms: Millis,
    max_ms: Millis,
) -> usize {
    let overlaps = |i: usize| packed[i + 1].start_ms < packed[i].end_ms;
    let count = (0..packed.len().saturating_sub(1))
        .filter(|&i| !overlaps(i) && padded[i].end_ms.saturating_add(guard_ms) <= total)
        .map(|i| i + 1)
        .max()
        .unwrap_or(0);
    // the rest must be one run (a single chunk or hard-split pieces) to be committable
    let Some(last) = packed.len().checked_sub(1) else {
        return 0;
    };
    if (count..last).any(|i| !overlaps(i)) {
        return count;
    }
    let span = packed[last].end_ms - packed[count].start_ms;
    let settled = span >= min_commit_ms || total - packed[count].start_ms >= max_ms;
    if settled && total - packed[last].end_ms >= guard_ms {
        return last + 1;
    }
    if last > count && span > force_ms {
        return last;
    }
    count
}

#[cfg(test)]
#[path = "chunking_tests.rs"]
mod tests;
