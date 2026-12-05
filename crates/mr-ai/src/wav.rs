use std::path::Path;

use crate::{AiError, Result};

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

#[cfg(test)]
mod tests {
    use super::*;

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
