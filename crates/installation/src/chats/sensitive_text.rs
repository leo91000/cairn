//! Shared, best-effort accidental paste detection at the conversation boundary.
//! Never interpolate a match, variable name or excerpt into an error.
use crate::error::{Error, Result};
use regex::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    let patterns: BTreeMap<String, String> = serde_json::from_str(include_str!(
        "../../../contracts/src/sensitive-patterns.json"
    ))
    .expect("shared sensitive text patterns");
    let alternatives = patterns
        .into_iter()
        .map(|(name, pattern)| format!("(?P<{name}>{pattern})"))
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!("(?i){alternatives}")).expect("valid sensitive text patterns")
});

pub(crate) fn check(text: &str) -> Result<()> {
    if let Some(found) = SENSITIVE.captures(text) {
        let category = SENSITIVE
            .capture_names()
            .flatten()
            .find(|name| found.name(name).is_some())
            .expect("every pattern has a name");
        let offset = found.get(0).expect("matched text").start();
        let position = text[..offset].chars().count() + 1;
        return Err(Error::coded(
            400,
            "sensitive_text",
            format!(
                "Possible secret ({category}) at character {position}. Remove it or use a private 1Password request."
            ),
        ));
    }
    Ok(())
}

pub(crate) fn check_message(text: &str, reviewed: bool, can_review: bool) -> Result<()> {
    if !reviewed {
        return check(text);
    }
    if !can_review {
        return Err(Error::forbidden(
            "Only a person in the Cairn apps can confirm a false positive.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detectors_agree_with_the_shared_corpus_in_source_order() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/sensitive-text.json"
        ))
        .unwrap();
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let matches: Vec<_> = SENSITIVE.find_iter(text).map(|m| m.as_str()).collect();
            assert_eq!(case["matches"], serde_json::json!(matches));
            assert_eq!(check(text).is_ok(), matches.is_empty());
        }
    }

    #[test]
    fn errors_report_only_a_category_and_character_position() {
        let error = check("😶 MY_SECRET=synthetic-password").unwrap_err();
        assert_eq!(error.code.as_deref(), Some("sensitive_text"));
        assert!(error.message.contains("(assignment) at character 6"));
        assert!(!error.message.contains("MY_SECRET"));
        assert!(!error.message.contains("synthetic"));
    }
}
