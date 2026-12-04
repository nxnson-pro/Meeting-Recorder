//! Shared helpers for tests.

/// Interleaved sine, identical on every channel.
pub fn sine(freq: f32, rate: u32, channels: u16, frames: usize, amp: f32) -> Vec<f32> {
    let mut v = Vec::with_capacity(frames * channels as usize);
    for i in 0..frames {
        let s = amp * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin();
        for _ in 0..channels {
            v.push(s);
        }
    }
    v
}

/// Number of sign changes (negative -> non-negative) in a mono signal.
pub fn rising_zero_crossings(x: &[f32]) -> usize {
    x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
}

/// Estimated frequency of a mono signal from its rising zero crossings.
pub fn estimate_freq(x: &[f32], rate: u32) -> f32 {
    rising_zero_crossings(x) as f32 / (x.len() as f32 / rate as f32)
}

pub fn read_wav(path: &std::path::Path) -> (hound::WavSpec, Vec<i16>) {
    let mut r = hound::WavReader::open(path).expect("open wav");
    let spec = r.spec();
    let samples = r.samples::<i16>().map(|s| s.expect("sample")).collect();
    (spec, samples)
}

/// Poll `cond` every 5 ms until it is true or `timeout` elapses.
pub fn wait_for(timeout: std::time::Duration, mut cond: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if cond() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    cond()
}
