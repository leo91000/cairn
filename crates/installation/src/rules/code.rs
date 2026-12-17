//! Compile in an isolated, unprivileged process. Only the typed snapshot is
//! used at dispatch, including retries, restoration and approval checks.
use super::{Error, HookRuleDefinition, Result, Service};

pub(super) async fn compile(s: &Service, source: String) -> Result<HookRuleDefinition> {
    if source.trim().is_empty() || source.len() > 320_000 {
        return Err(Error::bad("Provide a JavaScript rule of at most 320 KB."));
    }

    let program = format!(
        "{}\nreturn (async () => {{\n{}\n}})()",
        include_str!("helpers.js"),
        source
    );
    let output = s.code_mode.compile_rule(&program).await?;
    if !output.is_object() || output.get("code").is_some() {
        return Err(Error::bad("Return a rule with 'return rule({ ... })'."));
    }
    let mut definition: HookRuleDefinition = serde_json::from_value(output)
        .map_err(|error| Error::bad(format!("Invalid rule: {error}")))?;
    definition.code = Some(source);
    Ok(definition)
}

pub(super) async fn verify(s: &Service, definition: &HookRuleDefinition) -> Result<()> {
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
