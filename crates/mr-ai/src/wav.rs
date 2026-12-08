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

/// How much of a PCM16 WAV counts as audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavState {
    /// Still being written: the header's sizes are stale, everything after the `data` chunk
    /// header up to the file length is audio.
    Growing,
    /// Complete: the declared `data` size when it is consistent (> 0 and within the file),
    /// else the file length (a header that was never finalized).
    Finished,
}

/// Audio available in a 16 kHz mono PCM16 WAV (see [`read_wav_16k_mono_range`]).
pub fn wav_available_ms(path: &Path, state: WavState) -> Result<Millis> {
    let data = open_pcm16(path)?;
    Ok(data.frames(state) / SAMPLES_PER_MS as u64)
}

/// True if `path` is a 16 kHz mono PCM16 WAV (what the range reader handles).
pub fn is_16k_mono_pcm16_wav(path: &Path) -> bool {
    open_pcm16(path).is_ok()
}

/// Samples decoded per read, so a long range never holds all its bytes and floats at once.
const BLOCK_FRAMES: u64 = 64 * 1024;

/// Reads `[from_ms, to_ms)` of a 16 kHz mono PCM16 WAV that may still be written (a trailing
/// half sample is dropped). Clipped to the audio `state` allows.
pub fn read_wav_16k_mono_range(
    path: &Path,
    from_ms: Millis,
    to_ms: Millis,
    state: WavState,
) -> Result<Vec<f32>> {
    let mut data = open_pcm16(path)?;
    let per_ms = SAMPLES_PER_MS as u64;
    let available = data.frames(state);
    let from = from_ms.saturating_mul(per_ms).min(available);
    let to = to_ms.saturating_mul(per_ms).clamp(from, available);
    let mut out = Vec::with_capacity((to - from) as usize);
    let mut bytes = vec![0u8; (BLOCK_FRAMES.min(to - from) * 2) as usize];
    data.file
        .seek(SeekFrom::Start(data.start + from * 2))
        .map_err(|e| audio_err(path, e.to_string()))?;
    let mut at = from;
    while at < to {
        let n = BLOCK_FRAMES.min(to - at) as usize;
        data.file
            .read_exact(&mut bytes[..n * 2])
            .map_err(|e| audio_err(path, e.to_string()))?;
        let block = bytes[..n * 2].as_chunks::<2>().0;
        out.extend(
            block
                .iter()
                .map(|&b| f32::from(i16::from_le_bytes(b)) / 32_768.0),
        );
        at += n as u64;
    }
    Ok(out)
}

fn audio_err(path: &Path, reason: String) -> AiError {
    AiError::Audio {
        path: path.to_owned(),
        reason,
    }
}

/// An open PCM16 WAV positioned anywhere; `start` is the offset of the first sample.
struct Pcm16 {
    file: File,
    start: u64,
    /// Size the `data` chunk header declares.
    declared: u64,
    file_len: u64,
}

impl Pcm16 {
    fn frames(&self, state: WavState) -> u64 {
        let on_disk = self.file_len.saturating_sub(self.start);
        let consistent = self.declared > 0 && self.declared <= on_disk;
        let bytes = match state {
            WavState::Finished if consistent => self.declared,
            _ => on_disk,
        };
        bytes / 2
    }
}

