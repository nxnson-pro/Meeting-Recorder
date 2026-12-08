//! One recorded track: source -> ring -> worker -> 16 kHz mono WAV.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::{
    AudioError, AudioSource, CaptureReader, CaptureSink, Downmixer, Resampler16k, Result,
    StreamFormat, WavSink, TARGET_SAMPLE_RATE,
};

/// Ring capacity in interleaved f32 samples: 8 s of 48 kHz stereo (~3 MB).
pub const RING_CAPACITY_SAMPLES: usize = 48_000 * 2 * 8;

/// Rewrite the WAV header after this many 16 kHz frames (~5 s).
const FLUSH_INTERVAL_FRAMES: u64 = 5 * TARGET_SAMPLE_RATE as u64;

/// Worker sleep when the ring is empty.
const IDLE_SLEEP: Duration = Duration::from_millis(10);

/// Longest silence inserted when a source is swapped (guards against a bogus host time).
const MAX_SWAP_GAP_FRAMES: u64 = 10 * 60 * TARGET_SAMPLE_RATE as u64;

/// A new source's reader and format, handed to the worker by [`TrackRecorder::swap_source`].
type Swap = (CaptureReader, StreamFormat);

/// Result of a finished track.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackStats {
    pub source_name: String,
    pub path: PathBuf,
    /// Frames (= samples, mono) in the 16 kHz WAV.
    pub frames_written_16k: u64,
    /// Interleaved samples lost because the ring was full.
    pub dropped_samples: u64,
    /// Host time (ns) of the first captured frame, if the source reported one.
    pub first_host_time_ns: Option<u64>,
    pub source_format: StreamFormat,
}

impl TrackStats {
    pub fn duration_secs(&self) -> f64 {
        self.frames_written_16k as f64 / TARGET_SAMPLE_RATE as f64
    }
}

/// Records one [`AudioSource`] to a 16 kHz mono WAV on a worker thread.
///
/// Dropping a running `TrackRecorder` stops it and finalizes the file
/// (errors are ignored); call [`TrackRecorder::stop`] to observe them.
pub struct TrackRecorder {
    source: Box<dyn AudioSource>,
    name: String,
    path: PathBuf,
    format: StreamFormat,
    stop_flag: Arc<AtomicBool>,
    swaps: Sender<Swap>,
    worker: Option<JoinHandle<Result<WorkerOutput>>>,
    /// Host time (ns) of the track's first frame, published by the worker; 0 = not yet.
    first_host_time: Arc<AtomicU64>,
}

struct WorkerOutput {
    frames: u64,
    dropped: u64,
    first_host_time_ns: Option<u64>,
}

