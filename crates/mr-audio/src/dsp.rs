//! Channel downmixing.

use crate::{AudioError, Result};

/// Average interleaved frames down to mono. A trailing partial frame is ignored.
pub fn downmix_to_mono(interleaved: &[f32], channels: u16) -> Result<Vec<f32>> {
    let mut d = Downmixer::new(channels)?;
    let mut out = Vec::with_capacity(interleaved.len() / channels as usize);
    d.process(interleaved, &mut out);
    Ok(out)
}

/// Streaming downmixer that carries a partial frame over to the next call, so
/// callers can feed arbitrary slice boundaries.
#[derive(Debug)]
pub struct Downmixer {
    channels: u16,
    carry: Vec<f32>,
}

impl Downmixer {
    pub fn new(channels: u16) -> Result<Self> {
        if channels == 0 {
            return Err(AudioError::InvalidChannels(channels));
        }
        Ok(Self {
            channels,
            carry: Vec::with_capacity(channels as usize),
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Append one averaged sample per complete frame of `interleaved` to `out`.
    pub fn process(&mut self, interleaved: &[f32], out: &mut Vec<f32>) {
        let ch = self.channels as usize;
        let mut rest = interleaved;
        if !self.carry.is_empty() {
            let need = (ch - self.carry.len()).min(rest.len());
            self.carry.extend_from_slice(&rest[..need]);
            rest = &rest[need..];
            if self.carry.len() < ch {
                return;
            }
            out.push(average(&self.carry));
            self.carry.clear();
        }
        if ch == 1 {
            out.extend_from_slice(rest);
            return;
        }
        let mut frames = rest.chunks_exact(ch);
        out.extend(frames.by_ref().map(average));
        self.carry.extend_from_slice(frames.remainder());
    }
}

fn average(frame: &[f32]) -> f32 {
    frame.iter().sum::<f32>() / frame.len() as f32
}
