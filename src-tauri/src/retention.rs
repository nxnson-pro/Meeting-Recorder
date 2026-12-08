//! Retention: audio of meetings that ended more than 30 days ago (and were transcribed) is
//! moved to the Trash; transcript and note are kept. Runs at startup and every 6 hours.
//! Planning is in `mr_core::retention` (pure, defensive); this module only executes it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Local};
use mr_core::job::{JobStatus, Stage};
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::retention::{plan_retention, MeetingRecord, PlannedDeletion, RetentionPolicy};
use mr_core::CoreError;

use crate::recording::read_meta;

const INTERVAL: Duration = Duration::from_secs(6 * 3600);

pub fn spawn(meetings_root: PathBuf, state_file: PathBuf) {
    std::thread::Builder::new()
        .name("retention".into())
        .spawn(move || loop {
            if crate::storage::is_relocating() {
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }
            let trash = trash_context();
            run_once(
                &meetings_root,
                &state_file,
                Local::now().fixed_offset(),
                &mut |p| trash.delete(p).map_err(|e| e.to_string()),
            );
            std::thread::sleep(INTERVAL);
        })
        .expect("failed to spawn retention thread");
}

/// On macOS the default method scripts Finder, which pops an "allow to control Finder"
/// prompt (and fails silently when denied); NSFileManager needs no permission.
fn trash_context() -> trash::TrashContext {
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        ctx.set_delete_method(DeleteMethod::NsFileManager);
    }
    ctx
}

/// One pass; `remove` disposes of one audio file (Trash in the app). Returns files removed.
pub fn run_once(
    root: &Path,
    state_file: &Path,
    now: DateTime<FixedOffset>,
    remove: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> usize {
    let last_run = std::fs::read_to_string(state_file)
        .ok()
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok());
    let records = records(root);
    let plan = match plan_retention(root, &records, now, last_run, &RetentionPolicy::default()) {
        Ok(plan) => plan,
        Err(CoreError::ClockAnomaly(why)) => {
            eprintln!("retention skipped: {why}");
            let _ = std::fs::write(state_file, now.to_rfc3339());
            return 0;
        }
        Err(e) => {
            eprintln!("retention: {e}");
            return 0;
        }
    };
    let mut moved = 0;
    for deletion in plan {
        // The default policy never deletes whole meetings; refuse anything else here too.
        let PlannedDeletion::Audio { dir } = deletion else {
            continue;
        };
        let Some(id) = dir
            .file_name()
            .and_then(|n| MeetingId::parse(&n.to_string_lossy()).ok())
        else {
            continue;
        };
        for kind in [FileKind::Mic, FileKind::System] {
            let path = meeting_file(root, &id, kind);
            if path.exists() {
                match remove(&path) {
                    Ok(()) => moved += 1,
                    Err(e) => eprintln!("retention: cannot remove {}: {e}", path.display()),
                }
            }
        }
        remove_live_cache(&root.join(id.as_str()));
    }
    let _ = std::fs::write(state_file, now.to_rfc3339());
    moved
}

/// `live/` only caches work on the audio: useless once the audio is gone (not trashed).
fn remove_live_cache(dir: &Path) {
    let live = dir.join(mr_ai::incremental::LIVE_DIR);
    if live.is_dir() && !live.is_symlink() {
        if let Err(e) = std::fs::remove_dir_all(&live) {
            eprintln!("retention: cannot remove {}: {e}", live.display());
        }
    }
}

