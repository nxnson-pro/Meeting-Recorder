//! Plain-text recap to paste into chat or email, built from `note.md` (so the user's
//! edits to the note are kept):
//!
//! ```text
//! RECAP MEETING 04/12/2026 - Discount, Nội dung xuất hóa đơn
//! Dạ em gửi lại recap cuộc họp có các points sau, mọi người xem giúp em có thiếu ý nào không ạ.
//!
//! 1. DISCOUNT
//!
//! * ý chính
//!    * ý phụ
//! * Đã chốt:
//!    * giảm 5% cho đơn trên 100 triệu
//!
//! 2. ACTION ITEMS
//!
//! * Anh Trung: gửi báo giá (hạn: thứ 6)
//!
//! 3. CHƯA CHỐT
//!
//! * câu hỏi còn mở
//! ```

use crate::note::{action_rows, note_sections, AGREED_LABEL, DETAIL_HEADING, EMPTY_SECTION};

/// Opening line under the title.
pub const RECAP_INTRO: &str =
    "Dạ em gửi lại recap cuộc họp có các points sau, mọi người xem giúp em có thiếu ý nào không ạ.";

/// Most topics listed in the title line.
const MAX_TITLE_TOPICS: usize = 5;

/// Sections the recap handles itself; any other section (the meeting type's extra
/// section, or one the user added) is copied as its own numbered part.
const KNOWN: &[&str] = &[
    "Tóm tắt",
    "Chủ đề chính",
    DETAIL_HEADING,
    "Quyết định",
    "Việc cần làm",
    "Câu hỏi còn mở",
];

/// A bullet and its depth (0 = top level).
type Point = (usize, String);

