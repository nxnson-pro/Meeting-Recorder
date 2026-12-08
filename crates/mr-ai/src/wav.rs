use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use mr_core::clock::Millis;

use crate::{AiError, Result, SAMPLES_PER_MS};

/// Reads a 16 kHz mono WAV (16-bit PCM or 32-bit float) as f32 samples in [-1, 1].
/// A file whose header was never finalized should be fixed first with
/// `mr_audio::repair_wav_header`.
pub fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>> {
    let err = |reason: String| AiError::Audio {
        path: path.to_owned(),
        reason,
    };
    let mut reader = hound::WavReader::open(path).map_err(|e| err(e.to_string()))?;
    let spec = reader.spec();
    if spec.sample_rate != 16_000 || spec.channels != 1 {
        return Err(err(format!(
            "expected 16 kHz mono, got {} Hz × {} ch",
            spec.sample_rate, spec.channels
        )));
    }
    match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .map(|s| s.map(|v| f32::from(v) / 32_768.0))
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| err(e.to_string())),
        (hound::SampleFormat::Float, 32) => reader
            .samples::<f32>()
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| err(e.to_string())),
        (f, b) => Err(err(format!("unsupported sample format {f:?}/{b} bit"))),
    }
}

/// Audio available in a 16 kHz mono PCM16 WAV that may still be growing (see
/// [`read_wav_16k_mono_range`]).
pub fn wav_available_ms(path: &Path) -> Result<Millis> {
    let (_, data_start, len) = open_pcm16(path)?;
    Ok(frames(data_start, len) / SAMPLES_PER_MS as u64)
}

/// Reads `[from_ms, to_ms)` of a 16 kHz mono PCM16 WAV that may still be written: the
/// header's sizes are ignored, the audio is everything after the `data` chunk header up to
/// the file length (a trailing half sample is dropped). Clipped to what is on disk.
pub fn read_wav_16k_mono_range(path: &Path, from_ms: Millis, to_ms: Millis) -> Result<Vec<f32>> {
    let (mut file, data_start, len) = open_pcm16(path)?;
    let per_ms = SAMPLES_PER_MS as u64;
    let available = frames(data_start, len);
    let from = from_ms.saturating_mul(per_ms).min(available);
    let to = to_ms.saturating_mul(per_ms).clamp(from, available);
    let mut bytes = vec![0u8; ((to - from) * 2) as usize];
    file.seek(SeekFrom::Start(data_start + from * 2))
        .and_then(|_| file.read_exact(&mut bytes))
        .map_err(|e| audio_err(path, e.to_string()))?;
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| f32::from(i16::from_le_bytes(b)) / 32_768.0)
        .collect())
}

fn frames(data_start: u64, len: u64) -> u64 {
    len.saturating_sub(data_start) / 2
}

fn audio_err(path: &Path, reason: String) -> AiError {
    AiError::Audio {
        path: path.to_owned(),
        reason,
    }
}

/// Opens a 16 kHz mono PCM16 WAV and walks its chunks to the `data` chunk.
/// Returns the file, the offset of the first sample and the file length.
fn open_pcm16(path: &Path) -> Result<(File, u64, u64)> {
    let err = |reason: &str| audio_err(path, reason.to_owned());
    let mut file = File::open(path).map_err(|e| audio_err(path, e.to_string()))?;
    let len = file.metadata()?.len();
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff)
        .map_err(|_| err("not a WAV file"))?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err(err("not a WAV file"));
    }
    let mut pos = 12u64;
    let mut format_ok = None;
    loop {
        let mut header = [0u8; 8];
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut header)
            .map_err(|_| err("no data chunk"))?;
        let size = u64::from(u32::from_le_bytes([
            header[4], header[5], header[6], header[7],
        ]));
        match &header[0..4] {
            b"fmt " => {
                let mut fmt = vec![0u8; size.min(64) as usize];
                file.read_exact(&mut fmt)
                    .map_err(|_| err("truncated fmt chunk"))?;
                format_ok = Some(is_16k_mono_pcm16(&fmt));
            }
            b"data" => {
                return match format_ok {
                    Some(true) => Ok((file, pos + 8, len)),
                    Some(false) => Err(err("expected 16 kHz mono 16-bit PCM")),
                    None => Err(err("data before fmt chunk")),
                };
            }
            _ => {}
        }
        pos += 8 + size + (size & 1); // chunks are padded to an even size
    }
}

