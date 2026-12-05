//! macOS implementation: Core Audio process taps through the Swift bridge.

mod ffi;
mod system_source;

pub use system_source::SystemAudioSource;

use std::ffi::{c_void, CStr};

use crate::{AppActivity, PlatformError, TapFormat, TapMode};

/// Boxed frame handler; called on the Core Audio real-time thread.
type Handler = Box<dyn FnMut(&[f32], u16, u64) + Send>;

/// A running process tap. Dropping it stops the tap.
pub struct ProcessTap {
    handle: *mut c_void,
    /// Kept alive (and at a stable address) for as long as the tap runs.
    handler: *mut Handler,
    format: TapFormat,
}

// The handle is only touched from `drop`; the handler is only called by Core Audio.
unsafe impl Send for ProcessTap {}

unsafe extern "C" fn trampoline(
    ctx: *mut c_void,
    samples: *const f32,
    count: usize,
    channels: u32,
    host_time: u64,
) {
    if ctx.is_null() || samples.is_null() || count == 0 {
        return;
    }
    // SAFETY: ctx is the `*mut Handler` created in `start`, alive until `drop` has stopped
    // the tap; Core Audio calls us serially on one IO thread; `samples` is valid for `count`.
    let handler = unsafe { &mut *(ctx as *mut Handler) };
    let slice = unsafe { std::slice::from_raw_parts(samples, count) };
    handler(slice, channels.min(u16::MAX as u32) as u16, host_time);
}

impl ProcessTap {
    /// Starts tapping. `handler(samples, channels, host_time)` runs on a real-time thread:
    /// it must not block, lock or allocate (push into a ring buffer and return).
    pub fn start<F>(mode: TapMode, handler: F) -> Result<Self, PlatformError>
    where
        F: FnMut(&[f32], u16, u64) + Send + 'static,
    {
        let handler: *mut Handler = Box::into_raw(Box::new(Box::new(handler) as Handler));
        let mut rate = 0.0f64;
        let mut channels = 0u32;
        let mut err = [0 as std::ffi::c_char; 512];
        let raw_mode = raw_mode(mode);
        // SAFETY: all pointers are valid for the duration of the call; `handler` outlives the tap.
        let handle = unsafe {
            ffi::mr_tap_start(
                raw_mode,
                trampoline,
                handler as *mut c_void,
                &mut rate,
                &mut channels,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if handle.is_null() {
            // SAFETY: the tap never started, so nothing else references `handler`.
            drop(unsafe { Box::from_raw(handler) });
            // SAFETY: the bridge always NUL-terminates within err_len.
            let message = unsafe { CStr::from_ptr(err.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(PlatformError::TapStart(message));
        }
        Ok(Self {
            handle,
            handler,
            format: TapFormat {
                sample_rate: rate.round() as u32,
                channels: channels.min(u16::MAX as u32) as u16,
            },
        })
    }

    /// Native format of the tapped stream.
    pub fn format(&self) -> TapFormat {
        self.format
    }
}

impl Drop for ProcessTap {
    fn drop(&mut self) {
        // SAFETY: stop first (no more callbacks after mr_tap_stop returns), then free the handler.
        unsafe {
            ffi::mr_tap_stop(self.handle);
            drop(Box::from_raw(self.handler));
        }
    }
}

fn raw_mode(mode: TapMode) -> i32 {
    match mode {
        TapMode::Teams => ffi::MODE_TEAMS,
        TapMode::SystemExceptSelf => ffi::MODE_SYSTEM,
        TapMode::Zoom => ffi::MODE_ZOOM,
        TapMode::Zalo => ffi::MODE_ZALO,
        TapMode::Browser => ffi::MODE_BROWSER,
    }
}

/// Current audio activity of a meeting app (for meeting detection). `SystemExceptSelf`
/// has no activity of its own.
pub fn app_activity(app: TapMode) -> Result<AppActivity, PlatformError> {
    if app == TapMode::SystemExceptSelf {
        return Ok(AppActivity::default());
    }
    // SAFETY: plain call with an integer argument.
    let flags = unsafe { ffi::mr_app_activity(raw_mode(app)) };
    if flags < 0 {
        return Err(PlatformError::Query(
            "Core Audio process list unavailable".into(),
        ));
    }
    Ok(AppActivity {
        running: flags & ffi::APP_PRESENT != 0,
        input_active: flags & ffi::APP_INPUT != 0,
        output_active: flags & ffi::APP_OUTPUT != 0,
    })
}

/// Identifies what a tap in `mode` would capture right now (processes + output device);
/// None if there is nothing to tap or Core Audio failed. See `mr_tap_signature`.
pub fn system_audio_signature(mode: TapMode) -> Option<String> {
    let raw_mode = raw_mode(mode);
    let mut buf = [0 as std::ffi::c_char; 1024];
    // SAFETY: buf is valid for its length; the bridge NUL-terminates within it.
    let n = unsafe { ffi::mr_tap_signature(raw_mode, buf.as_mut_ptr(), buf.len()) };
    if n <= 0 {
        return None;
    }
    // SAFETY: NUL-terminated by the bridge.
    Some(
        unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned(),
    )
}
