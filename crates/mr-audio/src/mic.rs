//! Microphone capture via cpal (default input device or one chosen by name), and on
//! Windows the WASAPI loopback of the default output device.
//!
//! Kept deliberately thin: everything testable lives behind [`CaptureSink`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::{AudioError, AudioSource, CaptureSink, StreamFormat};

/// Samples converted per `push_interleaved` call inside the cpal callback.
const SCRATCH_SAMPLES: usize = 4096;

/// Captures the microphone with the device's default input configuration.
pub struct MicSource {
    device_name: Option<String>,
    /// Record what the default output device plays (WASAPI loopback, Windows only).
    loopback: bool,
    stream: Option<cpal::Stream>,
    stream_errors: Arc<AtomicU64>,
}

impl MicSource {
    /// Use the system default input device.
    pub fn default_device() -> Self {
        Self {
            device_name: None,
            loopback: false,
            stream: None,
            stream_errors: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Use the input device whose name matches `name` (case-insensitive).
    pub fn with_device_name(name: impl Into<String>) -> Self {
        let mut mic = Self::default_device();
        mic.device_name = Some(name.into());
        mic
    }

    /// Everything the default output device plays (WASAPI loopback). Windows only: other
    /// hosts fail at `start`. Used as the Windows system-audio track.
    pub fn default_output_loopback() -> Self {
        let mut src = Self::default_device();
        src.loopback = true;
        src
    }

    /// Name of the current default input device (used to notice device switches).
    pub fn default_input_name() -> Option<String> {
        cpal::default_host()
            .default_input_device()
            .as_ref()
            .and_then(device_name)
    }

    /// Names of the available input devices.
    pub fn input_device_names() -> Result<Vec<String>, AudioError> {
        let host = cpal::default_host();
        let devices = host.input_devices().map_err(device_err)?;
        Ok(devices.filter_map(|d| device_name(&d)).collect())
    }

    /// Number of errors reported by the cpal stream so far.
    pub fn stream_errors(&self) -> u64 {
        self.stream_errors.load(Ordering::Relaxed)
    }

    fn find_device(&self) -> Result<cpal::Device, AudioError> {
        let host = cpal::default_host();
        if self.loopback {
            if !cfg!(target_os = "windows") {
                return Err(AudioError::Device(
                    "output loopback is only supported on Windows".into(),
                ));
            }
            return host
                .default_output_device()
                .ok_or_else(|| AudioError::Device("no default output device".into()));
        }
        match &self.device_name {
            None => host.default_input_device().ok_or(AudioError::NoInputDevice),
            Some(wanted) => host
                .input_devices()
                .map_err(device_err)?
                .find(|d| device_name(d).is_some_and(|n| n.eq_ignore_ascii_case(wanted)))
                .ok_or_else(|| AudioError::DeviceNotFound(wanted.clone())),
        }
    }
}

impl AudioSource for MicSource {
    fn start(&mut self, sink: CaptureSink) -> Result<StreamFormat, AudioError> {
        if self.stream.is_some() {
            return Err(AudioError::AlreadyStarted);
        }
        let device = self.find_device()?;
        let supported = if self.loopback {
            device.default_output_config().map_err(device_err)?
        } else {
            device.default_input_config().map_err(device_err)?
        };
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let format = StreamFormat {
            sample_rate: config.sample_rate,
            channels: config.channels,
        };
        let errors = Arc::clone(&self.stream_errors);
        let stream = match sample_format {
            SampleFormat::F32 => build::<f32>(&device, &config, sink, errors),
            SampleFormat::I16 => build::<i16>(&device, &config, sink, errors),
            SampleFormat::U16 => build::<u16>(&device, &config, sink, errors),
            SampleFormat::I32 => build::<i32>(&device, &config, sink, errors),
            other => Err(AudioError::UnsupportedSampleFormat(other.to_string())),
        }?;
        stream.play().map_err(device_err)?;
        self.stream = Some(stream);
        Ok(format)
    }

    fn stop(&mut self) {
        if let Some(stream) = self.stream.take() {
            let _ = stream.pause();
            // Dropping the stream stops the callback and drops the sink.
            drop(stream);
        }
    }

    fn name(&self) -> &str {
        if self.loopback {
            "system"
        } else {
            "mic"
        }
    }
}

impl Drop for MicSource {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut sink: CaptureSink,
    errors: Arc<AtomicU64>,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = (config.channels as usize).max(1);
    // Whole frames only, so each push stays frame-aligned.
    let chunk = (SCRATCH_SAMPLES / channels).max(1) * channels;
    // Allocated here, before the stream runs; never grows in the callback.
    let mut scratch = vec![0.0f32; chunk];
    let data_cb = move |data: &[T], info: &cpal::InputCallbackInfo| {
        let host_time = u64::try_from(info.timestamp().capture.as_nanos()).unwrap_or(0);
        for block in data.chunks(chunk) {
            let out = &mut scratch[..block.len()];
            for (o, s) in out.iter_mut().zip(block) {
                *o = f32::from_sample_(*s);
            }
            sink.push_interleaved(out, host_time);
        }
    };
    let err_cb = move |_e: cpal::Error| {
        errors.fetch_add(1, Ordering::Relaxed);
    };
    device
        .build_input_stream::<T, _, _>(*config, data_cb, err_cb, None)
        .map_err(device_err)
}

fn device_name(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|desc| desc.name().to_string())
}

fn device_err(e: impl std::fmt::Display) -> AudioError {
    AudioError::Device(e.to_string())
}