fn records(root: &Path) -> Vec<MeetingRecord> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<MeetingRecord> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| MeetingId::parse(&e.file_name().to_string_lossy()).ok())
        .filter_map(|id| {
            let meta = read_meta(root, &id).ok()?;
            let processed = matches!(
                meta.status,
                JobStatus::Transcribed
                    | JobStatus::Summarizing
                    | JobStatus::Done
                    | JobStatus::Failed {
                        stage: Stage::Summarizing,
                        ..
                    }
            );
            Some(MeetingRecord {
                dir: root.join(id.as_str()),
                started_at: meta.started_at,
                ended_at: meta.ended_at,
                has_audio: [FileKind::Mic, FileKind::System]
                    .iter()
                    .any(|k| meeting_file(root, &id, *k).exists()),
                processed,
            })
        })
        .collect();
    out.sort_by_key(|r| r.started_at);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use mr_core::detection::RecordingOrigin;
    use mr_core::job::{MeetingMeta, CURRENT_SCHEMA_VERSION};

    fn meeting(
        root: &Path,
        id: &str,
        ended_days_ago: i64,
        status: JobStatus,
        now: DateTime<FixedOffset>,
    ) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("live")).unwrap();
        for f in ["mic.wav", "system.wav", "transcript.txt", "live/mic.jsonl"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let ended = now - chrono::Duration::days(ended_days_ago);
        let meta = MeetingMeta {
            schema_version: CURRENT_SCHEMA_VERSION,
            id: id.to_owned(),
            title: "t".into(),
            started_at: ended - chrono::Duration::hours(1),
            ended_at: Some(ended),
            origin: RecordingOrigin::Manual,
            sync_offset_ms: 0,
            status,
            attempts: 0,
            whisper_model: None,
            llm_model: None,
            meeting_type: Default::default(),
            speaker_names: Default::default(),
            source_app: None,
            fresh_transcript: false,
        };
        let id = MeetingId::parse(id).unwrap();
        crate::recording::write_meta(root, &id, &meta).unwrap();
    }

    #[test]
    fn only_old_processed_audio_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("meetings");
        let state = tmp.path().join("retention.json");
        let now = DateTime::parse_from_rfc3339("2026-12-04T12:00:00+07:00").unwrap();
        meeting(
            &root,
            "2026-10-01_090000_old-done",
            60,
            JobStatus::Done,
            now,
        );
        meeting(
            &root,
            "2026-10-02_090000_old-failed",
            60,
            JobStatus::Failed {
                stage: Stage::Transcribing,
                message: "x".into(),
                retryable: true,
            },
            now,
        );
        meeting(&root, "2026-12-01_090000_recent", 3, JobStatus::Done, now);

        assert_eq!(
            run_once(&root, &state, now, &mut |p| std::fs::remove_file(p)
                .map_err(|e| e.to_string())),
            2
        );
        assert!(!root.join("2026-10-01_090000_old-done/mic.wav").exists());
        assert!(!root.join("2026-10-01_090000_old-done/system.wav").exists());
        assert!(root
            .join("2026-10-01_090000_old-done/transcript.txt")
            .exists());
        assert!(
            root.join("2026-10-02_090000_old-failed/mic.wav").exists(),
            "unprocessed audio is kept"
        );
        assert!(root.join("2026-12-01_090000_recent/mic.wav").exists());
        assert!(
            !root.join("2026-10-01_090000_old-done/live").exists(),
            "live cache goes with the audio"
        );
        assert!(root
            .join("2026-10-02_090000_old-failed/live/mic.jsonl")
            .exists());
        assert!(state.exists());
    }

    #[test]
    fn clock_going_backwards_skips_the_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("meetings");
        let state = tmp.path().join("retention.json");
        let now = DateTime::parse_from_rfc3339("2026-12-04T12:00:00+07:00").unwrap();
        meeting(
            &root,
            "2026-10-01_090000_old-done",
            60,
            JobStatus::Done,
            now,
        );
        std::fs::write(&state, "2027-01-01T00:00:00+07:00").unwrap();
        assert_eq!(
            run_once(&root, &state, now, &mut |p| std::fs::remove_file(p)
                .map_err(|e| e.to_string())),
            0
        );
        assert!(root.join("2026-10-01_090000_old-done/mic.wav").exists());
    }
}