fn is_16k_mono_pcm16(fmt: &[u8]) -> bool {
    let u16_at = |i: usize| fmt.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let rate = fmt
        .get(4..8)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    // WAVE_FORMAT_EXTENSIBLE carries the real format in its sub-format GUID
    let tag = match u16_at(0) {
        Some(0xFFFE) => u16_at(24),
        t => t,
    };
    tag == Some(1) && u16_at(2) == Some(1) && rate == Some(16_000) && u16_at(14) == Some(16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV as a recorder leaves it mid-recording: header sizes `stale_size` (0 = never
    /// updated), an extra chunk before `data`, samples, then an odd trailing byte.
    fn growing(path: &Path, stale_size: u32, samples: &[i16]) {
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&stale_size.to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&16_000u32.to_le_bytes());
        b.extend_from_slice(&32_000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"LIST");
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(b"abc\0"); // odd size + pad byte
        b.extend_from_slice(b"data");
        b.extend_from_slice(&stale_size.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        b.push(0x7f); // half of a sample still being written
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn growing_wav_length_comes_from_the_file_size() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("g.wav");
        growing(&p, 0, &vec![0; 16 * 2_500 + 7]);
        assert_eq!(wav_available_ms(&p).unwrap(), 2_500);
        growing(&p, 100, &vec![0; 16 * 1_000]);
        assert_eq!(wav_available_ms(&p).unwrap(), 1_000);
        growing(&p, 0, &[]);
        assert_eq!(wav_available_ms(&p).unwrap(), 0);
    }

    #[test]
    fn range_read_ignores_stale_header_and_partial_sample() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("g.wav");
        // sample i of ms m = m (so the range is easy to check)
        let samples: Vec<i16> = (0..3_000).flat_map(|ms| [ms as i16; 16]).collect();
        growing(&p, 8, &samples);
        let r = read_wav_16k_mono_range(&p, 1_000, 1_002).unwrap();
        assert_eq!(r.len(), 32);
        assert_eq!(r[0], 1_000.0 / 32_768.0);
        assert_eq!(r[31], 1_001.0 / 32_768.0);
        // clipped to what is on disk
        assert_eq!(
            read_wav_16k_mono_range(&p, 2_990, 9_999).unwrap().len(),
            160
        );
        assert!(read_wav_16k_mono_range(&p, 5_000, 6_000)
            .unwrap()
            .is_empty());
        assert!(read_wav_16k_mono_range(&p, 20, 10).unwrap().is_empty());
    }

    #[test]
    fn range_read_matches_full_read_on_a_finalized_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.wav");
        let samples: Vec<i16> = (0..16 * 300).map(|i| (i % 1_000) as i16).collect();
        write(&p, 16_000, 1, &samples);
        assert_eq!(wav_available_ms(&p).unwrap(), 300);
        let full = read_wav_16k_mono(&p).unwrap();
        assert_eq!(read_wav_16k_mono_range(&p, 0, 300).unwrap(), full);
        assert_eq!(
            read_wav_16k_mono_range(&p, 100, 200).unwrap(),
            full[1_600..3_200]
        );
    }

    #[test]
    fn range_read_rejects_other_formats_and_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b.wav");
        write(&p, 48_000, 1, &[0; 10]);
        assert!(matches!(wav_available_ms(&p), Err(AiError::Audio { .. })));
        std::fs::write(&p, b"not a wav at all").unwrap();
        assert!(matches!(
            read_wav_16k_mono_range(&p, 0, 10),
            Err(AiError::Audio { .. })
        ));
        assert!(matches!(
            wav_available_ms(Path::new("/nonexistent/x.wav")),
            Err(AiError::Audio { .. })
        ));
    }

    fn write(path: &Path, rate: u32, channels: u16, samples: &[i16]) {
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for s in samples {
            w.write_sample(*s).unwrap();
        }
        w.finalize().unwrap();
    }

    #[test]
    fn reads_16k_mono_int16_scaled() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav");
        write(&p, 16_000, 1, &[0, 16_384, -32_768]);
        let s = read_wav_16k_mono(&p).unwrap();
        assert_eq!(s, vec![0.0, 0.5, -1.0]);
    }

    #[test]
    fn rejects_wrong_rate_or_channels() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b.wav");
        write(&p, 48_000, 1, &[0; 10]);
        assert!(matches!(read_wav_16k_mono(&p), Err(AiError::Audio { .. })));
        write(&p, 16_000, 2, &[0; 10]);
        assert!(matches!(read_wav_16k_mono(&p), Err(AiError::Audio { .. })));
    }

    #[test]
    fn missing_file_is_audio_error() {
        let r = read_wav_16k_mono(Path::new("/nonexistent/x.wav"));
        assert!(matches!(r, Err(AiError::Audio { .. })));
    }
}
