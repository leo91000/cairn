//! Evaluate the same static interpreter as both native clients. Documents and
//! sample edits cross into its fresh, host-free context as one string argument.
mod bindings;
pub(crate) mod notebook;
pub(crate) mod operations;

pub(crate) use bindings::Access;

use crate::error::{Error, Result};
use cairn_contracts::{
    InteractiveReplyData, PreviewInteractiveReplyInput, PreviewInteractiveReplyOutput,
};
use rquickjs::{Context, Function, Runtime};
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

const INTERPRETER: &str = include_str!("../../../packages/interactive/reply.js");

const GUIDE: &str = concat!(
    include_str!("../../../packages/interactive/guide.md"),
    "\n",
    include_str!("../../../packages/interactive/forms.md"),
    "\n",
    include_str!("../../../packages/interactive/decisions.md"),
    "\n",
    include_str!("../../../packages/interactive/data.md"),
    "\n",
    include_str!("../../../packages/interactive/inspection.md"),
);

static PREVIEWS: Semaphore = Semaphore::const_new(4);

fn evaluate(request: String) -> Result<InteractiveReplyData> {
    let limited = |_| Error::bad("Could not preview this reply within the execution limits.");
    let runtime = Runtime::new().map_err(limited)?;
    runtime.set_memory_limit(16 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let deadline = Instant::now() + Duration::from_secs(1);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let context = Context::full(&runtime).map_err(limited)?;
    let (_, program) = INTERPRETER
        .split_once("export default ")
        .expect("bundled reply interpreter export");
    let output: String = context.with(|ctx| {
        let run: Function = ctx.eval(format!("({program})")).map_err(limited)?;
        run.call((request,)).map_err(limited)
    })?;
    if output.len() > 256 * 1024 {
        return Err(Error::too_large(
            "Reduce the reply data or number of components.",
        ));
    }
    serde_json::from_str(&output)
        .map_err(|_| Error::bad("Invalid reply result. Check the document encoding."))
}

pub(crate) async fn authorized(args: Value, access: Access<'_>) -> Result<Value> {
    render(args, Some(access)).await
}

async fn render(args: Value, access: Option<Access<'_>>) -> Result<Value> {
    let mut input: PreviewInteractiveReplyInput = serde_json::from_value(args)
        .map_err(|_| Error::bad("Expected an optional JSON source string and values object."))?;
    // Reject malformed or oversized calls before looking up any references.
    if let Some(access) = access
        && input.source.as_ref().is_some_and(|s| s.contains("bind"))
    {
        if crate::validation::encoded_size(&input)? > 64 * 1024 {
            return Err(Error::too_large("Reduce the preview arguments to 64 KiB."));
        }
        if let Some(source) = &mut input.source {
            bindings::materialize(source, access).await?;
        }
    }

    let Some(source) = &input.source else {
        if input.values.is_some() {
            return Err(Error::bad("Supply source to preview edited values."));
        }
        return Ok(serde_json::to_value(PreviewInteractiveReplyOutput {
            guide: Some(GUIDE.to_owned()),
            preview: None,
            markdown: None,
        })?);
    };
    let request = serde_json::to_string(&input)?;
    if request.len() > 64 * 1024 {
        return Err(Error::too_large("Reduce the preview arguments to 64 KiB."));
    }
    let permit = PREVIEWS
        .acquire()
        .await
        .map_err(|_| Error::unavailable("Preview unavailable."))?;
    let preview = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        evaluate(request)
    })
    .await
    .map_err(Error::internal)??;

    // A valid document may deliberately leave required fields unanswered.
    // Never bake the caller's simulated edits into the public answer.
    let markdown = preview
        .0
        .contains_key("nodes")
        .then(|| format!("```cairn-ui\n{source}\n```"));
    Ok(serde_json::to_value(PreviewInteractiveReplyOutput {
        guide: None,
        preview: Some(preview),
        markdown,
    })?)
}

fn literal_end(line: &str) -> Option<&'static str> {
    if line.starts_with("<!--") {
        return Some("-->");
    }
    if line.starts_with("<![CDATA[") {
        return Some("]]>");
    }
    if line.starts_with("<?") {
        return Some("?>");
    }
    let tag = line
        .strip_prefix('<')?
        .split([' ', '\t', '\r', '\n', '>'])
        .next()?;
    ["</pre>", "</code>", "</script>", "</style>", "</textarea>"]
        .into_iter()
        .find(|end| tag.eq_ignore_ascii_case(&end[2..end.len() - 1]))
}

