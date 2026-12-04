//! Synthetic sine source for tests and for other crates (`mock` feature).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::{AudioError, AudioSource, CaptureSink, StreamFormat};

/// Generates a sine (same signal on every channel) from its own thread and
/// pushes it into the [`CaptureSink`] in 10 ms blocks, like a device callback.
///
/// By default it is paced in real time; `.paced(false)` generates as fast as
/// possible (useful for tests). With `.with_host_time_start(t)` each block
/// carries `t + elapsed_ns` as its host time; otherwise host time is 0.
pub struct MockAudioSource {
    name: String,
    freq_hz: f32,
    format: StreamFormat,
    duration: Duration,
    host_time_start_ns: u64,
    paced: bool,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

struct Generator {
    freq_hz: f32,
    format: StreamFormat,
    total_frames: u64,
    host_time_start_ns: u64,
    paced: bool,
}

impl MockAudioSource {
    pub fn new(
        name: impl Into<String>,
        freq_hz: f32,
        sample_rate: u32,
        channels: u16,
        duration: Duration,
    ) -> Self {
        Self {
            name: name.into(),
            freq_hz,
            format: StreamFormat {
                sample_rate,
                channels,
            },
            duration,
            host_time_start_ns: 0,
            paced: true,
            stop: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicBool::new(false)),
            thread: None,
        }
    }

    /// Host time (ns) of the first frame; 0 means "unknown".
    pub fn with_host_time_start(mut self, ns: u64) -> Self {
        self.host_time_start_ns = ns;
        self
    }

    /// Real-time pacing (default `true`).
    pub fn paced(mut self, paced: bool) -> Self {
        self.paced = paced;
        self
    }

    /// Becomes `true` once every frame has been pushed (or the mock was stopped).
    pub fn done_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.done)
    }

    /// Number of frames the mock will generate in total.
    pub fn total_frames(&self) -> u64 {
        (self.duration.as_secs_f64() * self.format.sample_rate as f64).round() as u64
    }
}

impl AudioSource for MockAudioSource {
    fn start(&mut self, mut sink: CaptureSink) -> Result<StreamFormat, AudioError> {
        if self.thread.is_some() {
            return Err(AudioError::AlreadyStarted);
        }
        if self.format.channels == 0 {
            return Err(AudioError::InvalidChannels(0));
        }
        if self.format.sample_rate == 0 {
            return Err(AudioError::InvalidSampleRate(0));
        }
        let gen = Generator {
            freq_hz: self.freq_hz,
            format: self.format,
            total_frames: self.total_frames(),
            host_time_start_ns: self.host_time_start_ns,
            paced: self.paced,
        };
        let stop = Arc::clone(&self.stop);
        let done = Arc::clone(&self.done);
        let handle = std::thread::Builder::new()
            .name(format!("mock-{}", self.name))
            .spawn(move || {
                gen.run(&mut sink, &stop);
                done.store(true, Ordering::Release);
            })?;
        self.thread = Some(handle);
        Ok(self.format)
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for MockAudioSource {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Generator {
    fn run(&self, sink: &mut CaptureSink, stop: &AtomicBool) {
        let rate = self.format.sample_rate as u64;
        let ch = self.format.channels as usize;
        let block_frames = (rate / 100).max(1);
        let mut block = Vec::with_capacity(block_frames as usize * ch);
        let step = 2.0 * std::f64::consts::PI * self.freq_hz as f64 / rate as f64;
        let started = Instant::now();
        let mut frame = 0u64;
        while frame < self.total_frames && !stop.load(Ordering::Acquire) {
            let n = block_frames.min(self.total_frames - frame);
            block.clear();
            for i in frame..frame + n {
                let s = (0.5 * (step * i as f64).sin()) as f32;
                block.extend(std::iter::repeat_n(s, ch));
            }
            let host_time = match self.host_time_start_ns {
                0 => 0,
                t => t + frame * 1_000_000_000 / rate,
            };
            sink.push_interleaved(&block, host_time);
            frame += n;
            if self.paced {
                let due = Duration::from_nanos(frame * 1_000_000_000 / rate);
                if let Some(wait) = due.checked_sub(started.elapsed()) {
                    std::thread::sleep(wait);
                }
            }
        }
    }
}
