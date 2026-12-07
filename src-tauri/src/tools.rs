//! Search, playback, export, weekly digest and questions (F1–F4, F8). Like `commands`,
//! every command takes a meeting id that is re-validated, never a path from the UI, except
//! the export targets the user picked in a native dialog.

use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{Datelike, Duration, NaiveDate};
use mr_ai::ollama::{OllamaClient, DEFAULT_PORT};
use mr_core::digest::{render_digest, week_key, week_start, DigestMeeting};
use mr_core::job::{JobStatus, MeetingMeta};
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::note::action_checklist;
use mr_core::search::{find_lines, prepare_query};
use mr_core::transcript::{relabel_plain_text, Speaker};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::commands::{parse_id, read_segments, write_text_atomic};
use crate::controller::Shared;
use crate::recording::read_meta;
use crate::settings::SettingsStore;

/// Largest file read for these tools (same as the viewer).
const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;
const MAX_HITS: usize = 200;
const MAX_HITS_PER_MEETING: usize = 20;

fn read_small(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(m) if m.len() <= MAX_READ_BYTES => std::fs::read_to_string(path).unwrap_or_default(),
        _ => String::new(),
    }
}

fn all_meetings(root: &Path) -> Vec<(MeetingId, MeetingMeta)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<(MeetingId, MeetingMeta)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| MeetingId::parse(&e.file_name().to_string_lossy()).ok())
        .filter_map(|id| read_meta(root, &id).ok().map(|m| (id, m)))
        .collect();
    out.sort_by(|a, b| b.0.as_str().cmp(a.0.as_str()));
    out
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

// ---------- F1: search ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    id: String,
    title: String,
    started_at: String,
    /// title | note | transcript
    kind: &'static str,
    /// Line in the note, or index of the transcript line.
    line: usize,
    snippet: String,
}

/// Bumped by every search: an older search still running stops at the next meeting.
static SEARCH_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Meetings whose title, note or transcript contain `query` (accents and case ignored).
#[tauri::command]
pub async fn search_meetings(
    shared: State<'_, Shared>,
    query: String,
) -> Result<Vec<SearchHit>, String> {
    use std::sync::atomic::Ordering;
    let generation = SEARCH_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let Some(q) = prepare_query(&query) else {
        return Ok(Vec::new());
    };
    let root = shared.meetings_root();
    blocking(move || {
        let mut hits = Vec::new();
        for (id, meta) in all_meetings(&root) {
            if hits.len() >= MAX_HITS {
                break;
            }
            if SEARCH_GENERATION.load(Ordering::SeqCst) != generation {
                return Err("SUPERSEDED".into());
            }
            let hit = |kind, line, snippet| SearchHit {
                id: meta.id.clone(),
                title: meta.title.clone(),
                started_at: meta.started_at.to_rfc3339(),
                kind,
                line,
                snippet,
            };
            let mut found = Vec::new();
            if let Some(h) = find_lines(&meta.title, &q, 1).into_iter().next() {
                found.push(hit("title", 0, h.snippet));
            }
            let note = read_small(&meeting_file(&root, &id, FileKind::Note));
            for h in find_lines(&note, &q, MAX_HITS_PER_MEETING) {
                found.push(hit("note", h.line, h.snippet));
            }
            // one line per transcript segment, so the index is the segment to jump to
            if let Ok(segments) = read_segments(&root.join(id.as_str())) {
                let names = &meta.speaker_names;
                let text: String = segments
                    .iter()
                    .map(|s| {
                        format!(
                            "{}: {}\n",
                            names.label(s.speaker),
                            s.text.replace('\n', " ")
                        )
                    })
                    .collect();
                for h in find_lines(&text, &q, MAX_HITS_PER_MEETING) {
                    found.push(hit("transcript", h.line, h.snippet));
                }
            }
            found.truncate(MAX_HITS_PER_MEETING);
            hits.extend(found);
        }
        hits.truncate(MAX_HITS);
        Ok(hits)
    })
    .await
}

// ---------- F4: play a transcript line ----------

