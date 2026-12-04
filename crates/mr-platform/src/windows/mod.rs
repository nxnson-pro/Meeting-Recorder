//! Windows: system audio via WASAPI loopback of the default output device (cpal), Teams
//! call detection via the microphone privacy registry ("app is using your microphone").
//!
//! NOT YET TESTED ON WINDOWS. Limits compared with macOS:
//! - loopback records everything the default speaker/headset plays, not Teams only
//!   (per-process loopback needs the ActivateAudioInterfaceAsync API: future work);
//! - if Teams plays to a non-default device, that device is not captured.

use mr_audio::{AudioError, AudioSource, CaptureSink, MicSource, StreamFormat};
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

use crate::{PlatformError, TapMode, TeamsActivity};

const MIC_CONSENT: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

/// Teams is "in a call" when Windows reports it is using the microphone right now
/// (LastUsedTimeStop == 0 on its consent-store entry). Covers new Teams (packaged,
/// `MSTeams_8wekyb3d8bbwe`) and classic Teams (`NonPackaged\...#Teams.exe`).
pub fn teams_activity() -> Result<TeamsActivity, PlatformError> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let root = hkcu.open_subkey(MIC_CONSENT).map_err(|e| PlatformError::Query(e.to_string()))?;
    let mut active = in_use_teams(&root);
    if let Ok(non_packaged) = root.open_subkey("NonPackaged") {
        active |= in_use_teams(&non_packaged);
    }
    Ok(TeamsActivity { running: active, input_active: active, output_active: false })
}

fn in_use_teams(key: &RegKey) -> bool {
    key.enum_keys().filter_map(Result::ok).filter(|name| is_teams_key(name)).any(|name| {
        key.open_subkey(&name)
            .and_then(|k| k.get_value::<u64, _>("LastUsedTimeStop"))
            .map(|stop| stop == 0)
            .unwrap_or(false)
    })
}

/// Consent-store subkey names that belong to Microsoft Teams.
pub(crate) fn is_teams_key(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("msteams_") || n.ends_with("#teams.exe") || n.ends_with("#ms-teams.exe")
}

/// System audio as an `AudioSource` (WASAPI loopback of the default output device).
pub struct SystemAudioSource {
    mode: TapMode,
    inner: MicSource,
}

impl SystemAudioSource {
    pub fn new(mode: TapMode) -> Self {
        Self { mode, inner: MicSource::default_output_loopback() }
    }

    pub fn mode(&self) -> TapMode {
        self.mode
    }
}

impl AudioSource for SystemAudioSource {
    fn start(&mut self, sink: CaptureSink) -> Result<StreamFormat, AudioError> {
        self.inner.start(sink)
    }

    fn stop(&mut self) {
        self.inner.stop();
    }

    fn name(&self) -> &str {
        "system"
    }
}