/// Opens a 16 kHz mono PCM16 WAV and walks its chunks to the `data` chunk.
fn open_pcm16(path: &Path) -> Result<Pcm16> {
    let err = |reason: &str| audio_err(path, reason.to_owned());
    let mut file = File::open(path).map_err(|e| audio_err(path, e.to_string()))?;
    let file_len = file.metadata()?.len();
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
                    Some(true) => Ok(Pcm16 {
                        file,
                        start: pos + 8,
                        declared: size,
                        file_len,
                    }),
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
        assert_eq!(wav_available_ms(&p, WavState::Growing).unwrap(), 2_500);
        growing(&p, 100, &vec![0; 16 * 1_000]);
        assert_eq!(wav_available_ms(&p, WavState::Growing).unwrap(), 1_000);
        growing(&p, 0, &[]);
        assert_eq!(wav_available_ms(&p, WavState::Growing).unwrap(), 0);
    }

    #[test]
    fn range_read_ignores_stale_header_and_partial_sample() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("g.wav");
        // sample i of ms m = m (so the range is easy to check)
        let samples: Vec<i16> = (0..3_000).flat_map(|ms| [ms as i16; 16]).collect();
        growing(&p, 8, &samples);
        let r = read_wav_16k_mono_range(&p, 1_000, 1_002, WavState::Growing).unwrap();
        assert_eq!(r.len(), 32);
        assert_eq!(r[0], 1_000.0 / 32_768.0);
        assert_eq!(r[31], 1_001.0 / 32_768.0);
        // clipped to what is on disk
        assert_eq!(
            read_wav_16k_mono_range(&p, 2_990, 9_999, WavState::Growing)
                .unwrap()
                .len(),
            160
        );
        assert!(read_wav_16k_mono_range(&p, 5_000, 6_000, WavState::Growing)
            .unwrap()
            .is_empty());
        assert!(read_wav_16k_mono_range(&p, 20, 10, WavState::Growing)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn range_read_matches_full_read_on_a_finalized_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.wav");
        let samples: Vec<i16> = (0..16 * 300).map(|i| (i % 1_000) as i16).collect();
        write(&p, 16_000, 1, &samples);
        assert_eq!(wav_available_ms(&p, WavState::Growing).unwrap(), 300);
        let full = read_wav_16k_mono(&p).unwrap();
        assert_eq!(
            read_wav_16k_mono_range(&p, 0, 300, WavState::Growing).unwrap(),
            full
        );
        assert_eq!(
            read_wav_16k_mono_range(&p, 100, 200, WavState::Growing).unwrap(),
            full[1_600..3_200]
        );
    }

    #[test]
    fn range_read_rejects_other_formats_and_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b.wav");
        write(&p, 48_000, 1, &[0; 10]);
        assert!(matches!(
            wav_available_ms(&p, WavState::Growing),
            Err(AiError::Audio { .. })
        ));
        std::fs::write(&p, b"not a wav at all").unwrap();
        assert!(matches!(
            read_wav_16k_mono_range(&p, 0, 10, WavState::Growing),
            Err(AiError::Audio { .. })
        ));
        assert!(matches!(
            wav_available_ms(Path::new("/nonexistent/x.wav"), WavState::Growing),
            Err(AiError::Audio { .. })
        ));
    }

    #[test]
    fn finished_file_uses_the_declared_data_size() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.wav");
        write(&p, 16_000, 1, &vec![1_000; 16 * 300]);
        // a chunk after the audio (some tools append metadata)
        let mut bytes = std::fs::read(&p).unwrap();
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&3_200u32.to_le_bytes());
        bytes.extend_from_slice(&[0x55; 3_200]);
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(wav_available_ms(&p, WavState::Finished).unwrap(), 300);
        let all = read_wav_16k_mono_range(&p, 0, 9_999, WavState::Finished).unwrap();
        assert_eq!(all.len(), 16 * 300);
        assert!(all.iter().all(|&s| s == 1_000.0 / 32_768.0));
        // while recording the header is stale: the file length counts
        assert_eq!(wav_available_ms(&p, WavState::Growing).unwrap(), 400);
    }

    #[test]
    fn finished_file_with_an_inconsistent_header_uses_the_file_length() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("g.wav");
        // never finalized (sizes 0)
        growing(&p, 0, &vec![0; 16 * 1_000]);
        assert_eq!(wav_available_ms(&p, WavState::Finished).unwrap(), 1_000);
        // declared size past the end of the file
        growing(&p, 1_000_000, &vec![0; 16 * 1_000]);
        assert_eq!(wav_available_ms(&p, WavState::Finished).unwrap(), 1_000);
    }

    #[test]
    fn pcm16_check_tells_which_files_the_range_reader_handles() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav");
        write(&p, 16_000, 1, &[0; 10]);
        assert!(is_16k_mono_pcm16_wav(&p));
        write(&p, 16_000, 2, &[0; 10]);
        assert!(!is_16k_mono_pcm16_wav(&p));
        assert!(!is_16k_mono_pcm16_wav(&dir.path().join("missing.wav")));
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
