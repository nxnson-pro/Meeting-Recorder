//! Lock-free hand-off between a real-time capture callback and the worker.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rtrb::{Consumer, Producer, RingBuffer};

/// Real-time side of a capture ring buffer, handed to an [`crate::AudioSource`].
///
/// # Real-time guarantees
/// [`CaptureSink::push_interleaved`] performs no allocation, takes no locks and
/// never blocks: it is a bounded copy into an `rtrb` SPSC ring plus a few
/// atomic operations (verified by `tests/no_alloc.rs`).
///
/// # Overflow policy
/// Each call is written all-or-nothing. The sink does not know the channel
/// count, so writing a partial block could split an interleaved frame and
/// permanently swap channels downstream. When the ring cannot hold the whole
/// block, the whole block is counted in the dropped-samples counter.
pub struct CaptureSink {
    producer: Producer<f32>,
    dropped: Arc<AtomicU64>,
    first_host_time: Arc<AtomicU64>,
}

/// Worker side of a capture ring buffer.
pub struct CaptureReader {
    consumer: Consumer<f32>,
    dropped: Arc<AtomicU64>,
    first_host_time: Arc<AtomicU64>,
}

impl CaptureSink {
    /// Create a connected sink/reader pair holding up to `capacity_samples`
    /// interleaved samples.
    pub fn new(capacity_samples: usize) -> (CaptureSink, CaptureReader) {
        let (producer, consumer) = RingBuffer::new(capacity_samples);
        let dropped = Arc::new(AtomicU64::new(0));
        let first_host_time = Arc::new(AtomicU64::new(0));
        let sink = CaptureSink {
            producer,
            dropped: Arc::clone(&dropped),
            first_host_time: Arc::clone(&first_host_time),
        };
        let reader = CaptureReader {
            consumer,
            dropped,
            first_host_time,
        };
        (sink, reader)
    }

    /// Push one block of interleaved f32 samples. Real-time safe.
    ///
    /// `host_time_ns` is the capture time of the first frame on the host clock
    /// (mach_absolute_time in ns on macOS); `0` means unknown. The first
    /// non-zero value is recorded once.
    pub fn push_interleaved(&mut self, samples: &[f32], host_time_ns: u64) {
        if host_time_ns != 0 {
            // Fails harmlessly if already set.
            let _ = self.first_host_time.compare_exchange(
                0,
                host_time_ns,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        if samples.is_empty() {
            return;
        }
        if self.producer.push_entire_slice(samples).is_err() {
            self.dropped
                .fetch_add(samples.len() as u64, Ordering::Relaxed);
        }
    }

    /// Total samples dropped because the ring was full.
    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl CaptureReader {
    /// Append every sample currently available to `out`; returns the count.
    pub fn pop_into(&mut self, out: &mut Vec<f32>) -> usize {
        let n = self.consumer.slots();
        if n == 0 {
            return 0;
        }
        match self.consumer.read_chunk(n) {
            Ok(chunk) => {
                let (a, b) = chunk.as_slices();
                out.extend_from_slice(a);
                out.extend_from_slice(b);
                chunk.commit_all();
                n
            }
            Err(_) => 0,
        }
    }

    /// True once the [`CaptureSink`] has been dropped.
    pub fn is_abandoned(&self) -> bool {
        self.consumer.is_abandoned()
    }

    /// Total samples dropped because the ring was full.
    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Host time of the first block that carried a known timestamp.
    pub fn first_host_time_ns(&self) -> Option<u64> {
        match self.first_host_time.load(Ordering::Relaxed) {
            0 => None,
            t => Some(t),
        }
    }
}
