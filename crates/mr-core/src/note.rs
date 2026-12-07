//! Renders the final Vietnamese `note.md` from the LLM summary.
//!
//! The layout is fixed in Rust (not left to the LLM) so every note looks the
//! same. The title and every LLM-derived string are flattened and passed
//! through [`escape_md_inline`], so transcript or model content cannot inject
//! headings, lists, links, images, HTML or table cells into the note.

use chrono::{DateTime, FixedOffset};

use crate::clock::Millis;
use crate::mapreduce::MapResult;
use crate::template::SummaryOptions;
use crate::transcript::Speaker;

/// Everything needed to render a note.
#[derive(Debug, Clone, PartialEq)]
pub struct MeetingNote {
    pub title: String,
    /// Local start time (with the user's UTC offset).
    pub started_at: DateTime<FixedOffset>,
    pub duration_ms: Millis,
    pub summary: MapResult,
    /// Template and speaker names.
    pub options: SummaryOptions,
}

/// Placeholder for an empty section.
pub const EMPTY_SECTION: &str = "_Không có._";
/// Placeholder for a missing table value.
pub const MISSING_CELL: &str = "—";
/// Title used when the meeting title is blank.
pub const DEFAULT_TITLE: &str = "Cuộc họp";

/// Escapes text for use inline in Markdown: backslash first, then
/// `` ` * _ [ ] ( ) ! < > # | ~ & ``, plus a leading `+`, `-`, `=` or
/// `<digits>.` that would start a list, setext heading or rule. URL schemes
/// are defanged (`://` -> `[:]//`) so renderers do not autolink them.
/// Input should already be a single line.
pub fn escape_md_inline(text: &str) -> String {
    const SPECIAL: &[char] = &[
        '\\', '`', '*', '_', '[', ']', '(', ')', '!', '<', '>', '#', '|', '~', '&',
    ];
    let defanged = text.replace("://", "[:]//");
    let mut out = String::with_capacity(defanged.len() + 8);
    for c in defanged.chars() {
        if SPECIAL.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    if out.starts_with(['+', '-', '=']) {
        out.insert(0, '\\');
    } else {
        let digits = out.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && out[digits..].starts_with('.') {
            out.insert(digits, '\\');
        }
    }
    out
}

/// Human-readable Vietnamese duration: `45 giây`, `12 phút`, `1 giờ`,
/// `1 giờ 5 phút` (seconds are dropped once past a minute).
pub fn format_duration(ms: Millis) -> String {
    let secs = ms / 1000;
    let (h, m) = (secs / 3600, (secs / 60) % 60);
    match (h, m) {
        (0, 0) => format!("{secs} giây"),
        (0, m) => format!("{m} phút"),
        (h, 0) => format!("{h} giờ"),
        (h, m) => format!("{h} giờ {m} phút"),
    }
}

/// Renders the note as Markdown.
/// Longest title made from a topic, in characters.
pub const MAX_AUTO_TITLE_CHARS: usize = 80;

/// A meeting title made from the note's first main topic: one line, no list marker or
/// final full stop, first letter upper-case, cut at a word boundary (with "…") when long.
/// `None` when nothing usable is left.
pub fn title_from_topic(topic: &str) -> Option<String> {
    let flat = topic.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = flat
        .trim_start_matches(['-', '*', '•', '#', ' '])
        .trim_end_matches(['.', ';', ':', ' '])
        .trim();
    if t.chars().count() < 3 || t.chars().any(char::is_control) {
        return None;
    }
    let mut chars = t.chars();
    let first = chars.next()?;
    let t: String = first.to_uppercase().chain(chars).collect();
    if t.chars().count() <= MAX_AUTO_TITLE_CHARS {
        return Some(t);
    }
    let cut: String = t.chars().take(MAX_AUTO_TITLE_CHARS - 1).collect();
    let cut = cut.rsplit_once(' ').map(|(head, _)| head).unwrap_or(&cut);
    Some(format!("{}…", cut.trim_end_matches([',', ' '])))
}

pub fn render_note(note: &MeetingNote) -> String {
    let s = &note.summary;
    let title = one_line(&note.title);
    let title = if title.is_empty() {
        DEFAULT_TITLE.to_string()
    } else {
        escape_md_inline(&title)
    };
    let mut out = format!(
        "# {title}\n\n\
- **Thời gian:** {}\n\
- **Thời lượng:** {}\n\
- **Thành phần:** {}, {}\n",
        note.started_at.format("%d/%m/%Y %H:%M"),
        format_duration(note.duration_ms),
        escape_md_inline(note.options.speakers.label(Speaker::Me)),
        escape_md_inline(note.options.speakers.label(Speaker::Others)),
    );
    if note.options.meeting_type != Default::default() {
        out.push_str(&format!(
            "- **Loại cuộc họp:** {}\n",
            note.options.meeting_type.label()
        ));
    }

    let summary: Vec<String> = s
        .tom_tat
        .lines()
        .map(one_line)
        .filter(|l| !l.is_empty())
        .map(|l| escape_md_inline(&l))
        .collect();
    section(
        &mut out,
        "Tóm tắt",
        if summary.is_empty() {
            EMPTY_SECTION.to_string()
        } else {
            summary.join("\n")
        },
    );
    if let Some(heading) = note.options.meeting_type.extra_heading() {
        section(&mut out, heading, bullets(&s.muc_rieng));
    }
    section(&mut out, "Chủ đề chính", bullets(&s.chu_de));
    if let Some(details) = topic_details(&s.noi_dung) {
        section(&mut out, DETAIL_HEADING, details);
    }
    section(&mut out, "Quyết định", bullets(&s.quyet_dinh));
    section(&mut out, "Việc cần làm", action_table(s));
    section(&mut out, "Câu hỏi còn mở", bullets(&s.cau_hoi_mo));
    out
}

/// Heading of the topic-by-topic section (left out when the model gave none).
pub const DETAIL_HEADING: &str = "Nội dung chi tiết";

/// `### topic` followed by its points as bullets; `None` when there is nothing to show.
fn topic_details(topics: &[crate::mapreduce::TopicNotes]) -> Option<String> {
    let parts: Vec<String> = topics
        .iter()
        .filter_map(|t| {
            let mut lines: Vec<String> = bullet_lines(&t.y, "- ");
            let agreed = bullet_lines(&t.chot, "  - ");
            if !agreed.is_empty() {
                lines.push(format!("- **{AGREED_LABEL}:**"));
                lines.extend(agreed);
            }
            let name = one_line(&t.chu_de);
            (!lines.is_empty() && !name.is_empty())
                .then(|| format!("### {}\n\n{}", escape_md_inline(&name), lines.join("\n")))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// Label of the per-topic list of what was agreed.
pub const AGREED_LABEL: &str = "Đã chốt";

/// Non-empty items as escaped one-line bullets starting with `marker`.
fn bullet_lines(items: &[String], marker: &str) -> Vec<String> {
    items
        .iter()
        .map(|i| one_line(i))
        .filter(|i| !i.is_empty())
        .map(|i| format!("{marker}{}", escape_md_inline(&i)))
        .collect()
}

fn section(out: &mut String, heading: &str, body: String) {
    out.push_str(&format!("\n## {heading}\n\n{body}\n"));
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bullets(items: &[String]) -> String {
    let lines = bullet_lines(items, "- ");
    if lines.is_empty() {
        EMPTY_SECTION.to_string()
    } else {
        lines.join("\n")
    }
}

fn cell(text: Option<&str>) -> String {
    let t = one_line(text.unwrap_or_default());
    if t.is_empty() {
        MISSING_CELL.to_string()
    } else {
        escape_md_inline(&t)
    }
}

fn action_table(s: &MapResult) -> String {
    if s.viec_can_lam.is_empty() {
        return EMPTY_SECTION.to_string();
    }
    let mut t = String::from("| Việc | Người phụ trách | Hạn |\n|---|---|---|");
    for a in &s.viec_can_lam {
        t.push_str(&format!(
            "\n| {} | {} | {} |",
            cell(Some(&a.viec)),
            cell(a.nguoi_phu_trach.as_deref()),
            cell(a.han.as_deref())
        ));
    }
    t
}

/// `## heading` sections of a note (as written by [`render_note`] or edited by the user):
/// (heading, body without surrounding blank lines). Text before the first section is skipped.
pub fn note_sections(md: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in md.lines() {
        if let Some(h) = line.strip_prefix("## ") {
            out.push((h.trim().to_owned(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    for (_, body) in &mut out {
        *body = body.trim().to_owned();
    }
    out
}

/// Body of the first section named `heading` (empty if missing or a placeholder).
pub fn section_body(md: &str, heading: &str) -> String {
    note_sections(md)
        .into_iter()
        .find(|(h, _)| h == heading)
        .map(|(_, b)| if b == EMPTY_SECTION { String::new() } else { b })
        .unwrap_or_default()
}

/// `- item` lines of a section body (Markdown kept as is).
pub fn bullet_items(body: &str) -> Vec<String> {
    body.lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("- ")
                .or_else(|| l.trim().strip_prefix("* "))
        })
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Rows of the action table: (task, owner, deadline) as Markdown, `None` for [`MISSING_CELL`].
/// Bullet lines (if the user rewrote the table as a list) count as tasks without owner.
pub fn action_rows(body: &str) -> Vec<(String, Option<String>, Option<String>)> {
    let mut rows = Vec::new();
    for line in body.lines().map(str::trim) {
        if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            let item = item
                .trim_start_matches("[ ] ")
                .trim_start_matches("[x] ")
                .trim();
            if !item.is_empty() {
                rows.push((item.to_owned(), None, None));
            }
            continue;
        }
        if !line.starts_with('|') {
            continue;
        }
        let cells = split_row(line);
        // header and separator rows
        if cells
            .first()
            .is_some_and(|c| c == "Việc" || c.chars().all(|ch| ch == '-' || ch == ':'))
        {
            continue;
        }
        let get = |i: usize| {
            cells
                .get(i)
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty() && c != MISSING_CELL)
        };
        if let Some(task) = get(0) {
            rows.push((task, get(1), get(2)));
        }
    }
    rows
}

/// Splits a Markdown table row on `|` not escaped by a backslash.
fn split_row(line: &str) -> Vec<String> {
    let inner = line.trim().trim_start_matches('|');
    let inner = inner
        .strip_suffix('|')
        .filter(|s| !s.ends_with('\\'))
        .unwrap_or(inner);
    let mut cells = vec![String::new()];
    let mut escaped = false;
    for c in inner.chars() {
        if c == '|' && !escaped {
            cells.push(String::new());
        } else if let Some(cur) = cells.last_mut() {
            cur.push(c);
        }
        escaped = c == '\\' && !escaped;
    }
    cells.into_iter().map(|c| c.trim().to_owned()).collect()
}

/// The note's action items as a Markdown checklist (`- [ ] task — @owner (hạn: x)`).
pub fn action_checklist(md: &str) -> String {
    action_rows(&section_body(md, "Việc cần làm"))
        .into_iter()
        .map(|(task, owner, due)| {
            let mut line = format!("- [ ] {task}");
            if let Some(o) = owner {
                line.push_str(&format!(" — @{o}"));
            }
            if let Some(d) = due {
                line.push_str(&format!(" (hạn: {d})"));
            }
            line.push('\n');
            line
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_from_topic_cleans_and_caps() {
        assert_eq!(
            title_from_topic("- kế hoạch sprint 49.").as_deref(),
            Some("Kế hoạch sprint 49")
        );
        assert_eq!(
            title_from_topic("  đánh giá\n  nhà cung cấp  ").as_deref(),
            Some("Đánh giá nhà cung cấp")
        );
        assert_eq!(title_from_topic(" . "), None);
        let long = "thảo luận ".repeat(20);
        let t = title_from_topic(&long).unwrap();
        assert!(t.chars().count() <= MAX_AUTO_TITLE_CHARS && t.ends_with('…'));
        assert!(!t.contains("  "));
    }
    use crate::mapreduce::ActionItem;
    use chrono::TimeZone;

    fn at() -> DateTime<FixedOffset> {
        FixedOffset::east_opt(7 * 3600)
            .and_then(|tz| tz.with_ymd_and_hms(2026, 12, 4, 14, 30, 0).single())
            .unwrap_or_else(|| panic!("bad date"))
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(0), "0 giây");
        assert_eq!(format_duration(45_999), "45 giây");
        assert_eq!(format_duration(60_000), "1 phút");
        assert_eq!(format_duration(12 * 60_000 + 59_000), "12 phút");
        assert_eq!(format_duration(3_600_000), "1 giờ");
        assert_eq!(format_duration(3_600_000 + 5 * 60_000), "1 giờ 5 phút");
    }

    #[test]
    fn empty_summary_renders_placeholders() {
        let out = render_note(&MeetingNote {
            title: "  ".into(),
            started_at: at(),
            duration_ms: 30_000,
            summary: MapResult::default(),
            options: Default::default(),
        });
        assert!(out.starts_with("# Cuộc họp\n"));
        assert_eq!(out.matches(EMPTY_SECTION).count(), 5);
        assert!(!out.contains("| Việc |"));
    }

    #[test]
    fn table_cells_are_escaped_and_flattened() {
        let out = render_note(&MeetingNote {
            title: "A\nB".into(),
            started_at: at(),
            duration_ms: 0,
            summary: MapResult {
                viec_can_lam: vec![ActionItem {
                    viec: "Sửa a|b\nngay".into(),
                    nguoi_phu_trach: Some("An | Bình".into()),
                    han: None,
                }],
                ..Default::default()
            },
            options: Default::default(),
        });
        assert!(out.starts_with("# A B\n"));
        assert!(out.contains("| Sửa a\\|b ngay | An \\| Bình | — |"));
    }

    #[test]
    fn escape_md_inline_cases() {
        assert_eq!(escape_md_inline("bình thường"), "bình thường");
        assert_eq!(
            escape_md_inline("![](http://x)"),
            "\\!\\[\\]\\(http\\[:\\]//x\\)"
        );
        assert_eq!(
            escape_md_inline("<img src=x onerror=alert(1)>"),
            "\\<img src=x onerror=alert\\(1\\)\\>"
        );
        assert_eq!(
            escape_md_inline("[a](javascript:alert(1))"),
            "\\[a\\]\\(javascript:alert\\(1\\)\\)"
        );
        assert_eq!(escape_md_inline("## Fake"), "\\#\\# Fake");
        assert_eq!(escape_md_inline("a\\|b"), "a\\\\\\|b");
        assert_eq!(escape_md_inline("- item"), "\\- item");
        assert_eq!(escape_md_inline("+ item"), "\\+ item");
        assert_eq!(escape_md_inline("=== x"), "\\=== x");
        assert_eq!(escape_md_inline("12. item"), "12\\. item");
        assert_eq!(escape_md_inline("v1.2 a-b 3.5"), "v1.2 a-b 3.5");
        assert_eq!(
            escape_md_inline("*x* _y_ `z` ~w~ &amp;"),
            "\\*x\\* \\_y\\_ \\`z\\` \\~w\\~ \\&amp;"
        );
    }

    #[test]
    fn injected_content_cannot_create_markdown_structure() {
        let evil =
            "x\n## Fake\n![](http://x) <img src=x onerror=alert(1)> [a](javascript:alert(1)) a\\|b";
        let out = render_note(&MeetingNote {
            title: evil.into(),
            started_at: at(),
            duration_ms: 0,
            summary: MapResult {
                noi_dung: Vec::new(),
                tom_tat: format!("Dòng 1\n- giả list\n{evil}"),
                quyet_dinh: vec![evil.into()],
                viec_can_lam: vec![ActionItem {
                    viec: evil.into(),
                    nguoi_phu_trach: Some(evil.into()),
                    han: Some(evil.into()),
                }],
                cau_hoi_mo: vec![evil.into()],
                chu_de: vec![evil.into()],
                muc_rieng: vec![],
            },
            options: Default::default(),
        });
        let headings: Vec<&str> = out.lines().filter(|l| l.starts_with('#')).collect();
        assert_eq!(
            headings.len(),
            6,
            "only the fixed title + 5 sections may be headings: {headings:?}"
        );
        assert!(!out.contains("## Fake"));
        assert!(!out.contains("://"));
        assert!(!out.contains("!["));
        assert!(!out.contains(" <img"));
        assert!(!out.contains("](javascript"));
        assert!(!out.lines().any(|l| l.starts_with("- giả")));
        // the action table row must still have exactly 3 cells
        let row = out
            .lines()
            .find(|l| l.starts_with("| x"))
            .unwrap_or_default();
        let unescaped_pipes = row
            .char_indices()
            .filter(|(i, c)| {
                *c == '|'
                    && (*i == 0
                        || row[..*i].chars().rev().take_while(|c| *c == '\\').count() % 2 == 0)
            })
            .count();
        assert_eq!(unescaped_pipes, 4, "{row}");
    }

    #[test]
    fn mentions_both_participants() {
        let out = render_note(&MeetingNote {
            title: "x".into(),
            started_at: at(),
            duration_ms: 0,
            summary: MapResult::default(),
            options: Default::default(),
        });
        assert!(out.contains(&format!(
            "{}, {}",
            Speaker::Me.label(),
            Speaker::Others.label()
        )));
    }

    #[test]
    fn snapshot_full_note() {
        let note = MeetingNote {
            title: "Sprint planning tuần 49".into(),
            started_at: at(),
            duration_ms: 3_600_000 + 5 * 60_000 + 10_000,
            summary: MapResult {
                noi_dung: Vec::new(),
                tom_tat: "Nhóm thống nhất phạm vi sprint và kế hoạch release.\nCần chốt thêm về migration.".into(),
                quyet_dinh: vec!["Release vào thứ Sáu".into(), "Dùng Rust cho backend".into()],
                viec_can_lam: vec![
                    ActionItem { viec: "Viết test cho API login".into(), nguoi_phu_trach: Some("Đức".into()), han: Some("thứ Hai".into()) },
                    ActionItem { viec: "Cập nhật tài liệu".into(), nguoi_phu_trach: None, han: None },
                ],
                cau_hoi_mo: vec![],
                chu_de: vec!["Sprint scope".into(), "CI/CD pipeline".into()],
                muc_rieng: vec![],
            },
            options: Default::default(),
        };
        insta::assert_snapshot!(render_note(&note));
    }

    #[test]
    fn checklist_from_rendered_and_edited_notes() {
        let note = MeetingNote {
            title: "T".into(),
            started_at: at(),
            duration_ms: 0,
            summary: MapResult {
                viec_can_lam: vec![
                    ActionItem {
                        viec: "Sửa a|b".into(),
                        nguoi_phu_trach: Some("An".into()),
                        han: None,
                    },
                    ActionItem {
                        viec: "Viết test".into(),
                        nguoi_phu_trach: None,
                        han: Some("thứ Hai".into()),
                    },
                ],
                ..MapResult::default()
            },
            options: Default::default(),
        };
        let md = render_note(&note);
        assert_eq!(
            action_checklist(&md),
            "- [ ] Sửa a\\|b — @An\n- [ ] Viết test (hạn: thứ Hai)\n"
        );
        let edited = "# T\n\n## Việc cần làm\n\n- Gọi khách\n\n## Câu hỏi còn mở\n\n- Ai?\n";
        assert_eq!(action_checklist(edited), "- [ ] Gọi khách\n");
        assert_eq!(
            bullet_items(&section_body(edited, "Câu hỏi còn mở")),
            vec!["Ai?"]
        );
        assert_eq!(action_checklist("# Trống\n"), "");
        assert_eq!(
            section_body(
                &render_note(&MeetingNote {
                    summary: MapResult::default(),
                    ..note
                }),
                "Quyết định"
            ),
            ""
        );
    }
}
