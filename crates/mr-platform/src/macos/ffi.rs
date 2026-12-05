//! Raw bindings to the Swift bridge (`macos-bridge/Sources/MRBridge/Exports.swift`).
//! Keep in sync with that file.

use std::ffi::{c_char, c_void};

/// Real-time callback: interleaved f32 frames. Must not block or allocate.
pub type FramesCallback = unsafe extern "C" fn(
    ctx: *mut c_void,
    samples: *const f32,
    count: usize,
    channels: u32,
    host_time: u64,
);

pub const MODE_TEAMS: i32 = 0;
pub const MODE_SYSTEM: i32 = 1;
pub const MODE_ZOOM: i32 = 2;
pub const MODE_ZALO: i32 = 3;
pub const MODE_BROWSER: i32 = 4;

pub const APP_PRESENT: i32 = 1;
pub const APP_INPUT: i32 = 2;
pub const APP_OUTPUT: i32 = 4;

extern "C" {
    pub fn mr_tap_start(
        mode: i32,
        callback: FramesCallback,
        ctx: *mut c_void,
        out_sample_rate: *mut f64,
        out_channels: *mut u32,
        err_buf: *mut c_char,
        err_len: usize,
    ) -> *mut c_void;

    pub fn mr_tap_stop(handle: *mut c_void);

    pub fn mr_app_activity(mode: i32) -> i32;

    pub fn mr_tap_signature(mode: i32, buf: *mut c_char, len: usize) -> isize;
}
