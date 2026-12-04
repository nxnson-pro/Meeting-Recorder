use crate::{AudioError, CaptureSink, StreamFormat};

/// A capture source (mic, system tap, mock). Implementations push interleaved
/// f32 frames into the provided [`CaptureSink`] from their own (real-time) thread.
pub trait AudioSource: Send {
    /// Start capturing. The stream format is only known once started.
    fn start(&mut self, sink: CaptureSink) -> Result<StreamFormat, AudioError>;
    /// Stop capturing. After this returns, the sink is no longer written to.
    fn stop(&mut self);
    /// Human-readable source name (e.g. "mic", "system").
    fn name(&self) -> &str;
}