/// The recap text for a note. Old notes without the topic-by-topic section fall back to
/// the summary, one point per sentence.
pub fn recap_text(note_md: &str) -> String {
    let sections = note_sections(note_md);
    let body = |name: &str| {
        sections
            .iter()
            .find(|(h, _)| h == name)
            .map(|(_, b)| b.as_str())
            .filter(|b| *b != EMPTY_SECTION)
            .unwrap_or("")
    };

    let topics: Vec<String> = points(body("Chủ đề chính"))
        .into_iter()
        .filter(|(depth, _)| *depth == 0)
        .map(|(_, t)| t)
        .take(MAX_TITLE_TOPICS)
        .collect();
    let mut title = String::from("RECAP MEETING");
    if let Some(date) = meeting_date(note_md) {
        title.push(' ');
        title.push_str(&date);
    }
    if !topics.is_empty() {
        title.push_str(" - ");
        title.push_str(&topics.join(", "));
    }

    let mut parts: Vec<(String, Vec<Point>)> = detail_topics(body(DETAIL_HEADING));
    if parts.is_empty() {
        let summary: Vec<Point> = sentences(body("Tóm tắt"))
            .into_iter()
            .map(|s| (0, s))
            .collect();
        if !summary.is_empty() {
            parts.push(("Tóm tắt".into(), summary));
        }
    }
    for (heading, text) in &sections {
        if !KNOWN.contains(&heading.as_str()) {
            let items = points(text);
            if !items.is_empty() {
                parts.push((plain(heading), items));
            }
        }
    }
    // Decisions sit under their topic when the note has them there; otherwise (older
    // notes) they get a part of their own.
    let agreed_label = format!("{AGREED_LABEL}:");
    let per_topic = parts
        .iter()
        .any(|(_, items)| items.iter().any(|(_, t)| *t == agreed_label));
    let decided = points(body("Quyết định"));
    if !decided.is_empty() && !per_topic {
        parts.push((AGREED_LABEL.into(), decided));
    }
    let actions: Vec<Point> = action_rows(body("Việc cần làm"))
        .into_iter()
        .map(|(task, owner, due)| {
            let mut line = match owner {
                Some(o) => format!("{}: {}", plain(&o), plain(&task)),
                None => plain(&task),
            };
            if let Some(d) = due {
                line.truncate(line.trim_end_matches('.').len());
                line.push_str(&format!(" (hạn: {})", plain(&d)));
            }
            (0, line)
        })
        .collect();
    if !actions.is_empty() {
        parts.push(("Action items".into(), actions));
    }
    let open = points(body("Câu hỏi còn mở"));
    if !open.is_empty() {
        parts.push(("Chưa chốt".into(), open));
    }

    let mut out = format!("{title}\n{RECAP_INTRO}\n");
    for (n, (heading, items)) in parts.iter().enumerate() {
        out.push_str(&format!("\n{}. {}\n\n", n + 1, heading.to_uppercase()));
        for (depth, text) in items {
            out.push_str(&"   ".repeat(*depth));
            out.push_str("* ");
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}

/// `dd/mm/yyyy` from the note's `- **Thời gian:** dd/mm/yyyy HH:MM` line.
fn meeting_date(md: &str) -> Option<String> {
    md.lines()
        .find_map(|l| l.trim().strip_prefix("- **Thời gian:**"))
        .and_then(|rest| rest.split_whitespace().next())
        .filter(|d| d.len() == 10 && d.chars().all(|c| c.is_ascii_digit() || c == '/'))
        .map(str::to_owned)
}

/// `### topic` blocks of the detail section with their bullets.
fn detail_topics(body: &str) -> Vec<(String, Vec<Point>)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in body.lines() {
        if let Some(h) = line.trim().strip_prefix("### ") {
            out.push((plain(h), String::new()));
        } else if let Some((_, text)) = out.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    out.into_iter()
        .map(|(h, text)| (h, points(&text)))
        .filter(|(h, items)| !h.is_empty() && !items.is_empty())
        .collect()
}

/// Bullet lines (`-`, `*`, `+`, or a checkbox) as plain text with their depth
/// (2+ spaces of indent per level); other non-empty lines count as top-level points.
fn points(body: &str) -> Vec<Point> {
    body.lines()
        .filter(|l| !l.trim().is_empty() && l.trim() != EMPTY_SECTION)
        .filter(|l| !l.trim_start().starts_with('|') && !l.trim_start().starts_with('#'))
        .map(|l| {
            let indent = l.len() - l.trim_start().len();
            let t = l.trim();
            let (depth, t) = match ["- ", "* ", "+ "].iter().find_map(|m| t.strip_prefix(m)) {
                Some(rest) => ((indent / 2).min(3), rest),
                None => (0, t),
            };
            let t = t
                .trim_start_matches("[ ] ")
                .trim_start_matches("[x] ")
                .trim();
            (depth, plain(t))
        })
        .filter(|(_, t)| !t.is_empty())
        .collect()
}

/// Summary text split into sentences.
fn sentences(body: &str) -> Vec<String> {
    let text = plain(&body.split_whitespace().collect::<Vec<_>>().join(" "));
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?') && chars.peek().is_none_or(|n| *n == ' ') {
            let s = cur.trim().trim_end_matches('.').trim().to_owned();
            if !s.is_empty() {
                out.push(s);
            }
            cur.clear();
        }
    }
    let rest = cur.trim();
    if !rest.is_empty() {
        out.push(rest.to_owned());
    }
    out
}

