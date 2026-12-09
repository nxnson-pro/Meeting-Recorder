//! Mic level: a quiet mic (laptop mic far away, low input volume) leaves the user's own
//! speech below what the VAD calls voice, so whole sentences are lost. The mic track is
//! boosted so its loud frames reach a speech level before VAD and whisper see it.
//!
//! A quiet mic also hears the meeting from the speakers, and whisper turns that echo and
//! the hiss between into sentences ("Thank you so much for joining us"). Someone talking
//! into the mic makes it stand out of its noise and, once raised to speech level like
//! above, louder than the meeting audio; mic segments without a single such moment are
//! dropped ([`own_voice_only`]). Only that clear case: a colleague in the room talking
//! over the call is quiet on the mic too, and must stay.

use std::path::Path;

use mr_core::transcript::Segment;

use crate::{read_wav_16k_mono, Result};

/// 100 ms frames at 16 kHz.
const FRAME: usize = 1_600;
/// Share of frames, loudest first, taken as the track's speech level (the user talks
/// in a small part of a meeting, so a high percentile is their voice, not the room).
const SPEECH_PERCENTILE: f64 = 0.99;
/// RMS the speech level is raised to (≈ −20 dBFS).
const TARGET_RMS: f32 = 0.1;
/// Most the mic is amplified (+18 dB): beyond that it is only noise being raised.
const MAX_GAIN: f32 = 8.0;
/// Gains below this are not worth applying.
const MIN_GAIN: f32 = 1.25;

