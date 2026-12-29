//! Consent is per clip. The only possible destinations are the installation's
//! existing, authorized execution nodes. Neither samples nor results are saved.
mod recognizer;

use crate::{
    capabilities::ResumeContext,
    error::{Error, Result, required},
    nodes::{self, LOCAL_NODE_ID},
    service::Service,
    skills::lifecycle::Authority,
    validation::text,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cairn_contracts::{DictationAction, DictationInput, DictationNode};
use futures_util::{StreamExt, stream};
use recognizer::Engine;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
pub(crate) struct Clips(Mutex<BTreeMap<String, (Instant, CancellationToken)>>);

impl Clips {
    // Cancel can overtake a larger upload through the relay. Keep a short
    // tombstone, bound to this installation, caller, conversation and clip.
    fn admit(&self, key: String, cancel: bool) -> Result<CancellationToken> {
        let mut clips = self.0.lock().unwrap();
        clips.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(60));
        if let Some((_, token)) = clips.get(&key) {
            if cancel {
                token.cancel();
                return Ok(token.clone());
            }
            return Err(Error::conflict("Choose a fresh dictation request ID."));
        }
        if clips.len() >= 1024 {
            return Err(Error::conflict("Too many dictation requests."));
        }
        let token = CancellationToken::new();
        if cancel {
            token.cancel();
        }
        clips.insert(key, (Instant::now(), token.clone()));
        Ok(token)
    }
}

pub(crate) const MAX_BODY: usize = 1_330_000;
pub(crate) const PATH: &str = "/dictation";
const MAX_PCM: usize = 30 * 16_000 * 2;
const MAX_TEXT: usize = 16_384;

fn unavailable() -> Error {
    Error::unavailable("French dictation is unavailable on the chosen node.")
}

fn validate_pcm(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > MAX_PCM || !bytes.len().is_multiple_of(2) {
        return Err(Error::bad(
            "Supply up to 30 seconds of mono PCM16 at 16 kHz.",
        ));
    }
    if bytes.iter().all(|sample| *sample == 0) {
        return Err(Error::bad("No speech detected."));
    }
    Ok(())
}

fn transcript(bytes: &[u8]) -> Result<String> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| unavailable())?
        .trim();
    if value.is_empty() || value.len() > MAX_TEXT || value.contains('\0') {
        return Err(unavailable());
    }
    Ok(value.to_owned())
}

pub(crate) fn ready() -> bool {
    Engine::configured().is_some()
}

pub(crate) async fn recognize(pcm: &[u8]) -> Result<String> {
    Engine::configured()
        .ok_or_else(unavailable)?
        .recognize(pcm)
        .await
}

async fn destinations(s: &Service, auth: &Authority, chat: &str) -> Result<Vec<DictationNode>> {
    auth.recheck(s).await?;
    let (auth, chat) = (auth.clone(), chat.to_owned());
    s.store
        .read(move |db| {
            auth.authorize(db)?;
            let chat = required(db.conversation_boundary(&chat)?, "Chat not found.")?;
            crate::conversation_lifecycle::require_active(&chat)?;
            let agent = required(
                db.agent_snapshot(text(&chat, "agentId"))?,
                "Agent not found.",
            )?;

            let mut eligible = Vec::new();
            for node in db.nodes_boundary()? {
                let id = text(&node, "id");
                if nodes::agent_allows(&agent, id)
                    && node["revoked"] != true
                    && node["accepting"] == true
                    && !node["maintenance"].is_string()
                    && !node["exclusiveReservation"].is_object()
                    && (id == LOCAL_NODE_ID || nodes::seen_within(&node, 60_000))
                    && db.pending_exclusive_reservations_on(id)?.is_empty()
                {
                    eligible.push(DictationNode {
                        id: serde_json::from_value(node["id"].clone())?,
                        name: text(&node, "name").to_owned(),
                    });
                }
            }
            Ok(eligible)
        })
        .await
}

async fn available(s: &Service, id: &str) -> bool {
    if id == LOCAL_NODE_ID {
        return ready();
    }
    // Old nodes refuse this operation. Probe without any samples.
    let probe = s.node_transport.request(id, "GET", PATH, Vec::new());
    matches!(tokio::time::timeout(Duration::from_secs(2), probe).await,
        Ok(Ok(reply)) if reply.status() == axum::http::StatusCode::NO_CONTENT)
}

async fn authorize(s: &Service, auth: &Authority, chat: &str, id: &str) -> Result<()> {
    if !destinations(s, auth, chat)
        .await?
        .iter()
        .any(|node| node.id.to_string() == id)
    {
        return Err(Error::forbidden(
            "This dictation node is unavailable or access was revoked.",
        ));
    }
    Ok(())
}

