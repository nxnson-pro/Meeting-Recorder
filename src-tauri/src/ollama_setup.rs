//! One-click install of Ollama (the local AI server), only when the user clicks.
//!
//! The official installer is downloaded from ollama.com over HTTPS, and nothing is run or
//! installed unless its signature is Ollama's own:
//! - macOS: `Ollama.app`, notarized by Apple and signed with Developer ID team `3MU9H2V9Y9`;
//!   copied to /Applications (or ~/Applications when that is not writable).
//! - Windows: `OllamaSetup.exe` with a valid Authenticode signature from "Ollama Inc.";
//!   run silently (per-user install, no admin rights needed).
//!
//! Afterwards the server is started, so the models can be downloaded right away.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mr_ai::ollama::{OllamaClient, DEFAULT_MODEL, DEFAULT_PORT};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::jobs::{background_command, ollama_binary, start_ollama_server};
use crate::models::{curl_download, remote_size};

#[cfg(target_os = "macos")]
const DOWNLOAD_URL: &str = "https://ollama.com/download/Ollama-darwin.zip";
#[cfg(target_os = "windows")]
const DOWNLOAD_URL: &str = "https://ollama.com/download/OllamaSetup.exe";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const DOWNLOAD_URL: &str = "";

/// Ollama's Apple Developer ID team (its legal name is Infra Technologies, Inc).
#[cfg(target_os = "macos")]
const MAC_TEAM_ID: &str = "3MU9H2V9Y9";
/// Organisation in the Authenticode certificate of OllamaSetup.exe.
#[cfg(target_os = "windows")]
const WINDOWS_SIGNER: &str = "O=Ollama Inc.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Downloading,
    Verifying,
    Installing,
    Starting,
}

#[derive(Default)]
struct State_ {
    /// Current step, with the file being downloaded and its expected size.
    phase: Option<(Phase, PathBuf, u64)>,
    error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallStatus {
    pub phase: Phase,
    /// Bytes downloaded so far and the expected total (0 = unknown).
    pub done: u64,
    pub total: u64,
}

#[derive(Default)]
pub struct OllamaInstaller {
    state: Arc<Mutex<State_>>,
}

impl OllamaInstaller {
    pub fn status(&self) -> Option<InstallStatus> {
        let s = self.state.lock().ok()?;
        let (phase, file, total) = s.phase.as_ref()?;
        let done = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
        Some(InstallStatus {
            phase: *phase,
            done,
            total: *total,
        })
    }

    pub fn last_error(&self) -> Option<String> {
        self.state.lock().ok()?.error.clone()
    }

