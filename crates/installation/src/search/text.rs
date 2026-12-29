//! Produce the exact text the historical reader highlights. No client needs
//! to translate UTF-8 byte offsets to a DOM range or a UTF-16 span.
use crate::error::{Error, Result};
use pulldown_cmark::{Event, Options, Parser, TagEnd};
use regex::{Regex, RegexBuilder};
use std::ops::Range;

pub(super) struct Query {
    first: Regex,
    others: Vec<Regex>,
}

impl Query {
    pub(super) fn parse(input: &str) -> Result<Self> {
        if input.chars().count() > 200 {
            return Err(Error::bad("Search for up to 200 characters."));
        }

        // An unfinished quote still works while the person is typing.
        let mut terms = Vec::new();
        for (index, part) in input.split('"').enumerate() {
            if index % 2 == 0 {
                terms.extend(part.split_whitespace());
            } else if !part.trim().is_empty() {
                terms.push(part);
            }
        }
        let mut compiled = terms.into_iter().map(|term| {
            let pattern = term
                .split_whitespace()
                .map(regex::escape)
                .collect::<Vec<_>>()
                .join("[ \n]");
            RegexBuilder::new(&pattern)
                .case_insensitive(true)
                .build()
                .map_err(|_| Error::bad("Invalid search terms."))
        });
        let Some(first) = compiled.next() else {
            return Err(Error::bad("Provide text to search for."));
        };
        Ok(Self {
            first: first?,
            others: compiled.collect::<Result<_>>()?,
        })
    }

    /// Require every term in the same document. Use occurrences of the
    /// leading term (possibly a phrase) as stable navigation targets.
    pub(super) fn matches<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.others
            .iter()
            .all(|term| term.is_match(text))
            .then(|| self.first.find_iter(text))
            .into_iter()
            .flatten()
            .map(|m| m.range())
    }
}

/// Preserve line boundaries for reading, folding whitespace so a phrase
/// can span emphasis, line breaks, table cells and indented code.
pub(super) fn readable(source: &str, markdown: bool) -> String {
    let mut rendered = String::new();
    if markdown {
        for event in Parser::new_ext(
            source,
            Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
        ) {
            match event {
                Event::Text(text) | Event::Code(text) => rendered.push_str(&text),
                Event::HardBreak
                | Event::SoftBreak
                | Event::Rule
                | Event::End(
                    TagEnd::Paragraph
                    | TagEnd::Heading(_)
                    | TagEnd::Item
                    | TagEnd::CodeBlock
                    | TagEnd::TableHead
                    | TagEnd::TableRow,
                ) => rendered.push('\n'),
                Event::End(TagEnd::TableCell) => rendered.push(' '),
                Event::InlineHtml(tag) | Event::Html(tag)
                    if tag
                        .trim()
                        .trim_end_matches('>')
                        .trim_end_matches('/')
                        .trim_end()
                        .eq_ignore_ascii_case("<br") =>
                {
                    rendered.push('\n');
                }
                _ => {}
            }
        }
    }

    let text = if markdown { &rendered } else { source };
    let mut output = String::with_capacity(text.len());
    let mut separator = None;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if ch == '\n' || ch == '\r' {
                separator = Some('\n');
            } else if separator.is_none() {
                separator = Some(' ');
            }
            continue;
        }
        if let Some(space) = separator.take()
            && !output.is_empty()
        {
            output.push(space);
        }
        output.push(ch);
    }
    output
}

pub(super) fn excerpt(text: &str, range: Range<usize>, context: usize) -> (String, String, String) {
    let before = &text[..range.start];
    let after = &text[range.end..];
    let start = before
        .char_indices()
        .rev()
        .nth(context - 1)
        .map_or(0, |(at, _)| at);
    let end = after
        .char_indices()
        .nth(context)
        .map_or(after.len(), |(at, _)| at);
    let leading = if start == 0 { "" } else { "…" };
    let trailing = if end == after.len() { "" } else { "…" };
    (
        format!("{leading}{}", &before[start..]),
        text[range].to_owned(),
        format!("{}{trailing}", &after[..end]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_is_literal_case_insensitive_accent_sensitive_and_document_scoped() {
        let doc = readable(
            "🚀 Regex .*\n **Été** sans\ninterruption, pas *ete* sans pause",
            true,
        );
        let query = Query::parse("\"été   sans interruption\" .*").unwrap();
        let hits: Vec<_> = query.matches(&doc).collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(&doc[hits[0].clone()], "Été sans\ninterruption");
        assert_eq!(Query::parse("Été absent").unwrap().matches(&doc).count(), 0);
        assert_eq!(Query::parse("Été .+").unwrap().matches(&doc).count(), 0);
        assert_eq!(
            Query::parse("\"sans Été\"").unwrap().matches(&doc).count(),
            0
        );
        assert_eq!(Query::parse("été").unwrap().matches(&doc).count(), 1);
        assert!(Query::parse(" \"\" ").is_err());
        assert!(Query::parse(&"😀".repeat(201)).is_err());
    }

    #[test]
    fn readable_markdown_includes_cells_code_and_labels() {
        let doc = readable(
            "| A | B |\n|---|---|\n| mi**gra**tion | `sans`<br>arrêt |\n\n```rust\nlet x = \"migration sans arrêt\";\n```\n\n[migration](https://hidden) sans arrêt",
            true,
        );
        let hits: Vec<_> = Query::parse("\"migration sans arrêt\"")
            .unwrap()
            .matches(&doc)
            .collect();
        assert_eq!(hits.len(), 3, "{doc}");
        assert!(!doc.contains("hidden"));
        assert_eq!(
            excerpt("🚀axb🙂", 5..6, 1),
            ("…a".into(), "x".into(), "b…".into())
        );
    }
}
