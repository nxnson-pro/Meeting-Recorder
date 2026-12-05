//! `mr_audio::AudioSource` backed by a Core Audio process tap (Teams or whole system).

use mr_audio::{AudioError, AudioSource, CaptureSink, StreamFormat};

use super::ProcessTap;
use crate::TapMode;

/// System audio as an `AudioSource`: Teams only, or everything except this app.
pub struct SystemAudioSource {
    mode: TapMode,
    tap: Option<ProcessTap>,
}

impl SystemAudioSource {
    pub fn new(mode: TapMode) -> Self {
        Self { mode, tap: None }
    }

    pub fn mode(&self) -> TapMode {
        self.mode
    }
}

impl AudioSource for SystemAudioSource {
    fn start(&mut self, mut sink: CaptureSink) -> Result<StreamFormat, AudioError> {
        if self.tap.is_some() {
            return Err(AudioError::AlreadyStarted);
        }
        // The handler runs on the Core Audio IO thread; push_interleaved is lock- and alloc-free.
        let tap = ProcessTap::start(self.mode, move |samples, _channels, host_time_ns| {
            sink.push_interleaved(samples, host_time_ns);
        })
        .map_err(|e| AudioError::Device(e.to_string()))?;
        let format = tap.format();
        self.tap = Some(tap);
        Ok(StreamFormat {
            sample_rate: format.sample_rate,
            channels: format.channels,
        })
    }

    fn stop(&mut self) {
        // Dropping the tap stops it; no callbacks run afterwards.
        self.tap = None;
    }

    fn name(&self) -> &str {
        "system"
    }
}
