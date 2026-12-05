//! Note Markdown → Word (.docx): headings, paragraphs, bold/italic, lists and tables.

use docx_rs::{BreakType, Docx, Paragraph, Run, Table, TableCell, TableRow};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Default)]
struct State {
    runs: Vec<Run>,
    bold: bool,
    italic: bool,
    heading: Option<HeadingLevel>,
    list_depth: usize,
    table: Option<Vec<Vec<Vec<Run>>>>,
    row: Vec<Vec<Run>>,
    cell: Vec<Run>,
    in_cell: bool,
}

impl State {
    fn text(&mut self, t: &str) {
        let mut r = Run::new().add_text(t);
        if self.bold || self.heading.is_some() {
            r = r.bold();
        }
        if self.italic {
            r = r.italic();
        }
        if let Some(level) = self.heading {
            r = r.size(match level {
                HeadingLevel::H1 => 36,
                HeadingLevel::H2 => 28,
                _ => 24,
            });
        }
        if self.in_cell {
            self.cell.push(r);
        } else {
            self.runs.push(r);
        }
    }

    fn flush(&mut self, doc: Docx) -> Docx {
        if self.runs.is_empty() {
            return doc;
        }
        let mut p = Paragraph::new();
        for r in self.runs.drain(..) {
            p = p.add_run(r);
        }
        doc.add_paragraph(p)
    }
}

/// Builds the .docx bytes for a note.
pub fn markdown_to_docx(md: &str) -> Result<Vec<u8>, String> {
    let mut doc = Docx::new();
    let mut st = State::default();
    let opts = Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH;
    for event in Parser::new_ext(md, opts) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                doc = st.flush(doc);
                st.heading = Some(level);
            }
            Event::End(TagEnd::Heading(_)) => {
                doc = st.flush(doc);
                st.heading = None;
            }
            Event::End(TagEnd::Paragraph) => doc = st.flush(doc),
            Event::Start(Tag::List(_)) => {
                doc = st.flush(doc);
                st.list_depth += 1;
            }
            Event::End(TagEnd::List(_)) => st.list_depth = st.list_depth.saturating_sub(1),
            Event::Start(Tag::Item) => {
                doc = st.flush(doc);
                let indent = "    ".repeat(st.list_depth.saturating_sub(1));
                st.text(&format!("{indent}• "));
            }
            Event::End(TagEnd::Item) => doc = st.flush(doc),
            Event::TaskListMarker(done) => st.text(if done { "☑ " } else { "☐ " }),
            Event::Start(Tag::Strong) => st.bold = true,
            Event::End(TagEnd::Strong) => st.bold = false,
            Event::Start(Tag::Emphasis) => st.italic = true,
            Event::End(TagEnd::Emphasis) => st.italic = false,
            Event::Text(t) | Event::Code(t) => st.text(&t),
            Event::SoftBreak => st.text(" "),
            Event::HardBreak => {
                let r = Run::new().add_break(BreakType::TextWrapping);
                if st.in_cell {
                    st.cell.push(r);
                } else {
                    st.runs.push(r);
                }
            }
            Event::Rule => {
                doc = st.flush(doc);
                doc = doc.add_paragraph(Paragraph::new());
            }
            Event::Start(Tag::Table(_)) => {
                doc = st.flush(doc);
                st.table = Some(Vec::new());
            }
            Event::Start(Tag::TableHead) | Event::Start(Tag::TableRow) => st.row.clear(),
            Event::Start(Tag::TableCell) => {
                st.in_cell = true;
                st.cell.clear();
            }
            Event::End(TagEnd::TableCell) => {
                st.in_cell = false;
                let cell = std::mem::take(&mut st.cell);
                st.row.push(cell);
            }
            Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => {
                let row = std::mem::take(&mut st.row);
                if let Some(t) = st.table.as_mut() {
                    t.push(row);
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some(rows) = st.table.take() {
                    let rows = rows
                        .into_iter()
                        .map(|cells| {
                            TableRow::new(
                                cells
                                    .into_iter()
                                    .map(|runs| {
                                        let mut p = Paragraph::new();
                                        for r in runs {
                                            p = p.add_run(r);
                                        }
                                        TableCell::new().add_paragraph(p)
                                    })
                                    .collect(),
                            )
                        })
                        .collect();
                    doc = doc.add_table(Table::new(rows));
                }
            }
            // raw HTML, links, images: their text (if any) comes as Text events
            _ => {}
        }
    }
    doc = st.flush(doc);
    let mut out = std::io::Cursor::new(Vec::new());
    doc.build()
        .pack(&mut out)
        .map_err(|e| format!("không tạo được file Word: {e}"))?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_becomes_a_zip_with_its_text() {
        let md = "# Họp sprint\n\n- **Thời gian:** 05/12\n\n## Việc cần làm\n\n| Việc | Người | Hạn |\n|---|---|---|\n| Viết test | An | — |\n";
        let bytes = markdown_to_docx(md).unwrap();
        assert_eq!(&bytes[..2], b"PK");
        // document.xml is deflated: check the text survives a round trip through the zip reader
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("word/document.xml").unwrap(), &mut xml)
            .unwrap();
        for s in ["Họp sprint", "Thời gian:", "Viết test", "An"] {
            assert!(xml.contains(s), "{s}");
        }
    }
}
