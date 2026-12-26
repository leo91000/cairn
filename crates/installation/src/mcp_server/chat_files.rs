//! Bounded attachment reads: installation access never opens caller-supplied host paths.
use super::chat_tools::page;
use crate::platform::libc;
use crate::{
    authorization::Authorization,
    conversation_lifecycle::require_active,
    error::{Error, Result, required},
    service::Service,
    store::Db,
    validation::text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use cairn_contracts::{ListChatAttachmentsInput, ReadChatAttachmentInput};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

const CHUNK_BYTES: u64 = 192 * 1024;

fn active_chat(db: &Db<'_>, id: &str) -> Result<Value> {
    let chat = required(db.conversation_boundary(id)?, "Chat not found")?;
    require_active(&chat)?;
    Ok(chat)
}

fn guarded(authorize: Authorization, chat: &str) -> Authorization {
    let chat = chat.to_owned();
    authorize.with_guard(move |db: &Db<'_>| active_chat(db, &chat).map(|_| ()))
}

pub(crate) async fn list(
    s: &Service,
    input: ListChatAttachmentsInput,
    authorize: Authorization,
) -> Result<Value> {
    if input.offset > 9007199254740991 || !(1..=100).contains(&input.limit) {
        return Err(Error::bad("Invalid attachment page."));
    }
    let chat = input.chat_id.to_string();
    let authorize = guarded(authorize, &chat);
    authorize.recheck().await?;
    let check = authorize.clone();
    let result = s
        .store
        .read_snapshot(move |db| {
            check.authorize(db)?;
            let mut values: Vec<_> = db
                .attachments(&chat)?
                .into_iter()
                .map(serde_json::to_value)
                .collect::<std::result::Result<_, _>>()?;
            values.sort_by(|a, b| {
                a["createdAt"]
                    .as_i64()
                    .cmp(&b["createdAt"].as_i64())
                    .then_with(|| text(a, "id").cmp(text(b, "id")))
            });
            page(&values, &serde_json::to_value(&input)?, "attachments")
        })
        .await?;
    authorize.recheck().await?;
    Ok(result)
}

pub(crate) async fn read(
    s: &Service,
    input: ReadChatAttachmentInput,
    authorize: Authorization,
) -> Result<Value> {
    let chat = input.chat_id.to_string();
    let authorize = guarded(authorize, &chat);
    authorize.recheck().await?;
    let check = authorize.clone();
    let upload = s
        .store
        .read_snapshot(move |db| {
            check.authorize(db)?;
            required(
                db.uploaded_attachment(&chat, &input.attachment_id)?,
                "File not found in this chat",
            )
        })
        .await?;
    let path = upload.path(&s.config.data_dir);
    let record = serde_json::to_value(upload.metadata)?;
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await?;
    let metadata = file.metadata().await?;
    if !metadata.is_file() || metadata.len() != record["size"].as_u64().unwrap_or(u64::MAX) {
        return Err(Error::conflict("Stored file size changed."));
    }
    let offset = input.offset;
    let size = metadata.len();
    if offset > size {
        return Err(Error::bad(
            "Offset is beyond the file. Use nextOffset from the previous chunk.",
        ));
    }
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    let mut bytes = Vec::new();
    authorize.recheck().await?;
    file.take(CHUNK_BYTES).read_to_end(&mut bytes).await?;
    let next = offset + bytes.len() as u64;
    // A transfer cannot return data after the execution grant or chat was revoked.
    authorize.recheck().await?;
    s.store.read(move |db| authorize.authorize(db)).await?;
    Ok(json!({
        "file": record,
        "encoding": "base64",
        "offset": offset,
        "totalBytes": size,
        "data": STANDARD.encode(bytes),
        "nextOffset": (next < size).then_some(next),
    }))
}