    fn set_phase(state: &Mutex<State_>, phase: Phase, file: &Path, total: u64) {
        if let Ok(mut s) = state.lock() {
            s.phase = Some((phase, file.to_owned(), total));
        }
    }
}

/// Downloads, checks and installs Ollama in the background (see the module docs).
#[tauri::command]
pub async fn install_ollama(
    app: AppHandle,
    installer: State<'_, OllamaInstaller>,
) -> Result<(), String> {
    if DOWNLOAD_URL.is_empty() {
        return Err("chưa hỗ trợ cài tự động trên hệ điều hành này".into());
    }
    if ollama_binary().is_some() {
        return Err("Ollama đã được cài".into());
    }
    let work = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("ollama-install");
    let file = work.join(
        DOWNLOAD_URL
            .rsplit('/')
            .next()
            .unwrap_or("ollama-installer"),
    );
    {
        let mut s = installer.state.lock().map_err(|_| "lock")?;
        if s.phase.is_some() {
            return Err("đang cài Ollama".into());
        }
        s.error = None;
        // busy right away, so a double click cannot start two installs
        s.phase = Some((Phase::Downloading, file.clone(), 0));
    }
    let state = Arc::clone(&installer.state);
    std::thread::spawn(move || {
        let result = run(&state, &work, &file);
        let _ = std::fs::remove_dir_all(&work);
        if let Ok(mut s) = state.lock() {
            s.phase = None;
            s.error = result.err();
        }
    });
    Ok(())
}

/// Starts an installed Ollama that is not running (e.g. after a restart of the computer).
#[tauri::command]
pub async fn start_ollama() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let client = OllamaClient::new(DEFAULT_MODEL, DEFAULT_PORT).map_err(|e| e.to_string())?;
        Ok(start_ollama_server(&client))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn run(state: &Mutex<State_>, work: &Path, file: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(work);
    std::fs::create_dir_all(work).map_err(|e| format!("không tạo được thư mục tạm: {e}"))?;
    let total = remote_size(DOWNLOAD_URL).unwrap_or(0);
    OllamaInstaller::set_phase(state, Phase::Downloading, file, total);
    curl_download(DOWNLOAD_URL, file).map_err(|_| "tải Ollama thất bại (mạng?)".to_owned())?;
    if total > 0 && std::fs::metadata(file).map(|m| m.len()).unwrap_or(0) != total {
        return Err("tải Ollama chưa trọn vẹn, hãy thử lại".into());
    }
    OllamaInstaller::set_phase(state, Phase::Verifying, file, total);
    install_verified(state, work, file, total)?;
    OllamaInstaller::set_phase(state, Phase::Starting, file, total);
    let client = OllamaClient::new(DEFAULT_MODEL, DEFAULT_PORT).map_err(|e| e.to_string())?;
    if !start_ollama_server(&client) {
        return Err(
            "đã cài Ollama nhưng chưa khởi động được; hãy mở Ollama từ Applications".into(),
        );
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_verified(
    state: &Mutex<State_>,
    work: &Path,
    zip: &Path,
    total: u64,
) -> Result<(), String> {
    let unpacked = work.join("unpacked");
    let ok = background_command("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(zip)
        .arg(&unpacked)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let app = unpacked.join("Ollama.app");
    if !ok || !app.is_dir() {
        return Err("file Ollama tải về bị hỏng".into());
    }
    if !mac_signed_by_ollama(&app) {
        return Err("file tải về không có chữ ký của Ollama, đã huỷ cài đặt".into());
    }
    OllamaInstaller::set_phase(state, Phase::Installing, zip, total);
    let target = mac_install_dir()?.join("Ollama.app");
    if target.exists() {
        return Err(format!("đã có {}", target.display()));
    }
    if std::fs::rename(&app, &target).is_err() {
        // another volume: copy, keeping the signature intact
        let ok = background_command("/usr/bin/ditto")
            .arg(&app)
            .arg(&target)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let _ = std::fs::remove_dir_all(&target);
            return Err(format!("không chép được Ollama vào {}", target.display()));
        }
    }
    Ok(())
}

/// Valid, notarized, and signed by Ollama's Developer ID team.
#[cfg(target_os = "macos")]
fn mac_signed_by_ollama(app: &Path) -> bool {
    let requirement =
        format!("=anchor apple generic and certificate leaf[subject.OU] = \"{MAC_TEAM_ID}\"");
    let signed = background_command("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "-R"])
        .arg(requirement)
        .arg(app)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let notarized = background_command("/usr/sbin/spctl")
        .args(["--assess", "--type", "execute"])
        .arg(app)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    signed && notarized
}

/// /Applications if this user can write there, otherwise ~/Applications.
#[cfg(target_os = "macos")]
fn mac_install_dir() -> Result<PathBuf, String> {
    let system = PathBuf::from("/Applications");
    let probe = system.join(".meere-write-test");
    if std::fs::write(&probe, b"").is_ok() {
        let _ = std::fs::remove_file(&probe);
        return Ok(system);
    }
    let home = std::env::var_os("HOME").ok_or("không tìm thấy thư mục người dùng")?;
    let user = PathBuf::from(home).join("Applications");
    std::fs::create_dir_all(&user).map_err(|e| e.to_string())?;
    Ok(user)
}

#[cfg(target_os = "windows")]
fn install_verified(
    state: &Mutex<State_>,
    _work: &Path,
    exe: &Path,
    total: u64,
) -> Result<(), String> {
    if !windows_signed_by_ollama(exe) {
        return Err("file tải về không có chữ ký của Ollama, đã huỷ cài đặt".into());
    }
    OllamaInstaller::set_phase(state, Phase::Installing, exe, total);
    // Inno Setup: per-user install with no questions; Ollama starts itself afterwards
    let ok = background_command(exe)
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok || ollama_binary().is_none() {
        return Err("trình cài Ollama không hoàn tất".into());
    }
    Ok(())
}

/// Authenticode status Valid and the signer is Ollama Inc. (checked by PowerShell).
#[cfg(target_os = "windows")]
fn windows_signed_by_ollama(exe: &Path) -> bool {
    let path = exe.display().to_string().replace('\'', "''");
    let script = format!(
        "$s = Get-AuthenticodeSignature -LiteralPath '{path}'; \
         if ($s.Status -eq 'Valid' -and $s.SignerCertificate.Subject -like '*{WINDOWS_SIGNER}*') {{ exit 0 }} else {{ exit 1 }}"
    );
    background_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn install_verified(_: &Mutex<State_>, _: &Path, _: &Path, _: u64) -> Result<(), String> {
    Err("chưa hỗ trợ cài tự động trên hệ điều hành này".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_only_from_ollama_over_https() {
        if !DOWNLOAD_URL.is_empty() {
            assert!(DOWNLOAD_URL.starts_with("https://ollama.com/download/"));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn rejects_an_app_not_signed_by_ollama() {
        // a folder that is not a signed app at all
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("Ollama.app");
        std::fs::create_dir_all(fake.join("Contents/MacOS")).unwrap();
        assert!(!mac_signed_by_ollama(&fake));
        // a real app signed by someone else (Apple)
        assert!(!mac_signed_by_ollama(Path::new(
            "/System/Applications/Calculator.app"
        )));
    }

    /// Run with MEERE_TEST_OLLAMA_APP=/path/to/Ollama.app (an unpacked official download).
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn accepts_the_official_ollama_app() {
        let app = std::env::var("MEERE_TEST_OLLAMA_APP").expect("MEERE_TEST_OLLAMA_APP");
        assert!(mac_signed_by_ollama(Path::new(&app)));
    }

    #[test]
    fn status_reports_phase_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, vec![0u8; 10]).unwrap();
        let installer = OllamaInstaller::default();
        assert!(installer.status().is_none());
        OllamaInstaller::set_phase(&installer.state, Phase::Downloading, &file, 100);
        let s = installer.status().unwrap();
        assert_eq!((s.phase, s.done, s.total), (Phase::Downloading, 10, 100));
    }
}