/// A fork is a Markdown transcript. Keep the original conclusion but do not
/// instantiate a new form, interpret Markdown in a label, or carry edits over.
/// Scan lines without starting a script runtime in the store transaction.
pub(crate) fn fork_snapshot(text: String) -> String {
    static LIST_FENCE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^( {0,3}(?:[-+*]|[0-9]{1,9}[.)])[ \t]{1,4})(`{3,}|~{3,})([^\n]*)")
            .unwrap()
    });
    if !text.contains("```cairn-ui") {
        return text;
    }

    let mut result = String::new();
    let mut list_indent = 0;
    let mut literal = None;
    let mut marker: Option<(char, usize)> = None;
    let mut body = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        if list_indent > 0
            && !line.trim().is_empty()
            && line.len() - line.trim_start_matches([' ', '\t']).len() < list_indent
        {
            list_indent = 0;
            marker = None;
        }
        let content = line.get(list_indent..).unwrap_or_default();
        let trimmed = content.trim_start_matches(' ');
        if marker.is_none()
            && let Some(end) = literal.or_else(|| {
                if line.len() - trimmed.len() <= 3 {
                    literal_end(trimmed)
                } else {
                    None
                }
            })
        {
            literal = (!line.to_ascii_lowercase().contains(end)).then_some(end);
            result.push_str(line);
            continue;
        }
        if marker.is_none()
            && let Some(item) = LIST_FENCE.captures(line)
        {
            if !item[2].starts_with('`') || !item[3].contains('`') {
                list_indent = item[1].len();
                marker = Some((item[2].chars().next().unwrap(), item[2].len()));
            }
            result.push_str(line);
            continue;
        }
        if content.len() - trimmed.len() <= 3
            && let Some(ch @ ('`' | '~')) = trimmed.chars().next()
        {
            let tail = trimmed.trim_start_matches(ch);
            let width = trimmed.len() - tail.len();
            match marker {
                Some((open, size)) if open == ch && width >= size && tail.trim().is_empty() => {
                    marker = None;
                    list_indent = 0;
                    if let Some(from) = body.take() {
                        result.push_str(&snapshot_label(&text[from..start]));
                        if line.ends_with('\n') {
                            result.push('\n');
                        }
                        continue;
                    }
                }
                None if width >= 3 && (ch != '`' || !tail.contains('`')) => {
                    marker = Some((ch, width));
                    if line.trim_end_matches([' ', '\t', '\r', '\n']) == "```cairn-ui" {
                        body = Some(offset);
                    }
                }
                _ => {}
            }
        }
        if body.is_none() {
            result.push_str(line);
        }
    }
    if let Some(from) = body {
        result.push_str(&snapshot_label(&text[from..]));
    }
    result
}

fn snapshot_label(source: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Summary {
        summary: String,
    }

    let Some(summary) = (source.len() <= 65536)
        .then(|| serde_json::from_str::<Summary>(source).ok())
        .flatten()
        .map(|doc| doc.summary)
        .filter(|s| !s.trim().is_empty() && s.encode_utf16().count() <= 500)
    else {
        return "Interactive reply omitted".into();
    };
    // A code fence keeps even media references and HTML in the label inert.
    format!("```text\n{}\n```", summary.replace('`', "′"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn preview(args: Value) -> Result<Value> {
        render(args, None).await
    }

    #[test]
    fn transcript_preserves_examples_and_never_activates_summary_markup() {
        let quoted = "````md\n```cairn-ui\n{}\n```\n````";
        let document = json!({ "summary": "Result\n```cairn-ui\n![image](external)" });
        let source = format!("{quoted}\n```cairn-ui\n{document}\n```\nConclusion");
        let projected = fork_snapshot(source);
        assert!(projected.starts_with(quoted));
        assert!(projected.ends_with("```\nConclusion"));
        assert_eq!(projected.matches("```cairn-ui").count(), 1);
        assert_eq!(fork_snapshot(projected.clone()), projected);
    }

    #[test]
    fn list_examples_and_inline_code_do_not_swallow_the_next_reply() {
        let prefix = "- ```sh\n  echo 1\n  ```\n\n```inline```\n";
        let result = fork_snapshot(format!("{prefix}```cairn-ui\n{{}}\n```"));
        assert!(result.starts_with(prefix));
        assert!(!result.contains("cairn-ui"));
    }

    #[test]
    fn raw_examples_stay_inert_in_forks() {
        let quoted =
            "<PRE><code>\n```cairn-ui\n{}\n```\n</code></pre>\n<!--\n```cairn-ui\n{}\n```\n-->\n";
        let result = fork_snapshot(format!("{quoted}```cairn-ui\n{{}}\n```"));
        assert!(result.starts_with(quoted));
        assert_eq!(result.matches("```cairn-ui").count(), 2);
    }

    #[tokio::test]
    async fn malformed_requests_have_no_effect() {
        for args in [
            json!({ "values": {} }),
            json!({ "source": "{}", "text": "not a document" }),
            json!({ "source": "{}", "values": [] }),
        ] {
            assert_eq!(preview(args).await.unwrap_err().status, 400);
        }
        let oversized = json!({ "source": " ".repeat(65536) });
        assert_eq!(preview(oversized).await.unwrap_err().status, 413);
    }

    #[tokio::test]
    async fn simulated_edits_cannot_mask_an_invalid_authored_default() {
        let source = json!({
            "version": 1,
            "id": "test",
            "summary": "Sample",
            "nodes": [{
                "kind": "slider",
                "id": "scale",
                "label": "Value",
                "min": 0,
                "max": 10,
                "value": 20,
            }],
        })
        .to_string();
        let response = preview(json!({ "source": source, "values": { "scale": 3 } }))
            .await
            .unwrap();
        assert!(response["preview"]["error"].is_string());
        assert!(response.get("markdown").is_none());
    }

    #[tokio::test]
    async fn interpreted_replies_follow_the_shared_cases() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../packages/interactive/cases.json")).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let response = preview(json!({
                "source": case["source"],
                "values": case["values"],
            }))
            .await
            .unwrap();
            let report = &response["preview"];
            for (key, value) in case["expect"].as_object().unwrap() {
                assert_eq!(&report[key], value, "{}: {response}", case["name"]);
            }
            assert_eq!(response["markdown"].is_string(), report["error"].is_null());
        }
    }
}
