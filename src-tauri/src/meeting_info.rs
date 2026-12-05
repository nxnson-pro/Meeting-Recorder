//! Title, note template and speaker names of one meeting (F5, F6).

use std::path::Path;

use mr_core::job::JobStatus;
use mr_core::meeting_id::{meeting_file, FileKind, MeetingId};
use mr_core::note::escape_md_inline;
use mr_core::template::MeetingType;
use mr_core::transcript::{clean_speaker_name, Speaker, SpeakerNames};
use serde::Deserialize;
use tauri::State;

use crate::commands::{parse_id, write_text_atomic};
use crate::controller::Shared;
use crate::jobs::JobQueue;
use crate::recording::update_meta_info;

/// Longest meeting title kept, in characters.
pub const MAX_TITLE_CHARS: usize = 120;

/// A clean speaker name (see [`clean_speaker_name`]).
pub fn clean_name(s: &str) -> String {
    clean_speaker_name(s)
}

fn clean_title(s: &str) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    flat.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingInfoPatch {
    pub title: Option<String>,
    pub meeting_type: Option<MeetingType>,
    pub speaker_names: Option<SpeakerNames>,
}

/// Changes title, template and/or speaker names. The note's title and participants lines
/// are updated in place; a new template applies when the note is made again.
#[tauri::command]
pub async fn set_meeting_info(
    shared: State<'_, Shared>,
    jobs: State<'_, JobQueue>,
    id: String,
    patch: MeetingInfoPatch,
) -> Result<(), String> {
    let id = parse_id(&id)?;
    let root = shared.meetings_root();
    if jobs.busy().as_deref() == Some(id.as_str()) {
        return Err("cuộc họp đang được xử lý, đợi xong rồi sửa".into());
    }
    let meta = update_meta_info(&root, &id, |meta| {
        if matches!(meta.status, JobStatus::Recording) {
            return Err("cuộc họp đang ghi âm".into());
        }
        if let Some(t) = patch.title {
            let t = clean_title(&t);
            if t.is_empty() {
                return Err("tên cuộc họp không được để trống".into());
            }
            meta.title = t;
        }
        if let Some(t) = patch.meeting_type {
            meta.meeting_type = t;
        }
        if let Some(n) = patch.speaker_names {
            meta.speaker_names = SpeakerNames {
                me: clean_name(&n.me),
                others: clean_name(&n.others),
            };
        }
        Ok(())
    })?;
    update_note_header(&root, &id, &meta.title, &meta.speaker_names)
}

/// Rewrites the `# title` line and the participants line of note.md, if it exists.
fn update_note_header(
    root: &Path,
    id: &MeetingId,
    title: &str,
    names: &SpeakerNames,
) -> Result<(), String> {
    let path = meeting_file(root, id, FileKind::Note);
    let Ok(note) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let updated = note_with_header(&note, title, names);
    if updated == note {
        return Ok(());
    }
    write_text_atomic(&path, &updated)
}

const PARTICIPANTS: &str = "- **Thành phần:** ";

fn note_with_header(note: &str, title: &str, names: &SpeakerNames) -> String {
    let mut out = String::with_capacity(note.len() + 64);
    let mut title_done = false;
    let mut people_done = false;
    for line in note.split_inclusive('\n') {
        let nl = if line.ends_with('\n') { "\n" } else { "" };
        if !title_done && line.starts_with("# ") {
            title_done = true;
            out.push_str(&format!("# {}{nl}", escape_md_inline(title)));
        } else if !people_done && line.starts_with(PARTICIPANTS) {
            people_done = true;
            out.push_str(&format!(
                "{PARTICIPANTS}{}, {}{nl}",
                escape_md_inline(names.label(Speaker::Me)),
                escape_md_inline(names.label(Speaker::Others))
            ));
        } else {
            out.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_lines_are_replaced_once_and_escaped() {
        let note = "# Cuộc họp Zoom\n\n- **Thời gian:** x\n- **Thành phần:** Tôi, Người khác\n\n## Tóm tắt\n\n# không phải tiêu đề\n";
        let names = SpeakerNames {
            me: "Sơn".into(),
            others: "Khách *VIP*".into(),
        };
        let out = note_with_header(note, "Họp #1", &names);
        assert!(out.starts_with("# Họp \\#1\n"), "{out}");
        assert!(
            out.contains("- **Thành phần:** Sơn, Khách \\*VIP\\*\n"),
            "{out}"
        );
        assert!(out.ends_with("# không phải tiêu đề\n"));
    }

    #[test]
    fn titles_are_flattened_and_capped() {
        assert_eq!(clean_title(" a\n b\t"), "a b");
        assert_eq!(
            clean_title(&"x".repeat(500)).chars().count(),
            MAX_TITLE_CHARS
        );
    }
}
