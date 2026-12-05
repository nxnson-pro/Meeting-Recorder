//! Weekly digest: decisions, action items and open questions of a week's meetings, read
//! back from their notes (so the user's edits are included).

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Weekday};

use crate::note::{action_rows, bullet_items, escape_md_inline, section_body};

/// One meeting of the week.
#[derive(Debug, Clone)]
pub struct DigestMeeting {
    pub title: String,
    pub started_at: DateTime<FixedOffset>,
    /// Contents of note.md.
    pub note: String,
}

/// Monday of the ISO week containing `date`.
pub fn week_start(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// `YYYY-Www` (ISO week), used as the digest file name.
pub fn week_key(monday: NaiveDate) -> String {
    let w = monday.iso_week();
    format!("{}-W{:02}", w.year(), w.week())
}

fn weekday_vi(d: Weekday) -> &'static str {
    match d {
        Weekday::Mon => "Thứ Hai",
        Weekday::Tue => "Thứ Ba",
        Weekday::Wed => "Thứ Tư",
        Weekday::Thu => "Thứ Năm",
        Weekday::Fri => "Thứ Sáu",
        Weekday::Sat => "Thứ Bảy",
        Weekday::Sun => "Chủ Nhật",
    }
}

/// First sentence (or first 200 characters) of the note's summary.
fn gist(note: &str) -> String {
    let summary = section_body(note, "Tóm tắt");
    let first = summary.lines().next().unwrap_or_default();
    let end = first.find(". ").map(|i| i + 1).unwrap_or(first.len());
    let s: String = first[..end].chars().take(200).collect();
    s.trim().to_owned()
}

/// Renders the digest of the week starting on `monday`; `meetings` in any order.
pub fn render_digest(monday: NaiveDate, meetings: &[DigestMeeting]) -> String {
    let sunday = monday + Duration::days(6);
    let mut sorted: Vec<&DigestMeeting> = meetings.iter().collect();
    sorted.sort_by_key(|m| m.started_at);
    let w = monday.iso_week();
    let mut out = format!(
        "# Tổng hợp tuần {}/{} ({} – {})\n\n",
        w.week(),
        w.year(),
        monday.format("%d/%m"),
        sunday.format("%d/%m/%Y")
    );
    if sorted.is_empty() {
        out.push_str("_Không có cuộc họp nào đã xử lý xong trong tuần này._\n");
        return out;
    }
    out.push_str(&format!(
        "{} cuộc họp.\n\n## Các cuộc họp\n\n",
        sorted.len()
    ));
    for m in &sorted {
        let title = escape_md_inline(m.title.trim());
        let gist = gist(&m.note);
        out.push_str(&format!(
            "- **{} {}** — {title}{}\n",
            weekday_vi(m.started_at.weekday()),
            m.started_at.format("%d/%m %H:%M"),
            if gist.is_empty() {
                String::new()
            } else {
                format!(": {gist}")
            }
        ));
    }
    let tag = |m: &DigestMeeting| format!(" _({})_", escape_md_inline(m.title.trim()));
    let mut decisions = String::new();
    let mut actions = String::new();
    let mut questions = String::new();
    for m in &sorted {
        for d in bullet_items(&section_body(&m.note, "Quyết định")) {
            decisions.push_str(&format!("- {d}{}\n", tag(m)));
        }
        for (task, owner, due) in action_rows(&section_body(&m.note, "Việc cần làm")) {
            let owner = owner.map(|o| format!(" — @{o}")).unwrap_or_default();
            let due = due.map(|d| format!(" (hạn: {d})")).unwrap_or_default();
            actions.push_str(&format!("- [ ] {task}{owner}{due}{}\n", tag(m)));
        }
        for q in bullet_items(&section_body(&m.note, "Câu hỏi còn mở")) {
            questions.push_str(&format!("- {q}{}\n", tag(m)));
        }
    }
    for (heading, body) in [
        ("Quyết định", decisions),
        ("Việc cần làm", actions),
        ("Câu hỏi còn mở", questions),
    ] {
        let body = if body.is_empty() {
            "_Không có._\n".to_owned()
        } else {
            body
        };
        out.push_str(&format!("\n## {heading}\n\n{body}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    #[test]
    fn week_helpers() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 5).unwrap(); // Saturday
        let mon = week_start(d);
        assert_eq!(mon, NaiveDate::from_ymd_opt(2026, 11, 30).unwrap());
        assert_eq!(week_key(mon), "2026-W49");
        assert_eq!(week_start(mon), mon);
    }

    #[test]
    fn digest_collects_sections_in_time_order() {
        let a = DigestMeeting {
            title: "Sprint *review*".into(),
            started_at: at("2026-12-03T14:00:00+07:00"),
            note: "# x\n\n## Tóm tắt\n\nChốt release. Còn lại sau.\n\n## Quyết định\n\n- Release thứ Sáu\n\n## Việc cần làm\n\n| Việc | Người phụ trách | Hạn |\n|---|---|---|\n| Viết note | An | — |\n\n## Câu hỏi còn mở\n\n_Không có._\n".into(),
        };
        let b = DigestMeeting {
            title: "Standup".into(),
            started_at: at("2026-12-01T09:00:00+07:00"),
            note: "# y\n\n## Tóm tắt\n\n_Không có._\n".into(),
        };
        let md = render_digest(NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(), &[a, b]);
        assert!(
            md.starts_with("# Tổng hợp tuần 49/2026 (30/11 – 06/12/2026)"),
            "{md}"
        );
        let standup = md.find("Standup").unwrap();
        let review = md.find("Sprint \\*review\\*: Chốt release.").unwrap();
        assert!(standup < review, "{md}");
        assert!(
            md.contains("- Release thứ Sáu _(Sprint \\*review\\*)_"),
            "{md}"
        );
        assert!(
            md.contains("- [ ] Viết note — @An _(Sprint \\*review\\*)_"),
            "{md}"
        );
        assert!(md.contains("## Câu hỏi còn mở\n\n_Không có._"), "{md}");
    }

    #[test]
    fn empty_week() {
        let md = render_digest(NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(), &[]);
        assert!(md.contains("Không có cuộc họp"));
    }
}