/// WAV of meeting time `start_ms..end_ms` (mic + system mixed, max 2 minutes).
#[tauri::command]
pub async fn audio_clip(
    shared: State<'_, Shared>,
    id: String,
    start_ms: u64,
    end_ms: u64,
) -> Result<tauri::ipc::Response, String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    let meta = read_meta(&root, &id)?;
    if matches!(meta.status, JobStatus::Recording) {
        return Err("đang ghi âm, nghe lại sau khi kết thúc".into());
    }
    let dir = root.join(id.as_str());
    let bytes = blocking(move || {
        mr_ai::clip::clip_wav(&dir, meta.sync_offset_ms, start_ms, end_ms)
            .map_err(|_| "không còn file ghi âm để nghe lại".to_owned())
    })
    .await?;
    Ok(tauri::ipc::Response::new(bytes))
}

// ---------- F2: export ----------

/// The note as a plain-text recap to paste into chat or email.
#[tauri::command]
pub async fn meeting_recap(shared: State<'_, Shared>, id: String) -> Result<String, String> {
    let id = parse_id(&id)?;
    let md = read_small(&meeting_file(&shared.meetings_root(), &id, FileKind::Note));
    if md.trim().is_empty() {
        return Err("cuộc họp chưa có ghi chú".into());
    }
    Ok(mr_core::recap::recap_text(&md))
}

/// The note's action items as a Markdown checklist.
#[tauri::command]
pub async fn action_items(shared: State<'_, Shared>, id: String) -> Result<String, String> {
    let id = parse_id(&id)?;
    Ok(action_checklist(&read_small(&meeting_file(
        &shared.meetings_root(),
        &id,
        FileKind::Note,
    ))))
}

/// File name without characters that are invalid or special on macOS, Windows or Obsidian.
pub fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|#^[]".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed: String = joined
        .chars()
        .take(100)
        .collect::<String>()
        .trim_matches(['.', ' '])
        .to_owned();
    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if trimmed.is_empty() {
        "Cuộc họp".to_owned()
    } else if reserved {
        format!("Cuộc họp {trimmed}")
    } else {
        trimmed
    }
}

/// YAML front matter for Obsidian plus the note.
pub fn obsidian_markdown(meta: &MeetingMeta, note: &str) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    let names = &meta.speaker_names;
    let mut fm = format!(
        "---\ntitle: {}\ndate: {}\ntime: \"{}\"\ntype: meeting\nmeeting_type: {}\nparticipants: [{}, {}]\n",
        q(&meta.title),
        meta.started_at.format("%Y-%m-%d"),
        meta.started_at.format("%H:%M"),
        q(meta.meeting_type.label()),
        q(names.label(Speaker::Me)),
        q(names.label(Speaker::Others)),
    );
    if let Some(app) = &meta.source_app {
        fm.push_str(&format!("source: {}\n", q(app)));
    }
    fm.push_str("tags: [meeting]\n---\n\n");
    fm + note
}

/// The export folder from the settings, checked to exist.
fn export_dir(settings: &SettingsStore) -> Result<PathBuf, String> {
    let dir = settings.get().export_dir;
    if dir.is_empty() {
        return Err("chưa chọn thư mục xuất (Obsidian) trong “AI & cài đặt”".into());
    }
    let dir = PathBuf::from(dir);
    if !dir.is_absolute() || !dir.is_dir() {
        return Err("thư mục xuất không còn tồn tại, chọn lại trong “AI & cài đặt”".into());
    }
    Ok(dir)
}

/// Writes `name` in the export folder. An existing file is kept unless `overwrite`; then the
/// error is `EXISTS` so the UI can ask.
fn write_export(dir: &Path, name: &str, contents: &str, overwrite: bool) -> Result<String, String> {
    let path = dir.join(name);
    if overwrite {
        write_text_atomic(&path, contents)?;
    } else {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    "EXISTS".to_owned()
                } else {
                    format!("không ghi được file: {e}")
                }
            })?;
        if let Err(e) = f.write_all(contents.as_bytes()) {
            drop(f);
            let _ = std::fs::remove_file(&path);
            return Err(format!("không ghi được file: {e}"));
        }
    }
    Ok(path.to_string_lossy().into_owned())
}

/// Saves the note (with front matter) to the export folder; returns the file path.
#[tauri::command]
pub async fn export_note_to_folder(
    shared: State<'_, Shared>,
    settings: State<'_, SettingsStore>,
    id: String,
    overwrite: bool,
) -> Result<String, String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    let meta = read_meta(&root, &id)?;
    let note = read_small(&meeting_file(&root, &id, FileKind::Note));
    if note.is_empty() {
        return Err("chưa có ghi chú".into());
    }
    let dir = export_dir(&settings)?;
    let name = format!(
        "{} {}.md",
        meta.started_at.format("%Y-%m-%d %H%M"),
        safe_file_name(&meta.title)
    );
    write_export(&dir, &name, &obsidian_markdown(&meta, &note), overwrite)
}