/// Markdown written by the note renderer back to plain text: drops the escaping
/// backslashes, the URL defanging and `**` / `__` emphasis.
pub fn plain(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut chars = md.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&next) = chars.peek() {
                if next.is_ascii_punctuation() {
                    out.push(next);
                    chars.next();
                    continue;
                }
            }
        }
        out.push(c);
    }
    out.replace("[:]//", "://")
        .replace("**", "")
        .replace("__", "")
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapreduce::{ActionItem, MapResult, TopicNotes};
    use crate::note::{render_note, MeetingNote};
    use chrono::{FixedOffset, TimeZone};

    fn note(summary: MapResult) -> String {
        let started_at = FixedOffset::east_opt(7 * 3600)
            .and_then(|tz| tz.with_ymd_and_hms(2026, 12, 4, 9, 0, 0).single())
            .unwrap_or_else(|| panic!("bad date"));
        render_note(&MeetingNote {
            title: "Họp AF".into(),
            started_at,
            duration_ms: 1_800_000,
            summary,
            options: Default::default(),
        })
    }

    fn full() -> MapResult {
        MapResult {
            tom_tat: "Hai bên thống nhất discount. Còn chờ AF xác nhận.".into(),
            chu_de: vec!["Discount".into(), "Nội dung xuất hóa đơn".into()],
            noi_dung: vec![
                TopicNotes {
                    chu_de: "Discount (giảm 5%)".into(),
                    y: vec![
                        "AF muốn giảm 5% cho đơn > 100 triệu".into(),
                        "Áp dụng từ Q1".into(),
                    ],
                    chot: vec!["Chốt mức 5%".into()],
                },
                TopicNotes {
                    chu_de: "Nội dung xuất hóa đơn".into(),
                    y: vec!["Ghi rõ ĐVT/Số lượng".into()],
                    ..Default::default()
                },
            ],
            quyet_dinh: vec!["Chốt mức 5%".into()],
            viec_can_lam: vec![
                ActionItem {
                    viec: "Gửi báo giá mới.".into(),
                    nguoi_phu_trach: Some("Anh Trung".into()),
                    han: Some("thứ 6".into()),
                },
                ActionItem {
                    viec: "Cập nhật hợp đồng".into(),
                    nguoi_phu_trach: None,
                    han: None,
                },
            ],
            cau_hoi_mo: vec!["ĐVT dùng cái hay bộ?".into()],
            ..Default::default()
        }
    }

    #[test]
    fn recap_follows_the_shared_format() {
        let out = recap_text(&note(full()));
        let expected = "\
RECAP MEETING 04/12/2026 - Discount, Nội dung xuất hóa đơn
Dạ em gửi lại recap cuộc họp có các points sau, mọi người xem giúp em có thiếu ý nào không ạ.

1. DISCOUNT (GIẢM 5%)

* AF muốn giảm 5% cho đơn > 100 triệu
* Áp dụng từ Q1
* Đã chốt:
   * Chốt mức 5%

2. NỘI DUNG XUẤT HÓA ĐƠN

* Ghi rõ ĐVT/Số lượng

3. ACTION ITEMS

* Anh Trung: Gửi báo giá mới (hạn: thứ 6)
* Cập nhật hợp đồng

4. CHƯA CHỐT

* ĐVT dùng cái hay bộ?
";
        assert_eq!(out, expected);
    }

    #[test]
    fn old_notes_fall_back_to_summary_sentences() {
        let out = recap_text(&note(MapResult {
            noi_dung: Vec::new(),
            ..full()
        }));
        assert!(
            out.contains("1. TÓM TẮT\n\n* Hai bên thống nhất discount\n* Còn chờ AF xác nhận\n")
        );
        assert!(!out.contains("NỘI DUNG XUẤT HÓA ĐƠN\n"));
        // without per-topic decisions they keep a part of their own
        assert!(out.contains("2. ĐÃ CHỐT\n\n* Chốt mức 5%\n"));
    }

    #[test]
    fn user_edits_and_extra_sections_are_kept() {
        let md = "# Họp\n\n- **Thời gian:** 01/02/2026 10:00\n\n## Chủ đề chính\n\n- Giá\n\n\
## Nội dung chi tiết\n\n### Giá\n\n- Ý một\n  - ý phụ\n\n## Vướng mắc\n\n- Chờ **pháp chế**\n\n\
## Việc cần làm\n\n- [ ] Tự làm\n\n## Câu hỏi còn mở\n\n_Không có._\n";
        let out = recap_text(md);
        assert!(out.starts_with("RECAP MEETING 01/02/2026 - Giá\n"));
        assert!(out.contains("1. GIÁ\n\n* Ý một\n   * ý phụ\n"));
        assert!(out.contains("2. VƯỚNG MẮC\n\n* Chờ pháp chế\n"));
        assert!(out.contains("3. ACTION ITEMS\n\n* Tự làm\n"));
        assert!(!out.contains("CHƯA CHỐT"));
    }

    #[test]
    fn plain_undoes_note_escaping() {
        let raw = "a_b *c* [x](http://y) 1. #tag | 5% > 3";
        assert_eq!(plain(&crate::note::escape_md_inline(raw)), raw);
    }

    #[test]
    fn empty_note_still_has_a_title() {
        assert_eq!(recap_text(""), format!("RECAP MEETING\n{RECAP_INTRO}\n"));
    }
}
