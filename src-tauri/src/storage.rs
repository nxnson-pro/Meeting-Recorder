//! Where meetings are stored: the app data folder by default, or a folder the user picked.
//! Changing it moves the existing meetings there and restarts the app (the recorder, job
//! queue and clean-up all hold the folder from start-up).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use mr_core::meeting_id::MeetingId;
use tauri::{AppHandle, Manager, State};

use crate::controller::Shared;
use crate::jobs::JobQueue;
use crate::settings::SettingsStore;

/// Sub-folder created inside the folder the user picks, so meetings never mix with
/// their other files.
pub const FOLDER_NAME: &str = "MeeRe";

/// The meetings folder to use at start-up: the configured one if it is usable, otherwise
/// the default (e.g. an external drive that is not plugged in).
pub fn resolve_root(default: &Path, configured: &str) -> PathBuf {
    if configured.is_empty() {
        return default.to_owned();
    }
    let dir = PathBuf::from(configured);
    if dir.is_absolute() && std::fs::create_dir_all(&dir).is_ok() && dir.is_dir() {
        dir
    } else {
        eprintln!("meetings folder {configured} is not available, using the default");
        default.to_owned()
    }
}

/// Set while the meetings folder is being changed (from the folder picker until the
/// restart). Recording refuses to start, the job worker and clean-up wait, so nothing
/// writes into a folder that is being moved.
pub static RELOCATING: AtomicBool = AtomicBool::new(false);

pub fn is_relocating() -> bool {
    RELOCATING.load(Ordering::SeqCst)
}

/// Clears [`RELOCATING`] when dropped, unless the app is about to restart.
struct RelocatingGuard {
    keep: bool,
}

impl RelocatingGuard {
    /// `None` if another change is already running.
    fn acquire() -> Option<Self> {
        RELOCATING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        Some(Self { keep: false })
    }
}

impl Drop for RelocatingGuard {
    fn drop(&mut self) {
        if !self.keep {
            RELOCATING.store(false, Ordering::SeqCst);
        }
    }
}

enum Moved {
    Renamed(PathBuf, PathBuf),
    Copied(PathBuf, PathBuf),
}

fn meeting_dirs(from: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(from) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        // only our meeting folders, never a link or anything else in the old folder
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            MeetingId::parse(&name).is_ok().then(|| (name, e.path()))
        })
        .collect()
}

/// Moves every meeting folder from `from` to `to`: all or nothing. Each folder is renamed,
/// or copied (and flushed) across drives; if any folder fails, the ones already moved are
/// put back. Originals of copied folders are deleted only once every folder is in place.
/// Refuses if `to` already holds a meeting with the same name. Returns how many moved.
pub fn move_meetings(from: &Path, to: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(to).map_err(|e| format!("không tạo được thư mục mới: {e}"))?;
    let dirs = meeting_dirs(from);
    let clashes = dirs
        .iter()
        .filter(|(name, _)| to.join(name).exists())
        .count();
    if clashes > 0 {
        return Err(format!(
            "thư mục mới đã có {clashes} cuộc họp trùng tên; chọn thư mục khác"
        ));
    }
    let mut done: Vec<Moved> = Vec::new();
    for (name, src) in dirs {
        let dst = to.join(&name);
        if std::fs::rename(&src, &dst).is_ok() {
            done.push(Moved::Renamed(src, dst));
            continue;
        }
        if let Err(e) = copy_dir(&src, &dst) {
            let _ = std::fs::remove_dir_all(&dst);
            roll_back(done);
            return Err(format!(
                "không chuyển được {name}: {e}. Đã trả các cuộc họp về chỗ cũ."
            ));
        }
        done.push(Moved::Copied(src, dst));
    }
    let moved = done.len();
    for m in done {
        if let Moved::Copied(src, _) = m {
            if let Err(e) = std::fs::remove_dir_all(&src) {
                // the meeting is safe in the new folder; only a leftover copy remains
                eprintln!("could not delete old copy {}: {e}", src.display());
            }
        }
    }
    Ok(moved)
}

