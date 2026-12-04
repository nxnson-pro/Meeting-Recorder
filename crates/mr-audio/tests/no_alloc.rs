//! `CaptureSink::push_interleaved` must not allocate (it runs on a real-time
//! audio thread). Separate test binary because it installs a global allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use mr_audio::CaptureSink;

struct CountingAlloc;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

#[test]
fn push_interleaved_does_not_allocate() {
    let (mut sink, mut reader) = CaptureSink::new(4096);
    let block = vec![0.25f32; 960];
    let mut drained = Vec::with_capacity(8192);

    let before = allocs();
    // Normal pushes, host time recording, and overflow (ring full) path.
    for i in 0..16u64 {
        sink.push_interleaved(&block, 1_000 + i);
    }
    let after = allocs();
    assert_eq!(after - before, 0, "push_interleaved allocated");

    // Self-check: the counter does observe allocations on this thread.
    let probe: Vec<u8> = Vec::with_capacity(64);
    assert!(allocs() > after, "allocation counter is not working");
    drop(probe);

    reader.pop_into(&mut drained);
    assert!(
        reader.dropped_samples() > 0,
        "overflow path was not exercised"
    );
    assert_eq!(reader.first_host_time_ns(), Some(1_000));
}
