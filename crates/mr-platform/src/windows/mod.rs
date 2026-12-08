//! Windows: system audio via WASAPI loopback of the default output device (cpal), Teams
//! call detection via the microphone privacy registry ("app is using your microphone").
//!
//! NOT YET TESTED ON WINDOWS. Limits compared with macOS:
//! - loopback records everything the default speaker/headset plays, not Teams only
//!   (per-process loopback needs the ActivateAudioInterfaceAsync API: future work);
//! - if Teams plays to a non-default device, that device is not captured;
//! - a device switch mid-meeting (e.g. plugging a headset) is not followed.
//!
//! WASAPI loopback delivers packets only while something renders to the device, so silences
//! would be dropped and system.wav would drift ahead of mic.wav. A silent output stream on
//! the same device keeps the loopback clock running (the approach Microsoft documents).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample};
use mr_audio::{AudioError, AudioSource, CaptureSink, MicSource, StreamFormat};
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

use crate::{AppActivity, PlatformError, TapMode};

/// See [`crate::lower_current_thread_priority`].
pub(crate) fn lower_current_thread_priority() {
    use ::windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: the pseudo-handle of the calling thread needs no closing.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

const MIC_CONSENT: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

/// An app is "in a call" when Windows reports it is using the microphone right now
/// (LastUsedTimeStop == 0 on its consent-store entry). Covers packaged apps (new Teams:
/// `MSTeams_8wekyb3d8bbwe`) and classic ones (`NonPackaged\...#Teams.exe`).
pub fn app_activity(app: TapMode) -> Result<AppActivity, PlatformError> {
    if app == TapMode::SystemExceptSelf {
        return Ok(AppActivity::default());
    }
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let root = hkcu
        .open_subkey(MIC_CONSENT)
        .map_err(|e| PlatformError::Query(e.to_string()))?;
    let mut active = in_use(&root, app);
    if let Ok(non_packaged) = root.open_subkey("NonPackaged") {
        active |= in_use(&non_packaged, app);
    }
    Ok(AppActivity {
        running: active,
        input_active: active,
        output_active: false,
    })
}

fn in_use(key: &RegKey, app: TapMode) -> bool {
    key.enum_keys()
        .filter_map(Result::ok)
        .filter(|name| is_app_key(name, app))
        .any(|name| {
            key.open_subkey(&name)
                .map(|k| {
                    // in use = started at some point and not stopped since (an entry that was
                    // never used has both values 0)
                    let start = k.get_value::<u64, _>("LastUsedTimeStart").unwrap_or(0);
                    let stop = k.get_value::<u64, _>("LastUsedTimeStop").unwrap_or(1);
                    start > 0 && stop == 0
                })
                .unwrap_or(false)
        })
}

/// Consent-store subkey names that belong to a meeting app.
pub(crate) fn is_app_key(name: &str, app: TapMode) -> bool {
    let n = name.to_ascii_lowercase();
    match app {
        TapMode::Teams => {
            n.starts_with("msteams_") || n.ends_with("#teams.exe") || n.ends_with("#ms-teams.exe")
        }
        TapMode::Zoom => n.ends_with("#zoom.exe"),
        TapMode::Zalo => n.ends_with("#zalo.exe"),
        TapMode::Browser => [
            "#chrome.exe",
            "#msedge.exe",
            "#firefox.exe",
            "#brave.exe",
            "#opera.exe",
            "#browser.exe",
            "#vivaldi.exe",
            "#arc.exe",
        ]
        .iter()
        .any(|exe| n.ends_with(exe)),
        TapMode::SystemExceptSelf => false,
    }
}

/// System audio as an `AudioSource` (WASAPI loopback of the default output device).
pub struct SystemAudioSource {
    mode: TapMode,
    inner: MicSource,
    keep_alive: Option<cpal::Stream>,
}

impl SystemAudioSource {
    pub fn new(mode: TapMode) -> Self {
        Self {
            mode,
            inner: MicSource::default_output_loopback(),
            keep_alive: None,
        }
    }

    pub fn mode(&self) -> TapMode {
        self.mode
    }
}

impl AudioSource for SystemAudioSource {
    fn start(&mut self, sink: CaptureSink) -> Result<StreamFormat, AudioError> {
        // Best effort: without it the recording still works, only silences are lost.
        self.keep_alive = silent_output_stream().ok();
        let format = self.inner.start(sink);
        if format.is_err() {
            self.keep_alive = None;
        }
        format
    }

    fn stop(&mut self) {
        self.inner.stop();
        self.keep_alive = None;
    }

    fn name(&self) -> &str {
        "system"
    }
}

/// Plays silence on the default output device for as long as the stream lives.
fn silent_output_stream() -> Result<cpal::Stream, AudioError> {
    let err = |e: &dyn std::fmt::Display| AudioError::Device(e.to_string());
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| AudioError::Device("no default output device".into()))?;
    let supported = device.default_output_config().map_err(|e| err(&e))?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let stream = match format {
        SampleFormat::F32 => silent::<f32>(&device, config),
        SampleFormat::I16 => silent::<i16>(&device, config),
        SampleFormat::U16 => silent::<u16>(&device, config),
        SampleFormat::I32 => silent::<i32>(&device, config),
        other => return Err(AudioError::UnsupportedSampleFormat(other.to_string())),
    }?;
    stream.play().map_err(|e| err(&e))?;
    Ok(stream)
}

fn silent<T: SizedSample + Send + 'static>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
) -> Result<cpal::Stream, AudioError> {
    device
        .build_output_stream::<T, _, _>(
            config,
            |data: &mut [T], _: &cpal::OutputCallbackInfo| data.fill(T::EQUILIBRIUM),
            |_e| {},
            None,
        )
        .map_err(|e| AudioError::Device(e.to_string()))
}

/// Identifies the device loopback would capture now (the default output's name).
pub fn system_audio_signature(_mode: TapMode) -> Option<String> {
    let device = cpal::default_host().default_output_device()?;
    device
        .description()
        .ok()
        .map(|d| format!("output@{}", d.name()))
}
