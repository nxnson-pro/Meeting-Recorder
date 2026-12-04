//! Streaming resampling to 16 kHz mono using rubato's synchronous FFT resampler.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

use crate::{AudioError, Result, TARGET_SAMPLE_RATE};

/// Input frames per resampler call.
const CHUNK_FRAMES: usize = 1024;

/// Streaming resampler from any fixed input rate to 16 kHz, mono.
///
/// Feed arbitrary slice sizes with [`Resampler16k::process`]; call
/// [`Resampler16k::flush`] once at end of stream. The resampler's startup
/// delay is trimmed and the tail is flushed with silence, so the total output
/// length is `round(input_frames * 16000 / input_rate)` and lines up in time
/// with the input. Input at 16 kHz passes through untouched.
pub struct Resampler16k {
    input_rate: u32,
    inner: Option<Inner>,
}

struct Inner {
    fft: Fft<f32>,
    pending: Vec<f32>,
    out_buf: Vec<f32>,
    delay_left: usize,
    total_in: u64,
    total_out: u64,
}

impl Resampler16k {
    pub fn new(input_rate: u32) -> Result<Self> {
        if input_rate == 0 {
            return Err(AudioError::InvalidSampleRate(input_rate));
        }
        let inner = if input_rate == TARGET_SAMPLE_RATE {
            None
        } else {
            let fft = Fft::<f32>::new(
                input_rate as usize,
                TARGET_SAMPLE_RATE as usize,
                CHUNK_FRAMES,
                1,
                FixedSync::Input,
            )
            .map_err(|e| AudioError::Resample(e.to_string()))?;
            Some(Inner {
                pending: Vec::with_capacity(fft.input_frames_max() * 2),
                out_buf: vec![0.0; fft.output_frames_max()],
                delay_left: fft.output_delay(),
                fft,
                total_in: 0,
                total_out: 0,
            })
        };
        Ok(Self { input_rate, inner })
    }

    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    /// Resample `mono` and append any finished 16 kHz samples to `out`.
    pub fn process(&mut self, mono: &[f32], out: &mut Vec<f32>) -> Result<()> {
        match self.inner.as_mut() {
            None => {
                out.extend_from_slice(mono);
                Ok(())
            }
            Some(inner) => {
                inner.total_in += mono.len() as u64;
                inner.pending.extend_from_slice(mono);
                inner.drain_full_chunks(out, u64::MAX)
            }
        }
    }

    /// End of stream: emit everything still buffered (padding with silence).
    /// The resampler should not be fed afterwards.
    pub fn flush(&mut self, out: &mut Vec<f32>) -> Result<()> {
        let rate = self.input_rate as u64;
        let Some(inner) = self.inner.as_mut() else {
            return Ok(());
        };
        let target = TARGET_SAMPLE_RATE as u64;
        let expected = (inner.total_in * target + rate / 2) / rate;
        let chunk = inner.fft.input_frames_next();
        // Each padded chunk yields at least `per_chunk` frames; bound the loop.
        let per_chunk = (chunk as u64 * target / rate).saturating_sub(1).max(1);
        let missing = expected.saturating_sub(inner.total_out) + inner.delay_left as u64;
        let max_iters = missing / per_chunk + 4;
        for _ in 0..max_iters {
            if inner.total_out >= expected {
                break;
            }
            let pad = chunk - inner.pending.len() % chunk;
            inner.pending.resize(inner.pending.len() + pad, 0.0);
            inner.drain_full_chunks(out, expected)?;
        }
        inner.pending.clear();
        Ok(())
    }
}

impl Inner {
    /// Process every full chunk in `pending`, emitting at most `limit` total frames.
    fn drain_full_chunks(&mut self, out: &mut Vec<f32>, limit: u64) -> Result<()> {
        let mut pos = 0;
        loop {
            let need = self.fft.input_frames_next();
            if self.pending.len() - pos < need {
                break;
            }
            let input = InterleavedSlice::new(&self.pending[pos..pos + need], 1, need)
                .map_err(|e| AudioError::Resample(e.to_string()))?;
            let out_len = self.out_buf.len();
            let mut output = InterleavedSlice::new_mut(&mut self.out_buf, 1, out_len)
                .map_err(|e| AudioError::Resample(e.to_string()))?;
            let (used, produced) = self
                .fft
                .process_into_buffer(&input, &mut output, None)
                .map_err(|e| AudioError::Resample(e.to_string()))?;
            pos += used;
            let skip = self.delay_left.min(produced);
            self.delay_left -= skip;
            let room = limit.saturating_sub(self.total_out) as usize;
            let emit = &self.out_buf[skip..produced];
            let emit = &emit[..emit.len().min(room)];
            out.extend_from_slice(emit);
            self.total_out += emit.len() as u64;
        }
        self.pending.drain(..pos);
        Ok(())
    }
}
