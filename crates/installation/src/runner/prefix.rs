//! Response-local compression of repeated stdout lines (in particular cumulative
//! assistant snapshots). A cursor record can start or end anywhere, even inside
//! a UTF-8 character. Copy bytes from the same column of the preceding line,
//! then send the remainder literally. Never expose a suffix as an output event.
//! The first bytes after every GET are literal, including mid-line reconnects.
use crate::microvm::wire;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub(crate) const CONTENT_TYPE: &str = "application/vnd.cairn.log-prefix-v1+ndjson";

pub(crate) fn requested(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get("accept")
        .is_some_and(|value| value == CONTENT_TYPE)
}

const LINE_BYTES: usize = 256 * 1024;
const MIN_MATCH: usize = 128;

// v1 copies only canonical wire::write(Event::Output) records. A cursor
// spanning a later record could acknowledge an unseen turn completion.
fn matches_span(base: u64, offset: u64, length: usize) -> bool {
    const ENVELOPE: usize = b"{\"type\":\"output\",\"stderr\":false,\"data\":\"\"}\n".len();
    let encoded = length.div_ceil(3) * 4;
    offset.checked_sub(base) == Some((ENVELOPE + encoded) as u64)
}

#[derive(Default)]
pub(super) struct Prefix {
    // The part before column already belongs to this line. Longer lines
    // saturate at the bound and continue literally until the next newline.
    line: Vec<u8>,
    column: usize,
}

impl Prefix {
    pub(super) fn observe(&mut self, bytes: &[u8]) {
        // A pipe read usually contains at most one line end, at the end.
        // Use the optimized byte search even on large unmatched chunks.
        if let Some((_, rest)) = bytes.split_last()
            && rest.contains(&b'\n')
        {
            for part in bytes.split_inclusive(|byte| *byte == b'\n') {
                self.observe_part(part);
            }
        } else {
            self.observe_part(bytes);
        }
    }

    fn observe_part(&mut self, part: &[u8]) {
        let count = part.len().min(LINE_BYTES - self.column);
        let end = self.column + count;
        if end > self.line.len() {
            self.line.resize(end, 0);
        }
        self.line[self.column..end].copy_from_slice(&part[..count]);
        self.column = end;
        if part.ends_with(b"\n") {
            self.line.truncate(end);
            self.column = 0;
        }
    }

    // A matched span is already in place. It cannot contain a newline
    // except at the very end, where it finishes an identical line.
    fn advance(&mut self, count: usize, tail: &[u8]) {
        self.column += count;
        if count > 0 && self.line[self.column - 1] == b'\n' {
            self.column = 0;
        }
        self.observe(tail);
    }

    pub(super) fn encode(&mut self, event: &Value, base: u64, offset: u64) -> Option<Value> {
        if event["type"] != "output" || event["stderr"] != false {
            return None;
        }
        let bytes = STANDARD.decode(event["data"].as_str()?).ok()?;
        let previous = &self.line[self.column..];
        // Compare whole blocks on the common path. Any remaining bytes
        // travel literally, including a partial block at the first mismatch.
        let count = previous
            .chunks_exact(MIN_MATCH)
            .zip(bytes.chunks_exact(MIN_MATCH))
            .take_while(|(a, b)| a == b)
            .count()
            * MIN_MATCH;
        self.advance(count, &bytes[count..]);

        (count > 0 && bytes.len() <= wire::MAX_CHUNK && matches_span(base, offset, bytes.len()))
            .then(|| {
                json!({
                    "type": "stdout.prefix",
                    "base": base,
                    "offset": offset,
                    "count": count,
                    "length": bytes.len(),
                    "tail": STANDARD.encode(&bytes[count..]),
                })
            })
    }

    pub(super) fn expand(&mut self, packet: &Value, base: u64, offset: u64) -> Option<Vec<u8>> {
        if packet["base"].as_u64() != Some(base) {
            return None;
        }
        let count = packet["count"].as_u64().filter(|count| {
            *count > 0 && *count <= wire::MAX_CHUNK as u64 && count.is_multiple_of(MIN_MATCH as u64)
        })? as usize;
        let prefix = self.line[self.column..].get(..count)?;
        let tail = packet["tail"].as_str()?;
        if tail.len() > wire::MAX_CHUNK.div_ceil(3) * 4 {
            return None;
        }
        let mut bytes = prefix.to_vec();
        STANDARD.decode_vec(tail, &mut bytes).ok()?;
        // An aligned but shortened copy can still make valid JSON. Check
        // the original byte count before publishing or advancing history.
        if packet["length"].as_u64() != Some(bytes.len() as u64)
            || bytes.len() > wire::MAX_CHUNK
            || !matches_span(base, offset, bytes.len())
        {
            return None;
        }
        self.advance(count, &bytes[count..]);
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_history_handles_split_lines_replacements_and_exact_repeats() {
        let repeated = format!("{}\n", "a".repeat(255));
        let long = format!("{}\n", "🌱".repeat(LINE_BYTES / 4 + 128));
        let text = format!("{repeated}{repeated}b\n{long}{long}{repeated}{repeated}");
        for width in [127, 128, 256, 4093, wire::MAX_CHUNK, wire::MAX_CHUNK + 1] {
            let mut writer = Prefix::default();
            let mut reader = Prefix::default();
            let mut offset = 0;
            let mut saved = 0;
            for chunk in text.as_bytes().chunks(width) {
                let event = json!({
                    "type": "output",
                    "stderr": false,
                    "data": STANDARD.encode(chunk),
                });
                let next = offset + event.to_string().len() as u64 + 1;
                if let Some(packet) = writer.encode(&event, offset, next) {
                    assert!((MIN_MATCH..=wire::MAX_CHUNK).contains(&chunk.len()));
                    let bytes = reader.expand(&packet, offset, next).unwrap();
                    assert_eq!(bytes, chunk);
                    saved += packet["count"].as_u64().unwrap();
                } else {
                    reader.observe(chunk);
                }
                assert!(reader.line.len() <= LINE_BYTES);
                offset = next;
            }
            if (MIN_MATCH..=wire::MAX_CHUNK).contains(&width) {
                assert!(saved > LINE_BYTES as u64 / 2);
            }
        }
    }
}