impl TrackRecorder {
    /// Start `source` and record it to `out_path` (created / truncated).
    pub fn start(mut source: Box<dyn AudioSource>, out_path: impl AsRef<Path>) -> Result<Self> {
        let path = out_path.as_ref().to_path_buf();
        // Create the file first so a bad path fails before capture starts.
        let wav = WavSink::create(&path)?;
        let (sink, reader) = CaptureSink::new(RING_CAPACITY_SAMPLES);
        let format = match source.start(sink) {
            Ok(f) => f,
            Err(e) => {
                drop(wav);
                return Err(discard(&path, e));
            }
        };
        let pipeline = match Pipeline::new(format, wav) {
            Ok(p) => p,
            Err(e) => {
                source.stop();
                return Err(discard(&path, e));
            }
        };
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);
        let (swaps, swap_rx) = channel::<Swap>();
        let name = source.name().to_string();
        let first_host_time = Arc::new(AtomicU64::new(0));
        let published = Arc::clone(&first_host_time);
        let spawned = std::thread::Builder::new()
            .name(format!("mr-audio-{name}"))
            .spawn(move || pipeline.run(reader, &swap_rx, &worker_stop, &published));
        let worker = match spawned {
            Ok(w) => w,
            Err(e) => {
                source.stop();
                return Err(discard(&path, e.into()));
            }
        };
        Ok(Self {
            source,
            name,
            path,
            format,
            stop_flag,
            swaps,
            worker: Some(worker),
            first_host_time,
        })
    }

    /// Shared host time (ns) of the first frame; 0 until the track has started.
    pub fn first_host_time_handle(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.first_host_time)
    }

    /// Replaces the source while recording continues into the same file, e.g. after the
    /// audio device changed. The new source is started first: on error the old one keeps
    /// running. Formats may differ. When both sources report host times, the gap between
    /// them is filled with silence so the track stays aligned with the other tracks.
    pub fn swap_source(&mut self, mut source: Box<dyn AudioSource>) -> Result<StreamFormat> {
        let (sink, reader) = CaptureSink::new(RING_CAPACITY_SAMPLES);
        let format = source.start(sink)?;
        if let Err(e) =
            Downmixer::new(format.channels).and_then(|_| Resampler16k::new(format.sample_rate))
        {
            source.stop();
            return Err(e);
        }
        // From here on the old source pushes nothing more, so the worker can drain it fully.
        self.source.stop();
        self.source = source;
        self.format = format;
        self.swaps
            .send((reader, format))
            .map_err(|_| AudioError::WorkerPanicked)?;
        Ok(format)
    }

    /// Format delivered by the source.
    pub fn format(&self) -> StreamFormat {
        self.format
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stop the source, drain the ring, flush the resampler and finalize the WAV.
    pub fn stop(mut self) -> Result<TrackStats> {
        let out = self.shutdown()?;
        Ok(TrackStats {
            source_name: self.name.clone(),
            path: self.path.clone(),
            frames_written_16k: out.frames,
            dropped_samples: out.dropped,
            first_host_time_ns: out.first_host_time_ns,
            source_format: self.format,
        })
    }

    fn shutdown(&mut self) -> Result<WorkerOutput> {
        // Source first: once it has stopped nothing more is pushed, so the
        // worker's final "ring empty" observation means fully drained.
        self.source.stop();
        self.stop_flag.store(true, Ordering::Release);
        match self.worker.take() {
            Some(handle) => handle.join().map_err(|_| AudioError::WorkerPanicked)?,
            None => Err(AudioError::WorkerPanicked),
        }
    }
}

impl Drop for TrackRecorder {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.shutdown();
        }
    }
}

/// Remove the (empty) output file of a track that failed to start.
fn discard(path: &Path, err: AudioError) -> AudioError {
    let _ = std::fs::remove_file(path);
    err
}

/// Worker-side processing chain.
struct Pipeline {
    downmixer: Downmixer,
    resampler: Resampler16k,
    wav: WavSink,
}

impl Pipeline {
    fn new(format: StreamFormat, wav: WavSink) -> Result<Self> {
        Ok(Self {
            downmixer: Downmixer::new(format.channels)?,
            resampler: Resampler16k::new(format.sample_rate)?,
            wav,
        })
    }

