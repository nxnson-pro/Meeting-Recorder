//! User settings that change how meetings are processed, stored as JSON in the app data
//! folder. Read once at start, saved atomically on every change.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mr_ai::ollama::{valid_model_name, DEFAULT_MODEL};
use mr_platform::TapMode;
use serde::{Deserialize, Serialize};
use tauri::State;

/// Longest glossary kept (the whisper prompt uses only its first ~400 characters).
pub const MAX_GLOSSARY_CHARS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Names, products and terms that occur in meetings, comma separated.
    pub glossary: String,
    /// Proofread the transcript with the local LLM before the note is written.
    pub correct_transcript: bool,
    /// Transcribe (and pre-summarise) while recording, so the note is ready soon after stop.
    /// Off by default outside macOS: whisper on a CPU-only machine can make capture drop out.
    #[serde(default = "default_live_processing")]
    pub live_processing: bool,
    /// Ollama model used for proofreading and the meeting note.
    pub llm_model: String,
    /// Meeting apps whose calls are detected (consent is asked every time).
    pub watch_apps: Vec<TapMode>,
    /// Name used instead of "Tôi" in new transcripts and notes.
    pub my_name: String,
    /// Obsidian (or any) folder notes are exported to; empty = not set.
    pub export_dir: String,
    /// Folder holding the meetings; empty = the app data folder. Changed only through
    /// `storage::change_meetings_dir` (which moves the meetings and restarts).
    pub meetings_dir: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            glossary: String::new(),
            correct_transcript: true,
            live_processing: default_live_processing(),
            llm_model: DEFAULT_MODEL.to_owned(),
            watch_apps: TapMode::MEETING_APPS.to_vec(),
            my_name: String::new(),
            export_dir: String::new(),
            meetings_dir: String::new(),
        }
    }
}

/// On where whisper runs on the GPU (Metal); a choice elsewhere.
fn default_live_processing() -> bool {
    cfg!(target_os = "macos")
}

impl Settings {
    /// Line breaks become ", ", other control characters are dropped, length is capped.
    fn sanitized(mut self) -> Self {
        let mut out = String::new();
        for part in self
            .glossary
            .split(['\n', '\r'])
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            if !out.is_empty() {
                out.push_str(", ");
            }
            out.extend(part.chars().filter(|c| !c.is_control()));
        }
        self.glossary = out
            .chars()
            .take(MAX_GLOSSARY_CHARS)
            .collect::<String>()
            .trim()
            .to_owned();
        if !valid_model_name(&self.llm_model) {
            self.llm_model = DEFAULT_MODEL.to_owned();
        }
        self.watch_apps
            .retain(|m| TapMode::MEETING_APPS.contains(m));
        let mut seen = std::collections::HashSet::new();
        self.watch_apps.retain(|m| seen.insert(*m));
        self.my_name = crate::meeting_info::clean_name(&self.my_name);
        if self.export_dir.chars().any(char::is_control)
            || self.export_dir.len() > 1024
            || !(self.export_dir.is_empty() || Path::new(&self.export_dir).is_absolute())
        {
            self.export_dir.clear();
        }
        if self.meetings_dir.chars().any(char::is_control)
            || self.meetings_dir.len() > 1024
            || !(self.meetings_dir.is_empty() || Path::new(&self.meetings_dir).is_absolute())
        {
            self.meetings_dir.clear();
        }
        self
    }
}

pub struct SettingsStore {
    path: PathBuf,
    current: Mutex<Settings>,
}

impl SettingsStore {
    /// A missing or unreadable file gives the defaults.
    pub fn load(path: PathBuf) -> Self {
        let current = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
            .map(Settings::sanitized)
            .unwrap_or_default();
        Self {
            path,
            current: Mutex::new(current),
        }
    }

    pub fn get(&self) -> Settings {
        self.current.lock().map(|s| s.clone()).unwrap_or_default()
    }

    #[cfg(test)]
    pub fn set(&self, new: Settings) -> Result<Settings, String> {
        self.update(|_| new)
    }

    /// Read-modify-write under one lock, so two concurrent changes cannot drop each other.
    pub fn update(&self, change: impl FnOnce(Settings) -> Settings) -> Result<Settings, String> {
        let mut current = self.current.lock().map_err(|_| "lock")?;
        let new = change(current.clone()).sanitized();
        save(&self.path, &new)?;
        *current = new.clone();
        Ok(new)
    }
}

fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_settings(store: State<'_, SettingsStore>) -> Result<Settings, String> {
    Ok(store.get())
}

/// Fields to change; the others keep their saved value (so two parts of the settings page
/// cannot overwrite each other's changes).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub glossary: Option<String>,
    pub correct_transcript: Option<bool>,
    pub live_processing: Option<bool>,
    pub llm_model: Option<String>,
    pub watch_apps: Option<Vec<TapMode>>,
    pub my_name: Option<String>,
    pub export_dir: Option<String>,
}