async fn process(s: &Service, id: &str, pcm: Vec<u8>) -> Result<String> {
    if id == LOCAL_NODE_ID {
        return recognize(&pcm).await;
    }
    let response = s.node_transport.request(id, "POST", PATH, pcm).await?;
    if !response.status().is_success() {
        return Err(unavailable());
    }
    let bytes = axum::body::to_bytes(response.into_body(), MAX_TEXT)
        .await
        .map_err(|_| unavailable())?;
    transcript(&bytes)
}

async fn transcribe(
    s: &Service,
    auth: &Authority,
    chat: &str,
    id: &str,
    pcm: Vec<u8>,
) -> Result<String> {
    authorize(s, auth, chat, id).await?;
    if !available(s, id).await {
        return Err(unavailable());
    }
    authorize(s, auth, chat, id).await?;

    let task = process(s, id, pcm);
    tokio::pin!(task);
    let result = loop {
        tokio::select! {
            result = &mut task => break result?,
            () = tokio::time::sleep(Duration::from_secs(1)) => {
                authorize(s, auth, chat, id).await?;
            }
        }
    };
    authorize(s, auth, chat, id).await?;
    Ok(result)
}

fn vocabulary(entries: BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    let invalid = || Error::bad("Use up to 64 distinct aliases of 1–80 characters each.");
    let mut normalized = BTreeMap::new();
    for (alias, term) in entries {
        let key = alias
            .trim()
            .nfc()
            .collect::<String>()
            .to_lowercase()
            .replace('’', "'");
        let value = term.trim();
        if key.is_empty()
            || value.is_empty()
            || key.chars().count() > 80
            || value.chars().count() > 80
            || normalized.len() == 64
        {
            return Err(invalid());
        }
        crate::chats::sensitive_text::check(alias.trim())?;
        crate::chats::sensitive_text::check(value)?;
        crate::chats::sensitive_text::check(&format!("{}={value}", alias.trim()))?;
        if normalized.insert(key, value.to_owned()).is_some() {
            return Err(invalid());
        }
    }
    Ok(normalized)
}

fn suggest(original: &str, terms: &BTreeMap<String, String>) -> Result<String> {
    // Try all whole aliases beginning at this boundary. A longer partial
    // word must not hide a shorter complete alias (e.g. "a b" in "a bc").
    let original = original.nfc().collect::<String>();
    let word = |c: char| c.is_alphanumeric() || c == '_' || ('\u{300}'..='\u{36f}').contains(&c);
    let longest = terms
        .keys()
        .map(|alias| alias.chars().count())
        .max()
        .unwrap_or_default();
    let mut result = String::new();
    let mut cursor = 0;
    for (start, _) in original.char_indices() {
        if start < cursor || original[..start].chars().next_back().is_some_and(word) {
            continue;
        }
        let mut key = String::new();
        let mut matched = None;
        for (index, c) in original[start..].char_indices().take(longest) {
            let end = start + index + c.len_utf8();
            key.extend(if c == '’' { '\'' } else { c }.to_lowercase());
            if !original[end..].chars().next().is_some_and(word)
                && let Some(value) = terms.get(&key)
            {
                matched = Some((end, value));
            }
        }
        if let Some((end, value)) = matched {
            result.push_str(&original[cursor..start]);
            result.push_str(value);
            cursor = end;
        }
    }
    result.push_str(&original[cursor..]);
    if result.len() > MAX_TEXT {
        return Err(Error::bad("Dictation suggestion too large."));
    }
    Ok(result)
}

