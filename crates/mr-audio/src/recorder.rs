//! Multi-track recording (e.g. mic + system) with sync offsets.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::{AudioError, AudioSource, Result, StreamFormat, TrackRecorder, TrackStats};

/// Result of [`Recorder::stop`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecorderStats {
    /// Per-track stats, in the order the tracks were given to [`Recorder::start`].
    pub tracks: Vec<TrackStats>,
    /// For each track: start of that track minus start of track 0, in ms
    /// (positive = started later). 0 when either host time is unknown.
    pub offsets_ms: Vec<i64>,
    /// `offsets_ms[1]` (track 1 relative to track 0), or 0 with < 2 tracks.
    pub sync_offset_ms: i64,
}

/// Records several sources together, one WAV per source.
pub struct Recorder {
    tracks: Vec<TrackRecorder>,
}

impl Recorder {
    /// Start every `(source, output path)` pair. If one fails, the tracks
    /// already started are stopped (their files finalized) and the error is returned.
    pub fn start(tracks: Vec<(Box<dyn AudioSource>, PathBuf)>) -> Result<Self> {
        if tracks.is_empty() {
            return Err(AudioError::NoTracks);
        }
        let mut started = Vec::with_capacity(tracks.len());
        for (source, path) in tracks {
            match TrackRecorder::start(source, &path) {
                Ok(t) => started.push(t),
                Err(e) => {
                    for t in started {
                        let _ = t.stop();
                    }
                    return Err(e);
                }
            }
        }
        Ok(Self { tracks: started })
    }

    /// Replaces the source of track `index` (see [`TrackRecorder::swap_source`]).
    pub fn swap_track(
        &mut self,
        index: usize,
        source: Box<dyn AudioSource>,
    ) -> Result<StreamFormat> {
        let track = self.tracks.get_mut(index).ok_or(AudioError::NoTracks)?;
        track.swap_source(source)
    }

    /// Sync offset as [`Recorder::stop`] will compute it, available while recording: `Some`
    /// once every track has delivered its first frame with a host time.
    pub fn live_sync_offset_ms(&self) -> Option<i64> {
        self.sync_probe().live_sync_offset_ms()
    }

    /// A handle that reads [`Recorder::live_sync_offset_ms`] from another thread.
    pub fn sync_probe(&self) -> SyncProbe {
        SyncProbe {
            first_host_times: self
                .tracks
                .iter()
                .map(TrackRecorder::first_host_time_handle)
                .collect(),
        }
    }

    /// Formats delivered by each source, in track order.
    pub fn formats(&self) -> Vec<StreamFormat> {
        self.tracks.iter().map(TrackRecorder::format).collect()
    }

    /// Stop all tracks (each is drained and finalized). Returns the first
    /// error encountered, after every track has been stopped.
    pub fn stop(self) -> Result<RecorderStats> {
        let results: Vec<Result<TrackStats>> =
            self.tracks.into_iter().map(TrackRecorder::stop).collect();
        let tracks = results.into_iter().collect::<Result<Vec<_>>>()?;
        let reference = tracks.first().and_then(|t| t.first_host_time_ns);
        let offsets_ms: Vec<i64> = tracks
            .iter()
            .map(|t| host_time_offset_ms(reference, t.first_host_time_ns))
            .collect();
        let sync_offset_ms = offsets_ms.get(1).copied().unwrap_or(0);
        Ok(RecorderStats {
            tracks,
            offsets_ms,
            sync_offset_ms,
        })
    }
}

/// Reads the tracks' first host times while recording (see [`Recorder::sync_probe`]).
#[derive(Debug, Clone)]
pub struct SyncProbe {
    first_host_times: Vec<Arc<AtomicU64>>,
}

impl SyncProbe {
    /// Track 1 relative to track 0 in ms (0 with a single track); `None` until every track
    /// has started.
    pub fn live_sync_offset_ms(&self) -> Option<i64> {
        let times: Vec<u64> = self
            .first_host_times
            .iter()
            .map(|t| t.load(Ordering::Acquire))
            .collect();
        if times.is_empty() || times.contains(&0) {
            return None;
        }
        Some(match times.get(1) {
            Some(&other) => host_time_offset_ms(Some(times[0]), Some(other)),
            None => 0,
        })
    }
}

/// `other - reference` in milliseconds (rounded half away from zero);
/// 0 if either host time is unknown.
pub fn host_time_offset_ms(reference: Option<u64>, other: Option<u64>) -> i64 {
    match (reference, other) {
        (Some(a), Some(b)) => {
            let diff_ns = b as i128 - a as i128;
            let half = if diff_ns >= 0 { 500_000 } else { -500_000 };
            ((diff_ns + half) / 1_000_000) as i64
        }
        _ => 0,
    }
}
