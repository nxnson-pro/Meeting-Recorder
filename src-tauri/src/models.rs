//! One-click download of the pinned speech models (the only network access of the app,
//! and only when the user asks). Uses the system `curl` (HTTPS only), then checks size
//! and SHA-256 before the file is moved into place.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mr_ai::models::{locate, verify_sha256, ModelSpec, SILERO_VAD, WHISPER_TURBO_Q5};

#[derive(Default)]
struct State {
    /// Partial file being written and the expected total.
    current: Option<(PathBuf, u64)>,
    error: Option<String>,
}

#[derive(Default)]
pub struct Downloader {
    state: Arc<Mutex<State>>,
}

impl Downloader {
    /// (bytes so far, total) for the file being downloaded.
    pub fn progress(&self) -> Option<(u64, u64)> {
        let s = self.state.lock().ok()?;
        let (path, total) = s.current.as_ref()?;
        Some((
            std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            *total,
        ))
    }

    pub fn last_error(&self) -> Option<String> {
        self.state.lock().ok()?.error.clone()
    }

    /// Downloads the missing models on a background thread; `on_success` runs afterwards.
    pub fn start(
        &self,
        dir: PathBuf,
        on_success: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        {
            let mut s = self.state.lock().map_err(|_| "lock")?;
            if s.current.is_some() {
                return Err("đang tải".into());
            }
            s.error = None;
            // mark busy right away so a double click cannot start two downloads
            s.current = Some((dir.join(".pending"), WHISPER_TURBO_Q5.size_bytes));
        }
        let state = Arc::clone(&self.state);
        std::thread::spawn(move || {
            let result = std::fs::create_dir_all(&dir)
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    for spec in [SILERO_VAD, WHISPER_TURBO_Q5] {
                        if locate(&dir, &spec).is_err() {
                            fetch(&dir, &spec, &state)?;
                        }
                    }
                    Ok(())
                });
            let ok = result.is_ok();
            if let Ok(mut s) = state.lock() {
                s.current = None;
                s.error = result.err();
            }
            if ok {
                on_success();
            }
        });
        Ok(())
    }
}

fn fetch(dir: &Path, spec: &ModelSpec, state: &Mutex<State>) -> Result<(), String> {
    let tmp = dir.join(format!("{}.part", spec.file_name));
    let _ = std::fs::remove_file(&tmp);
    if let Ok(mut s) = state.lock() {
        s.current = Some((tmp.clone(), spec.size_bytes));
    }
    let status = crate::jobs::background_command(curl())
        .args([
            "--fail",
            "--silent",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
        ])
        .args(["--connect-timeout", "20", "--output"])
        .arg(&tmp)
        .arg(spec.url)
        .status()
        .map_err(|e| format!("không chạy được curl: {e}"))?;
    if !status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("tải {} thất bại (mạng?)", spec.file_name));
    }
    let ok = std::fs::metadata(&tmp)
        .map(|m| m.len() == spec.size_bytes)
        .unwrap_or(false)
        && verify_sha256(&tmp, spec).is_ok();
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{} tải về bị sai checksum", spec.file_name));
    }
    std::fs::rename(&tmp, dir.join(spec.file_name)).map_err(|e| e.to_string())
}

fn curl() -> &'static str {
    if cfg!(target_os = "windows") {
        "curl.exe"
    } else {
        "/usr/bin/curl"
    }
}

#[derive(Default)]
struct PullState {
    /// Model being pulled and (bytes done, total) of its current layer.
    current: Option<(String, u64, u64)>,
    error: Option<String>,
}

/// Pulls an Ollama model through the local server, one at a time, in the background.
#[derive(Default)]
pub struct LlmPuller {
    state: Arc<Mutex<PullState>>,
}

impl LlmPuller {
    pub fn progress(&self) -> Option<(String, u64, u64)> {
        self.state.lock().ok()?.current.clone()
    }

    pub fn last_error(&self) -> Option<String> {
        self.state.lock().ok()?.error.clone()
    }

    /// `model` must already be a valid name (checked by `OllamaClient::new`).
    pub fn start(
        &self,
        model: String,
        on_success: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        let client = mr_ai::ollama::OllamaClient::new(&model, mr_ai::ollama::DEFAULT_PORT)
            .map_err(|e| e.to_string())?;
        {
            let mut s = self.state.lock().map_err(|_| "lock")?;
            if s.current.is_some() {
                return Err("đang tải một model khác".into());
            }
            s.error = None;
            s.current = Some((model.clone(), 0, 0));
        }
        let state = Arc::clone(&self.state);
        std::thread::spawn(move || {
            // frees the pull slot even if this thread panics
            struct Release(Arc<Mutex<PullState>>);
            impl Drop for Release {
                fn drop(&mut self) {
                    if let Ok(mut s) = self.0.lock() {
                        s.current = None;
                    }
                }
            }
            let _release = Release(Arc::clone(&state));
            let result = if crate::jobs::start_ollama_server(&client) {
                client
                    .pull(&mut |done, total| {
                        if let Ok(mut s) = state.lock() {
                            s.current = Some((model.clone(), done, total));
                        }
                    })
                    .map_err(|e| format!("tải {model} thất bại: {e}"))
            } else {
                Err("chưa cài Ollama hoặc không khởi động được (cài từ ollama.com)".to_owned())
            };
            let ok = result.is_ok();
            if let Ok(mut s) = state.lock() {
                s.current = None;
                s.error = result.err();
            }
            if ok {
                on_success();
            }
        });
        Ok(())
    }
}
