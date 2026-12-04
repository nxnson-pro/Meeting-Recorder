/// Sample rate of every file written by this crate (whisper input).
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Format of the interleaved f32 stream delivered by an [`crate::AudioSource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StreamFormat {
    pub sample_rate: u32,
    pub channels: u16,
}