    fn run(
        mut self,
        mut reader: CaptureReader,
        swaps: &Receiver<Swap>,
        stop: &AtomicBool,
        published: &AtomicU64,
    ) -> Result<WorkerOutput> {
        let mut raw = Vec::with_capacity(RING_CAPACITY_SAMPLES);
        let mut mono = Vec::new();
        let mut out16 = Vec::new();
        let mut since_flush = 0u64;
        let mut frames = 0u64;
        let mut dropped = 0u64;
        // Host time of the first frame of the track (from the first source).
        let mut origin_ns: Option<u64> = None;
        // A swapped-in source still needs its gap filled once its first host time is known.
        let mut pad_pending = false;
        loop {
            // Read the flag before popping: if it was already set, an empty
            // pop below proves the ring is drained.
            let stopping = stop.load(Ordering::Acquire);
            if let Ok((next, format)) = swaps.try_recv() {
                // The old source was stopped before the swap was sent: drain it completely.
                loop {
                    raw.clear();
                    if reader.pop_into(&mut raw) == 0 {
                        break;
                    }
                    origin_ns = origin_ns.or(reader.first_host_time_ns());
                    frames += self.write_block(&raw, &mut mono, &mut out16, &mut since_flush)?;
                }
                out16.clear();
                self.resampler.flush(&mut out16)?;
                self.wav.write_samples(&out16)?;
                frames += out16.len() as u64;
                dropped += reader.dropped_samples();
                origin_ns = origin_ns.or(reader.first_host_time_ns());
                publish(published, origin_ns);
                self.downmixer = Downmixer::new(format.channels)?;
                self.resampler = Resampler16k::new(format.sample_rate)?;
                reader = next;
                pad_pending = true;
                continue;
            }
            raw.clear();
            if reader.pop_into(&mut raw) == 0 {
                if stopping {
                    break;
                }
                std::thread::sleep(IDLE_SLEEP);
                continue;
            }
            if pad_pending {
                pad_pending = false;
                let gap = gap_frames(origin_ns, reader.first_host_time_ns(), frames);
                self.write_silence(gap)?;
                frames += gap;
            }
            origin_ns = origin_ns.or(reader.first_host_time_ns());
            publish(published, origin_ns);
            frames += self.write_block(&raw, &mut mono, &mut out16, &mut since_flush)?;
        }
        out16.clear();
        self.resampler.flush(&mut out16)?;
        self.wav.write_samples(&out16)?;
        let frames = self.wav.finalize()?;
        Ok(WorkerOutput {
            frames,
            dropped: dropped + reader.dropped_samples(),
            first_host_time_ns: origin_ns.or(reader.first_host_time_ns()),
        })
    }

    /// Downmix + resample + write one block; returns 16 kHz frames written.
    fn write_block(
        &mut self,
        raw: &[f32],
        mono: &mut Vec<f32>,
        out16: &mut Vec<f32>,
        since_flush: &mut u64,
    ) -> Result<u64> {
        mono.clear();
        out16.clear();
        self.downmixer.process(raw, mono);
        self.resampler.process(mono, out16)?;
        self.wav.write_samples(out16)?;
        let n = out16.len() as u64;
        *since_flush += n;
        if *since_flush >= FLUSH_INTERVAL_FRAMES {
            self.wav.flush()?;
            *since_flush = 0;
        }
        Ok(n)
    }

    fn write_silence(&mut self, mut frames: u64) -> Result<()> {
        let zeros = [0.0f32; 4096];
        while frames > 0 {
            let n = frames.min(zeros.len() as u64) as usize;
            self.wav.write_samples(&zeros[..n])?;
            frames -= n as u64;
        }
        Ok(())
    }
}

/// Makes the track's first host time visible while recording (set once).
fn publish(published: &AtomicU64, origin_ns: Option<u64>) {
    if let Some(ns) = origin_ns.filter(|&ns| ns != 0) {
        let _ = published.compare_exchange(0, ns, Ordering::Release, Ordering::Relaxed);
    }
}

/// Silence (16 kHz frames) needed so that a source starting at host time `next_ns` lands at
/// its real position, given `written` frames since the track's `origin_ns`. 0 if unknown,
/// if the new source is not behind, or if the gap is implausible.
pub(crate) fn gap_frames(origin_ns: Option<u64>, next_ns: Option<u64>, written: u64) -> u64 {
    let (Some(origin), Some(next)) = (origin_ns, next_ns) else {
        return 0;
    };
    let Some(elapsed_ns) = next.checked_sub(origin) else {
        return 0;
    };
    let expected = (elapsed_ns as u128 * u128::from(TARGET_SAMPLE_RATE) / 1_000_000_000) as u64;
    let gap = expected.saturating_sub(written);
    if gap > MAX_SWAP_GAP_FRAMES {
        0
    } else {
        gap
    }
}
