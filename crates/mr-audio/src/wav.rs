//! 16 kHz mono PCM16 WAV writing and crash recovery.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::{AudioError, Result, TARGET_SAMPLE_RATE};

/// 16 kHz mono 16-bit PCM WAV writer (whisper input format).
///
/// Samples are clamped to [-1, 1] (NaN becomes 0) and scaled by 32767.
/// [`WavSink::flush`] rewrites the header so the file is readable even if the
/// process dies before [`WavSink::finalize`].
pub struct WavSink {
    writer: hound::WavWriter<BufWriter<File>>,
    frames: u64,
}

/// Outcome of [`repair_wav_header`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairReport {
    /// True when the file was modified.
    pub repaired: bool,
    pub old_riff_size: u32,
    pub new_riff_size: u32,
    pub old_data_size: u32,
    pub new_data_size: u32,
    /// Trailing bytes removed because they did not form a whole frame.
    pub truncated_bytes: u64,
}

impl WavSink {
    pub fn create(path: impl AsRef<Path>) -> Result<Self> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: TARGET_SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let writer = hound::WavWriter::create(path, spec)?;
        Ok(Self { writer, frames: 0 })
    }

    /// Append 16 kHz mono samples.
    pub fn write_samples(&mut self, mono_16k: &[f32]) -> Result<()> {
        for &s in mono_16k {
            self.writer.write_sample(f32_to_i16(s))?;
        }
        self.frames += mono_16k.len() as u64;
        Ok(())
    }

    pub fn frames_written(&self) -> u64 {
        self.frames
    }

    /// Flush buffered samples and update the header sizes on disk.
    pub fn flush(&mut self) -> Result<()> {
        self.writer.flush()?;
        Ok(())
    }

    /// Write the final header and close the file; returns frames written.
    pub fn finalize(self) -> Result<u64> {
        self.writer.finalize()?;
        Ok(self.frames)
    }
}

fn f32_to_i16(s: f32) -> i16 {
    if s.is_nan() {
        return 0;
    }
    (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
}

/// Fix the RIFF and `data` chunk sizes of a WAV whose header was never
/// finalized (e.g. after a crash), based on the actual file length.
///
/// Assumes `data` is the last chunk (true for files written by [`WavSink`]).
/// A file whose sizes are already consistent is left untouched. A trailing
/// partial frame is truncated. Non-WAV input is rejected with
/// [`AudioError::NotWav`].
pub fn repair_wav_header(path: impl AsRef<Path>) -> Result<RepairReport> {
    let mut f = OpenOptions::new().read(true).write(true).open(path)?;
    let file_len = f.metadata()?.len();
    let mut head = [0u8; 12];
    f.read_exact(&mut head)
        .map_err(|_| AudioError::NotWav("file shorter than RIFF header".into()))?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return Err(AudioError::NotWav("missing RIFF/WAVE signature".into()));
    }
    let old_riff_size = le_u32(&head[4..8]);
    let layout = scan_chunks(&mut f, file_len)?;

    let available = file_len - layout.data_start;
    let usable = available - available % layout.block_align;
    let declared = layout.old_data_size as u64;
    // A zero data size with trailing bytes is the classic "never finalized" case.
    let consistent = old_riff_size as u64 + 8 == file_len
        && declared <= available
        && (declared != 0 || available == 0);
    if consistent {
        return Ok(RepairReport {
            repaired: false,
            old_riff_size,
            new_riff_size: old_riff_size,
            old_data_size: layout.old_data_size,
            new_data_size: layout.old_data_size,
            truncated_bytes: 0,
        });
    }

    let new_data_size =
        u32::try_from(usable).map_err(|_| AudioError::NotWav("data larger than 4 GiB".into()))?;
    let new_len = layout.data_start + usable;
    let new_riff_size = u32::try_from(new_len - 8)
        .map_err(|_| AudioError::NotWav("file larger than 4 GiB".into()))?;
    if new_len < file_len {
        f.set_len(new_len)?;
    }
    f.seek(SeekFrom::Start(4))?;
    f.write_all(&new_riff_size.to_le_bytes())?;
    f.seek(SeekFrom::Start(layout.data_start - 4))?;
    f.write_all(&new_data_size.to_le_bytes())?;
    f.sync_all()?;
    Ok(RepairReport {
        repaired: true,
        old_riff_size,
        new_riff_size,
        old_data_size: layout.old_data_size,
        new_data_size,
        truncated_bytes: file_len - new_len,
    })
}

struct Layout {
    /// Offset of the first sample byte.
    data_start: u64,
    old_data_size: u32,
    block_align: u64,
}

/// Walk the chunk list after the RIFF header until the `data` chunk.
fn scan_chunks(f: &mut File, file_len: u64) -> Result<Layout> {
    let mut pos = 12u64;
    let mut block_align = None;
    loop {
        if pos + 8 > file_len {
            return Err(AudioError::NotWav("no data chunk".into()));
        }
        f.seek(SeekFrom::Start(pos))?;
        let mut hdr = [0u8; 8];
        f.read_exact(&mut hdr)?;
        let size = le_u32(&hdr[4..8]);
        let body = pos + 8;
        match &hdr[0..4] {
            b"data" => {
                let block_align = block_align
                    .ok_or_else(|| AudioError::NotWav("data chunk before fmt chunk".into()))?;
                return Ok(Layout {
                    data_start: body,
                    old_data_size: size,
                    block_align,
                });
            }
            b"fmt " => {
                if size < 16 || body + 16 > file_len {
                    return Err(AudioError::NotWav("truncated fmt chunk".into()));
                }
                let mut fmt = [0u8; 16];
                f.read_exact(&mut fmt)?;
                let align = u16::from_le_bytes([fmt[12], fmt[13]]);
                if align == 0 {
                    return Err(AudioError::NotWav("block align is zero".into()));
                }
                block_align = Some(align as u64);
            }
            _ => {}
        }
        // Chunks are padded to an even size.
        pos = body + size as u64 + (size as u64 & 1);
    }
}

fn le_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