impl Settings {
    fn patched(mut self, patch: SettingsPatch) -> Self {
        if let Some(g) = patch.glossary {
            self.glossary = g;
        }
        if let Some(c) = patch.correct_transcript {
            self.correct_transcript = c;
        }
        if let Some(l) = patch.live_processing {
            self.live_processing = l;
        }
        if let Some(m) = patch.llm_model {
            self.llm_model = m;
        }
        if let Some(w) = patch.watch_apps {
            self.watch_apps = w;
        }
        if let Some(n) = patch.my_name {
            self.my_name = n;
        }
        if let Some(d) = patch.export_dir {
            self.export_dir = d;
        }
        self
    }
}

/// Returns the settings as saved (sanitized), so the UI shows what is really used.
#[tauri::command]
pub async fn set_settings(
    store: State<'_, SettingsStore>,
    patch: SettingsPatch,
) -> Result<Settings, String> {
    // an invalid model name would silently fall back to the default: refuse it instead
    if patch
        .llm_model
        .as_deref()
        .is_some_and(|m| !valid_model_name(m))
    {
        return Err("tên model không hợp lệ".into());
    }
    store.update(|s| s.patched(patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults_and_set_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = SettingsStore::load(path.clone());
        assert_eq!(store.get(), Settings::default());
        assert!(store.get().correct_transcript);
        let saved = store
            .set(Settings {
                glossary: " Minh\nKubernetes \r\n\n QA\u{7}, iOS ".into(),
                correct_transcript: false,
                llm_model: "qwen3:8b".into(),
                ..Settings::default()
            })
            .unwrap();
        assert_eq!(saved.glossary, "Minh, Kubernetes, QA, iOS");
        assert_eq!(SettingsStore::load(path).get(), saved);
    }

    #[test]
    fn glossary_is_capped_and_bad_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{not json").unwrap();
        let store = SettingsStore::load(path);
        assert_eq!(store.get(), Settings::default());
        let saved = store
            .set(Settings {
                glossary: "ă".repeat(5000),
                llm_model: "../evil model".into(),
                ..Settings::default()
            })
            .unwrap();
        assert_eq!(saved.glossary.chars().count(), MAX_GLOSSARY_CHARS);
        assert_eq!(saved.llm_model, DEFAULT_MODEL);
    }

    #[test]
    fn patch_changes_only_given_fields() {
        let base = Settings {
            glossary: "Lan".into(),
            correct_transcript: false,
            llm_model: "qwen3:8b".into(),
            ..Settings::default()
        };
        let p: SettingsPatch = serde_json::from_str(r#"{"glossary":"Minh"}"#).unwrap();
        let out = base.clone().patched(p);
        assert_eq!(
            (
                out.glossary.as_str(),
                out.correct_transcript,
                out.llm_model.as_str()
            ),
            ("Minh", false, "qwen3:8b")
        );
        let p: SettingsPatch = serde_json::from_str(r#"{"llmModel":"gemma3:4b"}"#).unwrap();
        assert_eq!(base.patched(p).glossary, "Lan");
    }

    #[test]
    fn live_processing_defaults_on_mac_only_and_can_be_patched() {
        let mac = cfg!(target_os = "macos");
        assert_eq!(Settings::default().live_processing, mac);
        let old: Settings = serde_json::from_str(r#"{"correctTranscript":false}"#).unwrap();
        assert_eq!(
            old.live_processing, mac,
            "old settings files read as the default"
        );
        let p: SettingsPatch = serde_json::from_str(r#"{"liveProcessing":false}"#).unwrap();
        let off = Settings::default().patched(p);
        assert!(!off.live_processing);
        assert!(off.correct_transcript, "other fields untouched");
        let json = serde_json::to_string(&off).unwrap();
        assert!(json.contains("\"liveProcessing\":false"), "{json}");
        let p: SettingsPatch = serde_json::from_str(r#"{"glossary":"x"}"#).unwrap();
        assert!(!off.patched(p).live_processing);
    }

    #[test]
    fn old_file_without_new_fields_keeps_defaults() {
        let s: Settings = serde_json::from_str(r#"{"glossary":"Lan"}"#).unwrap();
        assert!(s.correct_transcript);
        assert_eq!(s.llm_model, DEFAULT_MODEL);
        assert_eq!(s.watch_apps, TapMode::MEETING_APPS.to_vec());
        let s: Settings =
            serde_json::from_str(r#"{"watchApps":["zoom","system_except_self","teams","zoom"]}"#)
                .unwrap();
        assert_eq!(
            s.sanitized().watch_apps,
            vec![TapMode::Zoom, TapMode::Teams]
        );
    }
}