/// Asks where to save (native dialog, opened here so the webview can never choose a path by
/// itself) and writes the note as a Word file. Returns the path, or `None` if cancelled.
#[tauri::command]
pub async fn export_note_docx(
    app: AppHandle,
    shared: State<'_, Shared>,
    id: String,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    let meta = read_meta(&root, &id)?;
    let note = read_small(&meeting_file(&root, &id, FileKind::Note));
    if note.is_empty() {
        return Err("chưa có ghi chú".into());
    }
    blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title("Lưu ghi chú thành file Word")
            .set_file_name(format!("{}.docx", safe_file_name(&meta.title)))
            .add_filter("Word", &["docx"])
            .blocking_save_file();
        let Some(picked) = picked else {
            return Ok(None);
        };
        let mut target = picked.into_path().map_err(|e| e.to_string())?;
        if !target
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("docx"))
        {
            target.set_extension("docx");
        }
        let bytes = crate::docx::markdown_to_docx(&note)?;
        let tmp = target.with_file_name(format!(
            ".{}.tmp",
            target
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default()
        ));
        let _ = std::fs::remove_file(&tmp);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|e| format!("không ghi được file: {e}"))?;
        std::fs::rename(&tmp, &target).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("không ghi được file: {e}")
        })?;
        Ok(Some(target.to_string_lossy().into_owned()))
    })
    .await
}

/// Asks for the export (Obsidian) folder with the native dialog and saves it in the settings.
#[tauri::command]
pub async fn pick_export_dir(
    app: AppHandle,
    settings: State<'_, SettingsStore>,
) -> Result<String, String> {
    use tauri_plugin_dialog::DialogExt;
    let handle = app.clone();
    let picked = blocking(move || {
        Ok(handle
            .dialog()
            .file()
            .set_title("Chọn thư mục lưu ghi chú")
            .blocking_pick_folder())
    })
    .await?;
    let Some(dir) = picked else {
        return Ok(settings.get().export_dir);
    };
    let dir = dir.into_path().map_err(|e| e.to_string())?;
    let saved = settings.update(|mut s| {
        s.export_dir = dir.to_string_lossy().into_owned();
        s
    })?;
    Ok(saved.export_dir)
}

/// Opens the system print dialog for the main window (the UI shows only the note when
/// printing); "Save as PDF" makes a PDF.
#[tauri::command]
pub async fn print_main(app: AppHandle) -> Result<(), String> {
    let w = app.get_webview_window("main").ok_or("không thấy cửa sổ")?;
    w.print().map_err(|e| e.to_string())
}

// ---------- F8: weekly digest ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Digest {
    week_start: String,
    key: String,
    markdown: String,
}

fn digest_for(root: &Path, monday: NaiveDate) -> String {
    let next = monday + Duration::days(7);
    let meetings: Vec<DigestMeeting> = all_meetings(root)
        .into_iter()
        .filter(|(_, m)| matches!(m.status, JobStatus::Done))
        .filter(|(_, m)| (monday..next).contains(&m.started_at.date_naive()))
        .filter_map(|(id, m)| {
            let note = read_small(&meeting_file(root, &id, FileKind::Note));
            (!note.is_empty()).then_some(DigestMeeting {
                title: m.title,
                started_at: m.started_at,
                note,
            })
        })
        .collect();
    render_digest(monday, &meetings)
}

/// Digest of the week containing `date` (YYYY-MM-DD; today if empty). Built on demand, not
/// stored (a copy would outlive the meetings it summarises).
#[tauri::command]
pub async fn weekly_digest(shared: State<'_, Shared>, date: String) -> Result<Digest, String> {
    let day = if date.is_empty() {
        chrono::Local::now().date_naive()
    } else {
        NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|_| "ngày không hợp lệ".to_owned())?
    };
    let monday = week_start(day);
    let root = shared.meetings_root();
    blocking(move || {
        let markdown = digest_for(&root, monday);
        let key = week_key(monday);
        Ok(Digest {
            week_start: monday.format("%Y-%m-%d").to_string(),
            key,
            markdown,
        })
    })
    .await
}