/// Gain that brings the speech level of `pcm` up to [`TARGET_RMS`]; never below 1.
pub fn speech_gain(pcm: &[f32]) -> f32 {
    let mut levels: Vec<f32> = pcm
        .as_chunks::<FRAME>()
        .0
        .iter()
        .map(|f| (f.iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt())
        .collect();
    if levels.is_empty() {
        return 1.0;
    }
    levels.sort_by(f32::total_cmp);
    let at = ((levels.len() as f64 * SPEECH_PERCENTILE) as usize).min(levels.len() - 1);
    let speech = levels[at];
    if speech <= 0.0 {
        return 1.0;
    }
    (TARGET_RMS / speech).clamp(1.0, MAX_GAIN)
}

/// Raises a quiet mic recording to speech level (see [`speech_gain`]), clipping at ±1.
pub fn boost_quiet_speech(pcm: &mut [f32]) {
    let gain = speech_gain(pcm);
    if gain < MIN_GAIN {
        return;
    }
    for s in pcm.iter_mut() {
        *s = (*s * gain).clamp(-1.0, 1.0);
    }
}

/// Mic frames this far above the mic's noise floor are sound on the mic.
const ACTIVE_ABOVE_FLOOR_DB: f32 = 8.0;
/// Quantile of the mic's frame levels taken as its noise floor.
const FLOOR_QUANTILE: f64 = 0.2;
/// Level of a frame past the end of a track.
const SILENT_DB: f32 = -120.0;

/// Level (dBFS) of each 100 ms frame of a track.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameLevels(Vec<f32>);

impl FrameLevels {
    pub fn of(pcm: &[f32]) -> Self {
        Self(
            pcm.as_chunks::<FRAME>()
                .0
                .iter()
                .map(|f| {
                    let rms = (f.iter().map(|s| s * s).sum::<f32>() / FRAME as f32).sqrt();
                    20.0 * rms.max(1e-6).log10()
                })
                .collect(),
        )
    }

    /// Level at `ms` on the track (silent outside it).
    fn at(&self, ms: i64) -> f32 {
        usize::try_from(ms / 100)
            .ok()
            .and_then(|i| self.0.get(i).copied())
            .unwrap_or(SILENT_DB)
    }

    fn quantile(&self, q: f64) -> f32 {
        let mut sorted = self.0.clone();
        sorted.sort_by(f32::total_cmp);
        let at = ((sorted.len() as f64 * q) as usize).min(sorted.len().saturating_sub(1));
        sorted.get(at).copied().unwrap_or(SILENT_DB)
    }
}

/// Mic segments (placed with `mic_offset_ms`) in which someone talks into the mic: see the
/// module docs. `mic_levels` are the raw mic, `mic_gain_db` its [`speech_gain`] in dB;
/// `system` holds the meeting audio, placed with `system_offset_ms`.
pub fn keep_own_voice(
    mic: Vec<Segment>,
    mic_levels: &FrameLevels,
    mic_gain_db: f32,
    mic_offset_ms: i64,
    system: &FrameLevels,
    system_offset_ms: i64,
) -> Vec<Segment> {
    let floor = mic_levels.quantile(FLOOR_QUANTILE);
    mic.into_iter()
        .filter(|seg| {
            let end = (seg.end_ms as i64).max(seg.start_ms as i64 + 100);
            (seg.start_ms as i64..end).step_by(100).any(|t| {
                let m = mic_levels.at(t - mic_offset_ms);
                m > floor + ACTIVE_ABOVE_FLOOR_DB
                    && m + mic_gain_db > system.at(t - system_offset_ms)
            })
        })
        .collect()
}

/// [`keep_own_voice`] on the meeting's WAVs. Without a system track (in-person meeting,
/// no meeting audio) there is no echo to tell apart, and the mic segments are kept.
pub fn own_voice_only(
    mic: Vec<Segment>,
    mic_wav: &Path,
    mic_offset_ms: i64,
    system_wav: &Path,
    system_offset_ms: i64,
) -> Result<Vec<Segment>> {
    if mic.is_empty() || !mic_wav.exists() || !system_wav.exists() {
        return Ok(mic);
    }
    let (mic_levels, mic_gain_db) = {
        let pcm = read_wav_16k_mono(mic_wav)?;
        (FrameLevels::of(&pcm), 20.0 * speech_gain(&pcm).log10())
    };
    let system = FrameLevels::of(&read_wav_16k_mono(system_wav)?);
    Ok(keep_own_voice(
        mic,
        &mic_levels,
        mic_gain_db,
        mic_offset_ms,
        &system,
        system_offset_ms,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `secs` of a 440 Hz tone at `amp`, then `quiet_secs` of `noise` amplitude.
    fn track(amp: f32, secs: usize, noise: f32, quiet_secs: usize) -> Vec<f32> {
        let tone = (0..secs * 16_000).map(|i| amp * (i as f32 * 0.172).sin());
        let hiss = (0..quiet_secs * 16_000).map(|i| if i % 2 == 0 { noise } else { -noise });
        tone.chain(hiss).collect()
    }

    #[test]
    fn a_quiet_mic_is_raised_to_speech_level() {
        // speech at ≈ −40 dBFS for 10 s within 10 min of near silence
        let mut pcm = track(0.014, 10, 0.001, 590);
        boost_quiet_speech(&mut pcm);
        let peak = pcm[..16_000].iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((0.1..=0.15).contains(&peak), "{peak}");
    }

    #[test]
    fn the_boost_is_capped() {
        let mut pcm = track(0.001, 10, 0.0001, 10);
        boost_quiet_speech(&mut pcm);
        let peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((peak - 0.008).abs() < 0.001, "{peak}");
    }

    #[test]
    fn a_normal_mic_is_left_alone() {
        let original = track(0.3, 10, 0.01, 10);
        let mut pcm = original.clone();
        boost_quiet_speech(&mut pcm);
        assert_eq!(pcm, original);
    }

    #[test]
    fn silence_and_short_input_are_left_alone() {
        let mut zeros = vec![0.0; 32_000];
        boost_quiet_speech(&mut zeros);
        assert!(zeros.iter().all(|&s| s == 0.0));
        let mut short = vec![0.01; 100];
        boost_quiet_speech(&mut short);
        assert_eq!(short, vec![0.01; 100]);
    }

    use mr_core::transcript::Speaker;

    fn me(start_ms: u64, end_ms: u64, text: &str) -> Segment {
        Segment {
            speaker: Speaker::Me,
            start_ms,
            end_ms,
            text: text.into(),
        }
    }

    /// Levels from (frames, dB) runs.
    fn levels(runs: &[(usize, f32)]) -> FrameLevels {
        FrameLevels(runs.iter().flat_map(|&(n, db)| vec![db; n]).collect())
    }

    #[test]
    fn frame_levels_are_in_dbfs() {
        let lv = FrameLevels::of(&vec![0.1; FRAME * 2]);
        assert_eq!(lv.0.len(), 2);
        assert!((lv.0[0] + 20.0).abs() < 0.01, "{:?}", lv);
    }

    #[test]
    fn the_users_voice_is_kept_and_echo_or_hiss_is_dropped() {
        // mic: hiss at −50, the user at −38 (1–3 s), an echo at −44 (5–8 s)
        let mic = levels(&[
            (10, -50.0),
            (20, -38.0),
            (20, -50.0),
            (30, -44.0),
            (40, -50.0),
        ]);
        // meeting audio: quiet while the user talks, someone at −21 from 5 s
        let system = levels(&[(50, -70.0), (70, -21.0)]);
        let kept = keep_own_voice(
            vec![
                me(1_000, 3_000, "lời thật"),
                me(5_000, 8_000, "tiếng vọng"),
                me(9_000, 11_000, "Thank you so much for joining us today."),
            ],
            &mic,
            0.0,
            0,
            &system,
            0,
        );
        assert_eq!(kept, vec![me(1_000, 3_000, "lời thật")]);
    }

    #[test]
    fn a_short_reply_needs_one_own_frame() {
        let mic = levels(&[(10, -50.0), (2, -38.0), (10, -50.0)]);
        let system = levels(&[(22, -60.0)]);
        let kept = keep_own_voice(vec![me(1_000, 1_300, "Dạ")], &mic, 0.0, 0, &system, 0);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn talking_over_someone_counts_when_the_mic_is_louder() {
        let mic = levels(&[(10, -50.0), (20, -25.0), (10, -50.0)]);
        let system = levels(&[(40, -30.0)]);
        let kept = keep_own_voice(
            vec![me(1_000, 3_000, "chen ngang")],
            &mic,
            0.0,
            0,
            &system,
            0,
        );
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn offsets_line_the_tracks_up() {
        // the system track starts 1 s late: its loud part at track 0–2 s is meeting time 1–3 s
        let mic = levels(&[(10, -50.0), (20, -40.0), (10, -50.0)]);
        let system = levels(&[(20, -20.0), (20, -70.0)]);
        let seg = vec![me(1_000, 3_000, "tiếng vọng")];
        assert!(keep_own_voice(seg.clone(), &mic, 0.0, 0, &system, 1_000).is_empty());
        assert_eq!(keep_own_voice(seg, &mic, 0.0, 0, &system, 0).len(), 1);
    }

    #[test]
    fn without_a_system_track_the_mic_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mic = vec![me(0, 1_000, "họp trực tiếp")];
        let out = own_voice_only(
            mic.clone(),
            &dir.path().join("mic.wav"),
            0,
            &dir.path().join("system.wav"),
            0,
        )
        .unwrap();
        assert_eq!(out, mic);
    }

    #[test]
    fn a_quiet_mic_is_compared_at_speech_level() {
        // someone in the room at −40 on a quiet mic while the call plays at −30
        let mic = levels(&[(10, -60.0), (20, -40.0), (10, -60.0)]);
        let system = levels(&[(40, -30.0)]);
        let seg = vec![me(1_000, 3_000, "người cùng phòng")];
        assert!(keep_own_voice(seg.clone(), &mic, 0.0, 0, &system, 0).is_empty());
        assert_eq!(keep_own_voice(seg, &mic, 18.0, 0, &system, 0).len(), 1);
    }
}
