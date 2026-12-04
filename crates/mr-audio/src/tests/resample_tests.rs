use super::support::{estimate_freq, sine};
use crate::{AudioError, Resampler16k};

/// Feed `input` in uneven blocks to exercise the streaming path, then flush.
fn run_streaming(rate: u32, input: &[f32]) -> Vec<f32> {
    let mut r = Resampler16k::new(rate).expect("new resampler");
    let mut out = Vec::new();
    let blocks = [480usize, 1, 1000, 333, 4096];
    let mut pos = 0;
    let mut i = 0;
    while pos < input.len() {
        let n = blocks[i % blocks.len()].min(input.len() - pos);
        r.process(&input[pos..pos + n], &mut out).expect("process");
        pos += n;
        i += 1;
    }
    r.flush(&mut out).expect("flush");
    out
}

fn assert_resamples_1k_sine(rate: u32) {
    let secs = 2.0;
    let frames = (rate as f32 * secs) as usize;
    let input = sine(1000.0, rate, 1, frames, 0.5);
    let out = run_streaming(rate, &input);

    let expected_len = 16_000.0 * secs;
    let len_err = (out.len() as f32 - expected_len).abs() / expected_len;
    assert!(
        len_err <= 0.01,
        "rate {rate}: len {} vs {expected_len}",
        out.len()
    );

    // Skip edges (filter transients) when estimating the frequency.
    let core = &out[800..out.len() - 800];
    let f = estimate_freq(core, 16_000);
    assert!((f - 1000.0).abs() <= 10.0, "rate {rate}: estimated {f} Hz");

    // Amplitude is preserved in the steady state.
    let peak = core.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!((peak - 0.5).abs() < 0.05, "rate {rate}: peak {peak}");
}

#[test]
fn resamples_48k_to_16k() {
    assert_resamples_1k_sine(48_000);
}

#[test]
fn resamples_44_1k_to_16k() {
    assert_resamples_1k_sine(44_100);
}

#[test]
fn resamples_24k_to_16k() {
    assert_resamples_1k_sine(24_000);
}

#[test]
fn output_length_is_exact_after_flush() {
    for rate in [48_000u32, 44_100, 24_000] {
        let input = vec![0.0f32; 12_345];
        let out = run_streaming(rate, &input);
        let expected = (12_345u64 * 16_000).div_ceil(rate as u64) as usize;
        assert!(
            out.len().abs_diff(expected) <= 1,
            "rate {rate}: {} vs {expected}",
            out.len()
        );
    }
}

#[test]
fn passthrough_at_16k_is_exact() {
    let input = sine(440.0, 16_000, 1, 5_000, 0.7);
    let out = run_streaming(16_000, &input);
    assert_eq!(out, input);
}

#[test]
fn flush_on_empty_stream_produces_nothing() {
    let mut r = Resampler16k::new(48_000).expect("new");
    let mut out = Vec::new();
    r.flush(&mut out).expect("flush");
    assert!(out.is_empty());
}

#[test]
fn zero_rate_is_rejected() {
    assert!(matches!(
        Resampler16k::new(0),
        Err(AudioError::InvalidSampleRate(0))
    ));
}
