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
use std::{collections::BTreeMap, time::Duration};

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
        let key = alias.trim().to_lowercase().replace('’', "'");
        let value = term.trim();
        if key.is_empty()
            || value.is_empty()
            || key.chars().count() > 80
            || value.chars().count() > 80
            || normalized.len() == 64
            || normalized.insert(key, value.to_owned()).is_some()
        {
            return Err(invalid());
        }
    }
    Ok(normalized)
}

fn suggest(original: &str, terms: &BTreeMap<String, String>) -> Result<String> {
    let mut alternatives: Vec<_> = terms
        .keys()
        .map(|alias| regex::escape(alias).replace('\'', "['’]"))
        .collect();
    alternatives.sort_by_key(|alias| std::cmp::Reverse(alias.len()));
    let pattern = regex::Regex::new(&format!(r"(?i)(?:{})", alternatives.join("|")))
        .map_err(|_| Error::bad("Invalid vocabulary."))?;
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut result = String::new();
    let mut cursor = 0;
    for found in pattern.find_iter(original) {
        if original[..found.start()]
            .chars()
            .next_back()
            .is_some_and(word)
            || original[found.end()..].chars().next().is_some_and(word)
        {
            continue;
        }
        let key = found.as_str().to_lowercase().replace('’', "'");
        if let Some(value) = terms.get(&key) {
            result.push_str(&original[cursor..found.start()]);
            result.push_str(value);
            cursor = found.end();
        }
        if result.len() > MAX_TEXT {
            return Err(Error::bad("Dictation suggestion too large."));
        }
    }
    result.push_str(&original[cursor..]);
    Ok(result)
}

pub(crate) async fn manage(s: &Service, context: ResumeContext, body: Value) -> Result<Value> {
    let auth = Authority::new(s, context, "manage", false).await?;
    let input: DictationInput = serde_json::from_value(body)
        .map_err(|_| Error::bad("Invalid French dictation request."))?;
    let chat = input.chat_id.to_string();

    match input.action {
        DictationAction::Status => {
            if input.audio.is_some()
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
            let text = tokio::time::timeout(
                Duration::from_secs(25),
                transcribe(s, &auth, &chat, &id, pcm),
            )
            .await
            .map_err(|_| unavailable())??;
            let mut response = json!({ "text": text });
            if !terms.is_empty() {
                response["suggestion"] = suggest(&text, &terms)?.into();
            }
            Ok(response)
        }
    }
}