/// Saves the week's digest to the export folder.
#[tauri::command]
pub async fn export_digest_to_folder(
    shared: State<'_, Shared>,
    settings: State<'_, SettingsStore>,
    week_start: String,
    overwrite: bool,
) -> Result<String, String> {
    let monday = NaiveDate::parse_from_str(&week_start, "%Y-%m-%d")
        .map_err(|_| "ngày không hợp lệ".to_owned())?;
    if monday.weekday() != chrono::Weekday::Mon {
        return Err("ngày không hợp lệ".into());
    }
    let dir = export_dir(&settings)?;
    let root = shared.meetings_root();
    let markdown = blocking(move || Ok(digest_for(&root, monday))).await?;
    let fm = format!(
        "---\ntype: weekly-digest\nweek: {}\ntags: [meeting, digest]\n---\n\n",
        week_key(monday)
    );
    write_export(
        &dir,
        &format!("Tổng hợp họp {}.md", week_key(monday)),
        &(fm + &markdown),
        overwrite,
    )
}

// ---------- F3: questions ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingAnswer {
    answer: String,
    /// HH:MM:SS marks the answer is based on.
    times: Vec<String>,
}

/// Answers a question about one meeting with the local LLM (never a remote model).
#[tauri::command]
pub async fn ask_meeting(
    shared: State<'_, Shared>,
    settings: State<'_, SettingsStore>,
    id: String,
    question: String,
) -> Result<MeetingAnswer, String> {
    let id = parse_id(&id)?;
    if question.chars().count() > mr_ai::qa::MAX_QUESTION_CHARS {
        return Err("câu hỏi quá dài".into());
    }
    // like the job queue: no LLM while recording (memory pressure drops audio)
    if shared.is_recording() {
        return Err("đang ghi âm, hỏi lại sau khi dừng ghi".into());
    }
    let root = shared.meetings_root();
    let model = settings.get().llm_model;
    blocking(move || {
        let meta = read_meta(&root, &id)?;
        let note = read_small(&meeting_file(&root, &id, FileKind::Note));
        let transcript = relabel_plain_text(
            &read_small(&meeting_file(&root, &id, FileKind::TranscriptTxt)),
            &meta.speaker_names,
        );
        if transcript.trim().is_empty() && note.trim().is_empty() {
            return Err("cuộc họp chưa có transcript".into());
        }
        let mut client = OllamaClient::new(&model, DEFAULT_PORT).map_err(|e| e.to_string())?;
        crate::jobs::ensure_ollama(&client)
            .map_err(|_| format!("Ollama chưa chạy hoặc chưa có model {model}"))?;
        let a = mr_ai::qa::ask(&note, &transcript, &question, &mut client)
            .map_err(|e| e.to_string())?;
        Ok(MeetingAnswer {
            answer: a.tra_loi,
            times: a.moc_thoi_gian,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_file_name("Họp: sprint/49 #1?"), "Họp sprint 49 1");
        assert_eq!(safe_file_name(" .. "), "Cuộc họp");
        assert_eq!(safe_file_name(&"a".repeat(300)).chars().count(), 100);
        assert_eq!(safe_file_name("con"), "Cuộc họp con");
        assert_eq!(safe_file_name("LPT1.txt"), "Cuộc họp LPT1.txt");
        assert_eq!(safe_file_name("Console"), "Console");
    }

    #[test]
    fn export_refuses_to_overwrite_unless_asked() {
        let dir = tempfile::tempdir().unwrap();
        write_export(dir.path(), "a.md", "1", false).unwrap();
        assert_eq!(
            write_export(dir.path(), "a.md", "2", false).unwrap_err(),
            "EXISTS"
        );
        write_export(dir.path(), "a.md", "3", true).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.md")).unwrap(),
            "3"
        );
    }

    #[test]
    fn front_matter_is_quoted() {
        let meta: MeetingMeta = serde_json::from_value(serde_json::json!({
            "id": "2026-12-05_143000_x", "title": "A \"b\"\n---", "started_at": "2026-12-05T14:30:00+07:00",
            "origin": "manual", "status": {"state": "done"}, "source_app": "Zoom"
        }))
        .unwrap();
        let md = obsidian_markdown(&meta, "# A\n");
        assert!(
            md.starts_with(
                "---\ntitle: \"A \\\"b\\\"\\n---\"\ndate: 2026-12-05\ntime: \"14:30\"\n"
            ),
            "{md}"
        );
        assert!(
            md.contains("source: \"Zoom\"\n") && md.ends_with("---\n\n# A\n"),
            "{md}"
        );
    }
}
