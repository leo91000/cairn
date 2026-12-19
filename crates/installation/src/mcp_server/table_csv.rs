use crate::error::{Error, Result};
use cairn_contracts::{TimelineContent, TimelineEntry};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

pub(super) fn card(entry: TimelineEntry, index: Option<u32>) -> Result<String> {
    let Some(index) = index else {
        return Ok(serde_json::to_string(&entry)?);
    };

    let TimelineContent::AgentMessage { text, .. } = entry.content else {
        return Err(Error::bad("Select an assistant reply to export a table."));
    };
    export(&text, index)
}

fn export(text: &str, index: u32) -> Result<String> {
    let mut remaining = index;
    let mut selected = false;
    let mut csv = String::new();
    let mut cell = String::new();
    let mut first = true;
    for event in Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(Tag::Table(_)) if remaining > 0 => remaining -= 1,
            Event::Start(Tag::Table(_)) => selected = true,
            _ if !selected => continue,
            Event::End(TagEnd::Table) => return Ok(csv),
            Event::Start(Tag::TableRow) => {
                csv.push_str("\r\n");
                first = true;
            }
            Event::Text(s) | Event::Code(s) => cell.push_str(&s),
            // Readers see a `<br>` as a new line inside the cell; keep it in the field.
            Event::InlineHtml(s) | Event::Html(s) if line_break(&s) => cell.push('\n'),
            Event::End(TagEnd::TableCell) => {
                if !first {
                    csv.push(',');
                }
                first = false;
                csv.push('"');
                if formula(&cell) {
                    csv.push('\'');
                }
                csv.push_str(&cell.replace('"', "\"\""));
                csv.push('"');
                cell.clear();
            }
            _ => {}
        }
    }
    Err(Error::bad("Table not found in this reply."))
}

fn line_break(html: &str) -> bool {
    let tag = html.trim().to_ascii_lowercase();
    let name = tag
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim_end_matches('/');
    tag.starts_with('<') && name.trim() == "br"
}

// Signed numbers and a lone dash placeholder cannot call a function; keep them numeric.
fn formula(cell: &str) -> bool {
    let field = cell.trim();
    let unsigned = field.strip_prefix(['-', '+']).unwrap_or(field);
    let digits = unsigned.strip_suffix('%').unwrap_or(unsigned);
    let number = !digits.is_empty()
        && digits
            .split(['.', ','])
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));

    field != "-" && !number && field.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
}

#[test]
fn selects_a_rendered_table_and_escapes_spreadsheet_formulas() {
    let text = "| A | B |\n|---|---|\n|one|two|\n\n| C | D |\n|---|---|\n| **é** | =1 |";
    assert_eq!(export(text, 1).unwrap(), "\"C\",\"D\"\r\n\"é\",\"'=1\"");
    assert!(export(text, 2).is_err());
}

#[test]
fn keeps_line_breaks_inside_a_field() {
    let text = "| Steps |\n|---|\n| 1. Do X<br>2. Do Y<BR />3 |";
    assert_eq!(
        export(text, 0).unwrap(),
        "\"Steps\"\r\n\"1. Do X\n2. Do Y\n3\""
    );
}

#[test]
fn keeps_signed_numbers_and_placeholders_numeric() {
    let text = "| A | B | C | D | E |\n|---|---|---|---|---|\n| -12 | +3,5 | -8% | - | -A1 |";
    assert_eq!(
        export(text, 0).unwrap(),
        "\"A\",\"B\",\"C\",\"D\",\"E\"\r\n\"-12\",\"+3,5\",\"-8%\",\"-\",\"'-A1\""
    );
}
