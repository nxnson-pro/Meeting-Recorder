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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    if config.max_ms == 0 || config.overlap_ms >= config.max_ms {
        return Err(CoreError::InvalidConfig(
            "chunk max_ms must be > 0 and > overlap_ms",
        ));
    }
    let regions = normalize_regions(voiced, total_ms, config.min_gap_ms);
    let packed = pack(&regions, config);
    Ok(pad(&packed, total_ms, config))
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
            let mid = chunk
                .start_ms
                .saturating_add(s.start_ms)
                .saturating_add(s.end_ms.saturating_sub(s.start_ms) / 2);
            lower.is_none_or(|cut| mid >= cut) && upper.is_none_or(|cut| mid < cut)
        })
        .collect()
}

#[cfg(test)]
#[path = "chunking_tests.rs"]
mod tests;
