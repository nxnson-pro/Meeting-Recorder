//! One recorded track: source -> ring -> worker -> 16 kHz mono WAV.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
    worker: Option<JoinHandle<Result<WorkerOutput>>>,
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
        let name = source.name().to_string();
        let spawned = std::thread::Builder::new()
            .name(format!("mr-audio-{name}"))
            .spawn(move || pipeline.run(reader, &worker_stop));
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
            worker: Some(worker),
        })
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

    fn run(mut self, mut reader: CaptureReader, stop: &AtomicBool) -> Result<WorkerOutput> {
        let mut raw = Vec::with_capacity(RING_CAPACITY_SAMPLES);
        let mut mono = Vec::new();
        let mut out16 = Vec::new();
        let mut since_flush = 0u64;
        loop {
            // Read the flag before popping: if it was already set, an empty
            // pop below proves the ring is drained.
            let stopping = stop.load(Ordering::Acquire);
            raw.clear();
            if reader.pop_into(&mut raw) == 0 {
                if stopping {
                    break;
                }
                std::thread::sleep(IDLE_SLEEP);
                continue;
            }
            mono.clear();
            out16.clear();
            self.downmixer.process(&raw, &mut mono);
            self.resampler.process(&mono, &mut out16)?;
            self.wav.write_samples(&out16)?;
            since_flush += out16.len() as u64;
            if since_flush >= FLUSH_INTERVAL_FRAMES {
                self.wav.flush()?;
                since_flush = 0;
            }
        }
        out16.clear();
        self.resampler.flush(&mut out16)?;
        self.wav.write_samples(&out16)?;
        let frames = self.wav.finalize()?;
        Ok(WorkerOutput {
            frames,
            dropped: reader.dropped_samples(),
            first_host_time_ns: reader.first_host_time_ns(),
        })
    }
}
