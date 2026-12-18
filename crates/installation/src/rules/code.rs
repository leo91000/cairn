//! Compile in an isolated, unprivileged process. Only the typed snapshot is
//! used at dispatch, including retries, restoration and approval checks.
use super::{Error, HookRuleDefinition, HookRuleProblem, Result, Service};
use serde_json::Value;

// The JSON parser allows fewer than 128 containers. Reserve space for
// wrapping the checked definition in HTTP and MCP requests and responses.
const MAX_COMPILED_DEPTH: usize = 96;

pub(super) fn fits_rule_depth(value: &Value) -> bool {
    fits_depth(value, MAX_COMPILED_DEPTH)
}

fn fits_depth(value: &Value, remaining: usize) -> bool {
    match value {
        Value::Array(items) => {
            remaining > 0 && items.iter().all(|item| fits_depth(item, remaining - 1))
        }
        Value::Object(fields) => {
            remaining > 0 && fields.values().all(|item| fits_depth(item, remaining - 1))
        }
        _ => true,
    }
}

// CEL distinguishes an integer from a whole-valued double. Inspect the stored
// JSON before JavaScript can erase that distinction or round a large integer.
fn lossy_number(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(lossy_number),
        Value::Object(fields) => fields.values().any(lossy_number),
        Value::Number(number) => number.as_f64().is_some_and(|n| {
            (number.is_f64() && n.fract() == 0.0) || n.abs() > 9_007_199_254_740_991.0
        }),
        _ => false,
    }
}

pub(super) fn conversion_problem(
    previous: Option<&HookRuleDefinition>,
    next: &HookRuleDefinition,
) -> Result<Option<HookRuleProblem>> {
    let Some(legacy) = previous.filter(|old| old.code.is_none() && next.code.is_some()) else {
        return Ok(None);
    };
    if !lossy_number(&serde_json::to_value(&legacy.steps)?) {
        return Ok(None);
    }
    Ok(Some(HookRuleProblem {
        path: "/code".into(),
        message: "JavaScript conversion could change a stored number or its CEL type. Edit this rule through the structured API with a client that preserves numeric types.".into(),
    }))
}

pub(super) async fn compile(s: &Service, source: String) -> Result<HookRuleDefinition> {
    if source.trim().is_empty() || source.len() > 320_000 {
        return Err(Error::bad("Provide a JavaScript rule of at most 320 KB."));
    }

    let program = format!(
        "{}\n{}\nreturn serializeRule(await (async () => {{\n{}\n}})())",
        include_str!("serialize.js"),
        include_str!("helpers.js"),
        source
    );
    let output = s.code_mode.compile_rule(&program).await?;
    let output: Value = serde_json::from_str(output.as_str().unwrap_or_default())
        .map_err(|_| Error::bad("Return a JSON rule with 'return rule({ ... })'."))?;
    if !output.is_object() || output.get("code").is_some() || output.get("handler").is_some() {
        return Err(Error::bad("Return a rule with 'return rule({ ... })'."));
    }
    if !fits_rule_depth(&output) {
        return Err(Error::bad(format!(
            "A compiled rule can nest JSON objects and arrays at most {MAX_COMPILED_DEPTH} levels deep.",
        )));
    }
    // JSON.rawJSON can emit a double such as 1.0 or a large integer that
    // web and MCP clients cannot send back unchanged for verification.
    if lossy_number(&output) {
        return Err(Error::bad(
            "The compiled rule contains a number JavaScript cannot preserve. Use a string for large IDs or the structured API to preserve numeric types.",
        ));
    }
    let mut definition: HookRuleDefinition = serde_json::from_value(output)
        .map_err(|error| Error::bad(format!("Invalid rule: {error}")))?;
    definition.code = Some(source);
    Ok(definition)
}

pub(super) async fn verify(s: &Service, definition: &HookRuleDefinition) -> Result<()> {
    if definition.handler.is_some() {
        let body = definition.code.as_deref().unwrap_or_default();
        if body.trim().is_empty() || body.len() > 320_000 || !definition.steps.is_empty() {
            return Err(Error::bad(
                "Provide a JavaScript handler up to 320 KB without steps.",
            ));
        }
        // Parse the same async function as dispatch without invoking it.
        s.code_mode
            .compile_rule(&format!("{}\nreturn true", handler_function(body)))
            .await?;
        return Ok(());
    }
    let Some(source) = &definition.code else {
        return Ok(());
    };
    if compile(s, source.clone()).await? != *definition {
        return Err(Error::bad(
            "The code produced different steps or settings. Use deterministic JavaScript and validate again.",
        ));
    }
    Ok(())
}

pub(super) fn handler_function(body: &str) -> String {
    format!(
        "const run = new (async function(){{}}).constructor('cairn','payload','event','values','now',{});",
        Value::String(body.to_owned())
    )
}