pub(crate) async fn manage(s: &Service, context: ResumeContext, body: Value) -> Result<Value> {
    let actor = match &context {
        ResumeContext::Human(account) => format!("user:{account}"),
        ResumeContext::Public(_, credential) => {
            format!("public:{}", credential.as_deref().unwrap_or_default())
        }
        ResumeContext::Installation(bearer) => format!("run:{}", crate::auth::digest(bearer)),
    };
    let auth = Authority::new(s, context, "manage", false).await?;
    let input: DictationInput = serde_json::from_value(body)
        .map_err(|_| Error::bad("Invalid French dictation request."))?;
    let chat = input.chat_id.to_string();

    let request = || {
        input
            .request_id
            .map(|id| format!("{actor}:{chat}:{id}"))
            .ok_or_else(|| Error::bad("Supply a dictation request UUID."))
    };

    match input.action {
        DictationAction::Cancel => {
            if input.audio.is_some()
                || input.consent
                || input.node_id.is_some()
                || !input.vocabulary.is_empty()
            {
                return Err(Error::bad("Cancel accepts only chat and request IDs."));
            }
            s.dictations.admit(request()?, true)?;
            Ok(json!({ "cancelled": true }))
        }
        DictationAction::Status => {
            if input.audio.is_some()
                || input.request_id.is_some()
                || input.consent
                || input.node_id.is_some()
                || !input.vocabulary.is_empty()
            {
                return Err(Error::bad("Status accepts only the chat ID."));
            }
            let candidates = destinations(s, &auth, &chat).await?;
            let probes = stream::iter(candidates)
                .map(|node| async move { available(s, &node.id.to_string()).await.then_some(node) })
                .buffer_unordered(16)
                .filter_map(std::future::ready);
            let mut nodes =
                tokio::time::timeout(Duration::from_secs(5), probes.collect::<Vec<_>>())
                    .await
                    .map_err(|_| unavailable())?;
            let current = destinations(s, &auth, &chat).await?;
            nodes.retain(|node| current.iter().any(|entry| node.id == entry.id));
            Ok(json!({ "nodes": nodes }))
        }
        DictationAction::Transcribe => {
            if !input.consent {
                return Err(Error::bad("Explicit consent is required for this clip."));
            }
            let node = input
                .node_id
                .ok_or_else(|| Error::bad("Choose a dictation node."))?;
            let terms = vocabulary(input.vocabulary)?;
            let audio = input
                .audio
                .filter(|s| s.len() <= MAX_PCM / 3 * 4)
                .ok_or_else(|| Error::bad("Supply up to 30 seconds of audio."))?;
            let pcm = STANDARD
                .decode(audio)
                .map_err(|_| Error::bad("Invalid audio encoding."))?;
            validate_pcm(&pcm)?;

            let id = node.to_string();
            let token = s.dictations.admit(request()?, false)?;
            let text = tokio::select! {
                biased;
                () = token.cancelled() => return Err(Error::conflict("Dictation cancelled.")),
                () = tokio::time::sleep(Duration::from_secs(25)) => return Err(unavailable()),
                result = transcribe(s, &auth, &chat, &id, pcm) => result?,
            };
            crate::chats::sensitive_text::check(&text)?;
            let mut response = json!({ "text": text });
            if !terms.is_empty() {
                let suggestion = suggest(&text, &terms)?;
                crate::chats::sensitive_text::check(&suggestion)?;
                response["suggestion"] = suggestion.into();
            }
            Ok(response)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_covers_in_flight_and_reordered_calls() {
        let clips = Clips::default();
        let running = clips.admit("first".into(), false).unwrap();
        clips.admit("second".into(), true).unwrap();
        assert!(!running.is_cancelled());
        assert!(clips.admit("second".into(), false).is_err());
        clips.admit("first".into(), true).unwrap();
        assert!(running.is_cancelled());
        assert!(clips.admit("first".into(), false).is_err());
    }

    #[test]
    fn bounds_mono_samples_and_rejects_empty_results() {
        for invalid in [&[][..], &[1], &[0, 0], &vec![1; MAX_PCM + 2]] {
            assert!(validate_pcm(invalid).is_err());
        }
        validate_pcm(&vec![1; MAX_PCM]).unwrap();
        for invalid in [&b" "[..], &[0], &[255], &vec![65; MAX_TEXT + 1]] {
            assert!(transcript(invalid).is_err());
        }
        assert_eq!(transcript(" Échec.\n".as_bytes()).unwrap(), "Échec.");
    }

    #[test]
    fn vocabulary_checks_aliases_replacements_and_assignments() {
        let token = "sk-proj-0123456789abcdefghij";
        for (alias, term) in [
            ("project", token),
            (token, "project"),
            ("password", "synthetic-fixture"),
        ] {
            assert!(vocabulary(BTreeMap::from([(alias.into(), term.into())])).is_err());
        }
    }

    #[test]
    fn vocabulary_matches_canonically_equivalent_french_without_altering_raw_text() {
        let terms = vocabulary(BTreeMap::from([("a cé pé".into(), "ACP".into())])).unwrap();
        let original = "a ce\u{301} pe\u{301}";
        assert_eq!(suggest(original, &terms).unwrap(), "ACP");
        assert!(
            vocabulary(BTreeMap::from([
                ("a cé pé".into(), "ACP".into()),
                (original.into(), "other".into()),
            ]))
            .is_err()
        );
    }

    #[test]
    fn longest_whole_alias_wins() {
        let terms = vocabulary(BTreeMap::from([
            ("a".into(), "A".into()),
            ("a b".into(), "AB".into()),
        ]))
        .unwrap();
        assert_eq!(suggest("a b et a bc", &terms).unwrap(), "AB et A bc");
    }

    #[test]
    fn corrections_are_literal_reversible_and_non_recursive() {
        let terms = vocabulary(BTreeMap::from([
            ("a c p".to_owned(), "ACP".to_owned()),
            ("l'air".to_owned(), "l’aire".to_owned()),
            ("kerne".to_owned(), "Cairn".to_owned()),
            ("cairn".to_owned(), "Tumulus".to_owned()),
            ("a.c".to_owned(), "$1".to_owned()),
        ]))
        .unwrap();
        let original = "L’air de Kerne, A C P. kernel abc a.c";
        assert_eq!(
            suggest(original, &terms).unwrap(),
            "l’aire de Cairn, ACP. kernel abc $1"
        );
        assert!(
            vocabulary(BTreeMap::from([
                ("C".into(), "c".into()),
                ("c".into(), "C".into()),
            ]))
            .is_err()
        );
    }
}
