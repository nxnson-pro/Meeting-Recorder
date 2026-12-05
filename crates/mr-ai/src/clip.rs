//! A short stretch of the meeting audio (mic + system mixed) as WAV bytes, for playing a
//! transcript line again.

use std::io::Cursor;
use std::path::Path;

use crate::{AiError, Result};

/// Longest clip, in milliseconds.
pub const MAX_CLIP_MS: u64 = 120_000;
/// Audio played before the line starts, so its first word is not cut.
pub const PRE_ROLL_MS: u64 = 300;
const RATE: u32 = 16_000;
/// Times past this (48 h) are refused, which keeps the sample arithmetic far from overflow.
const MAX_MEETING_MS: u64 = 48 * 3_600_000;

/// Reads `count` samples from `from` (16 kHz mono); missing audio (before the start or past
/// the end) is silence. A missing file gives `None`.
fn read_range(path: &Path, from: i64, count: usize) -> Result<Option<Vec<f32>>> {
    if !path.exists() {
        return Ok(None);
    }
    let err = |reason: String| AiError::Audio {
        path: path.to_owned(),
        reason,
    };
    let mut reader = hound::WavReader::open(path).map_err(|e| err(e.to_string()))?;
    let spec = reader.spec();
    if spec.sample_rate != RATE || spec.channels != 1 {
        return Err(err("expected 16 kHz mono".into()));
    }
    let mut out = vec![0.0f32; count];
    let len = i64::from(reader.duration());
    let start = from.max(0);
    if start >= len || from + count as i64 <= 0 {
        return Ok(Some(out));
    }
    reader.seek(start as u32).map_err(|e| err(e.to_string()))?;
    let skip = (start - from) as usize;
    let take = (count - skip).min((len - start) as usize);
    let slot = &mut out[skip..skip + take];
    match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => {
            for (o, s) in slot.iter_mut().zip(reader.samples::<i16>()) {
                *o = f32::from(s.map_err(|e| err(e.to_string()))?) / 32_768.0;
            }
        }
        (hound::SampleFormat::Float, 32) => {
            for (o, s) in slot.iter_mut().zip(reader.samples::<f32>()) {
                *o = s.map_err(|e| err(e.to_string()))?;
            }
        }
        (f, b) => return Err(err(format!("unsupported sample format {f:?}/{b} bit"))),
    }
    Ok(Some(out))
}

/// WAV bytes of meeting time `start_ms..end_ms` (plus [`PRE_ROLL_MS`], capped to
/// [`MAX_CLIP_MS`]) from `mic.wav` and `system.wav` in `dir`; the system track is shifted
/// by `sync_offset_ms` like the transcript.
pub fn clip_wav(dir: &Path, sync_offset_ms: i64, start_ms: u64, end_ms: u64) -> Result<Vec<u8>> {
    if start_ms > MAX_MEETING_MS || sync_offset_ms.unsigned_abs() > MAX_MEETING_MS {
        return Err(AiError::Audio {
            path: dir.to_owned(),
            reason: "thời điểm không hợp lệ".into(),
        });
    }
    let end_ms = end_ms.min(MAX_MEETING_MS + MAX_CLIP_MS);
    let from_ms = start_ms.saturating_sub(PRE_ROLL_MS);
    let len_ms = end_ms
        .max(start_ms + 1000)
        .saturating_sub(from_ms)
        .min(MAX_CLIP_MS);
    let count = (len_ms * u64::from(RATE) / 1000) as usize;
    let from = (from_ms * u64::from(RATE) / 1000) as i64;
    let offset = sync_offset_ms * i64::from(RATE) / 1000;
    let mic = read_range(&dir.join("mic.wav"), from, count)?;
    let system = read_range(&dir.join("system.wav"), from - offset, count)?;
    let tracks: Vec<Vec<f32>> = [mic, system].into_iter().flatten().collect();
    if tracks.is_empty() {
        return Err(AiError::Audio {
            path: dir.to_owned(),
            reason: "không còn file ghi âm".into(),
        });
    }
    let mut out = Cursor::new(Vec::with_capacity(count * 2 + 44));
    {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w =
            hound::WavWriter::new(&mut out, spec).map_err(|e| AiError::Llm(e.to_string()))?;
        for i in 0..count {
            let mixed: f32 = tracks.iter().map(|t| t[i]).sum::<f32>();
            let v = (mixed.clamp(-1.0, 1.0) * 32_767.0) as i16;
            w.write_sample(v).map_err(|e| AiError::Llm(e.to_string()))?;
        }
        w.finalize().map_err(|e| AiError::Llm(e.to_string()))?;
    }
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, samples: &[i16]) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for s in samples {
            w.write_sample(*s).unwrap();
        }
        w.finalize().unwrap();
    }

    fn samples(wav: &[u8]) -> Vec<i16> {
        hound::WavReader::new(Cursor::new(wav))
            .unwrap()
            .samples::<i16>()
            .map(|s| s.unwrap())
            .collect()
    }

    #[test]
    fn mixes_tracks_with_offset_and_pads_with_silence() {
        let dir = tempfile::tempdir().unwrap();
        // 2 s of mic at 1000, system at 2000 recorded 1 s late (offset +1000 ms)
        write(&dir.path().join("mic.wav"), &vec![1000; 32_000]);
        write(&dir.path().join("system.wav"), &vec![2000; 32_000]);
        let out = samples(&clip_wav(dir.path(), 1000, 1500, 2500).unwrap());
        assert_eq!(out.len(), (1300 * 16) as usize); // 1.2..2.5 s
                                                     // at 1.2 s: mic + system (system file t = 0.2 s)
        assert!((2990..=3010).contains(&out[0]), "{}", out[0]);
        // past 2.0 s: mic has ended, system continues
        assert!(
            (1990..=2010).contains(&out[out.len() - 1]),
            "{}",
            out[out.len() - 1]
        );
    }

    #[test]
    fn long_ranges_are_capped_and_missing_audio_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("mic.wav"), &[0; 160]);
        let out = samples(&clip_wav(dir.path(), 0, 0, 10 * MAX_CLIP_MS).unwrap());
        assert_eq!(out.len() as u64, MAX_CLIP_MS * 16);
        assert!(clip_wav(dir.path(), 0, u64::MAX, u64::MAX).is_err());
        assert!(clip_wav(dir.path(), i64::MIN, 0, 1000).is_err());
        let empty = tempfile::tempdir().unwrap();
        assert!(clip_wav(empty.path(), 0, 0, 1000).is_err());
    }
}