fn roll_back(done: Vec<Moved>) {
    for m in done.into_iter().rev() {
        match m {
            Moved::Renamed(src, dst) => {
                if let Err(e) = std::fs::rename(&dst, &src) {
                    eprintln!("could not move {} back: {e}", dst.display());
                }
            }
            Moved::Copied(_, dst) => {
                let _ = std::fs::remove_dir_all(&dst);
            }
        }
    }
}

/// Copies a folder of regular files and sub-folders, flushing each file to disk.
/// Anything else (a link, a device) is an error rather than being silently left out.
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dest = to.join(entry.file_name());
        if ty.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &dest)?;
            std::fs::File::open(&dest)?.sync_all()?;
        } else {
            return Err(std::io::Error::other(format!(
                "{} không phải tệp thường",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn default_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("meetings"))
}

/// A path for comparing folders: links resolved, and case folded on file systems that
/// ignore case (macOS, Windows).
fn path_key(p: &Path) -> PathBuf {
    let real = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
    if cfg!(any(target_os = "macos", windows)) {
        PathBuf::from(real.to_string_lossy().to_lowercase())
    } else {
        real
    }
}

fn not_now(shared: &Shared, jobs: &JobQueue) -> Option<&'static str> {
    if shared.is_recording() {
        return Some("đang ghi âm, dừng ghi rồi đổi thư mục");
    }
    // the live worker may still be finishing after a recording stopped
    if jobs.busy().is_some() || crate::heavy::is_busy() {
        return Some("đang xử lý một cuộc họp, đợi xong rồi đổi thư mục");
    }
    None
}

/// Asks for a folder (or goes back to the default when `reset`), moves the meetings there,
/// saves the choice and restarts the app. Returns `None` if the user cancelled.
#[tauri::command]
pub async fn change_meetings_dir(
    app: AppHandle,
    shared: State<'_, Shared>,
    jobs: State<'_, JobQueue>,
    settings: State<'_, SettingsStore>,
    reset: bool,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    if let Some(why) = not_now(&shared, &jobs) {
        return Err(why.into());
    }
    let mut guard = RelocatingGuard::acquire().ok_or("đang đổi thư mục lưu")?;
    let current = shared.meetings_root();
    let default = default_root(&app)?;
    let target = if reset {
        default.clone()
    } else {
        let handle = app.clone();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            handle
                .dialog()
                .file()
                .set_title("Chọn nơi lưu các cuộc họp")
                .blocking_pick_folder()
        })
        .await
        .map_err(|e| e.to_string())?;
        let Some(picked) = picked else {
            return Ok(None);
        };
        picked
            .into_path()
            .map_err(|e| e.to_string())?
            .join(FOLDER_NAME)
    };
    // checked again now the flag is set: nothing can start from here on
    if let Some(why) = not_now(&shared, &jobs) {
        return Err(why.into());
    }
    std::fs::create_dir_all(&target).map_err(|e| format!("không tạo được thư mục mới: {e}"))?;
    let configured = if path_key(&target) == path_key(&default) {
        String::new()
    } else {
        target.display().to_string()
    };
    let (cur_key, new_key) = (path_key(&current), path_key(&target));
    if cur_key == new_key {
        // e.g. the custom folder is missing and the default is in use: just save the choice
        if settings.get().meetings_dir == configured {
            return Ok(Some(current.display().to_string()));
        }
    } else {
        if new_key.starts_with(&cur_key) || cur_key.starts_with(&new_key) {
            let _ = std::fs::remove_dir(&target); // only if we just made it empty
            return Err("thư mục mới không được nằm trong (hoặc chứa) thư mục hiện tại".into());
        }
        let (from, to) = (current.clone(), target.clone());
        let moved = tauri::async_runtime::spawn_blocking(move || move_meetings(&from, &to))
            .await
            .map_err(|e| e.to_string())??;
        eprintln!("moved {moved} meetings to {}", target.display());
    }
    settings.update(|mut s| {
        s.meetings_dir = configured;
        s
    })?;
    // recording and jobs stay blocked until the restart
    guard.keep = true;
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_meetings(root: &Path, ids: &[&str]) {
        for id in ids {
            std::fs::create_dir_all(root.join(id).join("sub")).unwrap();
            std::fs::write(root.join(id).join("note.md"), id).unwrap();
        }
    }

    #[test]
    fn moves_only_meeting_folders() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let to = to.path().join(FOLDER_NAME);
        make_meetings(from.path(), &["2026-12-01_090000_a", "2026-12-02_090000_b"]);
        std::fs::write(from.path().join("other.txt"), "x").unwrap();
        assert_eq!(move_meetings(from.path(), &to).unwrap(), 2);
        assert_eq!(
            std::fs::read_to_string(to.join("2026-12-01_090000_a/note.md")).unwrap(),
            "2026-12-01_090000_a"
        );
        assert!(from.path().join("other.txt").exists());
        assert!(!from.path().join("2026-12-02_090000_b").exists());
    }

    #[test]
    fn live_folder_moves_with_its_meeting() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let id = "2026-12-01_090000_a";
        std::fs::create_dir_all(from.path().join(id).join("live/map")).unwrap();
        std::fs::write(from.path().join(id).join("live/mic.jsonl"), "{}\n").unwrap();
        std::fs::write(from.path().join(id).join("live/map/k.json"), "{}").unwrap();
        assert_eq!(move_meetings(from.path(), to.path()).unwrap(), 1);
        assert!(to.path().join(id).join("live/mic.jsonl").exists());
        assert!(to.path().join(id).join("live/map/k.json").exists());
        let copied = tempfile::tempdir().unwrap();
        copy_dir(&to.path().join(id), &copied.path().join(id)).unwrap();
        assert!(copied.path().join(id).join("live/map/k.json").exists());
    }

    #[test]
    fn clash_in_target_moves_nothing() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        make_meetings(from.path(), &["2026-12-01_090000_a", "2026-12-02_090000_b"]);
        std::fs::create_dir_all(to.path().join("2026-12-02_090000_b")).unwrap();
        assert!(move_meetings(from.path(), to.path())
            .unwrap_err()
            .contains("trùng tên"));
        assert!(from.path().join("2026-12-01_090000_a/note.md").exists());
        assert!(!to.path().join("2026-12-01_090000_a").exists());
    }

    #[test]
    fn roll_back_returns_renamed_and_removes_copied() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        make_meetings(a.path(), &["2026-12-01_090000_a"]);
        let (src, dst) = (
            a.path().join("2026-12-01_090000_a"),
            b.path().join("2026-12-01_090000_a"),
        );
        std::fs::rename(&src, &dst).unwrap();
        make_meetings(a.path(), &["2026-12-02_090000_b"]);
        let (src2, dst2) = (
            a.path().join("2026-12-02_090000_b"),
            b.path().join("2026-12-02_090000_b"),
        );
        copy_dir(&src2, &dst2).unwrap();
        roll_back(vec![
            Moved::Renamed(src.clone(), dst.clone()),
            Moved::Copied(src2.clone(), dst2.clone()),
        ]);
        assert!(src.join("note.md").exists() && !dst.exists());
        assert!(src2.join("note.md").exists() && !dst2.exists());
    }

    #[cfg(unix)]
    #[test]
    fn copy_dir_refuses_links() {
        let a = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(a.path().join("x")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", a.path().join("x/link")).unwrap();
        let b = tempfile::tempdir().unwrap();
        assert!(copy_dir(&a.path().join("x"), &b.path().join("x")).is_err());
    }

    #[test]
    fn copy_dir_copies_nested_files() {
        let a = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(a.path().join("x/y")).unwrap();
        std::fs::write(a.path().join("x/y/f"), "1").unwrap();
        let b = tempfile::tempdir().unwrap();
        copy_dir(&a.path().join("x"), &b.path().join("x")).unwrap();
        assert_eq!(
            std::fs::read_to_string(b.path().join("x/y/f")).unwrap(),
            "1"
        );
    }

    #[test]
    fn unusable_configured_folder_falls_back() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(resolve_root(d.path(), ""), d.path());
        assert_eq!(resolve_root(d.path(), "relative/path"), d.path());
        let custom = d.path().join("custom");
        assert_eq!(resolve_root(d.path(), &custom.to_string_lossy()), custom);
    }
}
