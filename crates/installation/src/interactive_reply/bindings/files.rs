use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::io::AsyncReadExt;

const DATA_LIMIT: u64 = 16 * 1024;
const MEDIA_LIMIT: u64 = 64 * 1024 * 1024;

pub(super) async fn read(access: &Access<'_>, reference: &Reference) -> Result<(Value, Vec<u8>)> {
    let id = reference.id.clone();
    match access {
        Access::Management(s, context, _) => {
            let chat = reference.chat_id.as_ref().ok_or_else(denied)?;
            access.record_read(chat).await?;
            let result = capabilities::artifact_operation("read_chat_artifact")
                .expect("artifact read registered")
                .invoke(
                    s,
                    json!({"chatId":chat,"artifactId":id,"offset":0}),
                    context.clone(),
                )
                .await?;
            let data = STANDARD
                .decode(text(&result, "data"))
                .map_err(Error::internal)?;
            Ok((result["file"].clone(), data))
        }
        Access::Workspace(s, token) => {
            // Workspace publication identifies a file of this execution. A
            // reference never grants a run read access to another turn.
            let token = token.to_string();
            let owner = reference.chat_id.clone();
            let file = s
                .store
                .read(move |db| {
                    let run = workspace::authorize_in(db, &token)?;
                    let chat = text(&run, "chatId");
                    if owner.as_ref().is_some_and(|c| c != chat) {
                        return Err(denied());
                    }
                    let message = crate::waits::execution_id(&run)
                        .as_str()
                        .ok_or_else(denied)?;
                    let item = db
                        .artifact(chat, &id)?
                        .filter(|f| f.message_id.as_deref() == Some(message))
                        .ok_or_else(denied)?;
                    Ok(item)
                })
                .await?;
            let path = s.config.data_dir.join("artifacts").join(&file.id);
            let input = tokio::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
                .await?;
            let metadata = input.metadata().await?;
            if !metadata.is_file() || metadata.len() != file.size {
                return Err(Error::conflict("Artifact version changed."));
            }
            let mut data = Vec::new();
            input.take(DATA_LIMIT).read_to_end(&mut data).await?;
            Ok((serde_json::to_value(file)?, data))
        }
    }
}

fn invalid() -> Error {
    Error::bad("Check the artifact version, MIME type, size and data shape against this view.")
}

pub(super) fn bind(node: &mut Value, file: &Value, data: &[u8], source: &str) -> Result<()> {
    let target = text(node, "kind").to_owned();
    let name = text(file, "name");
    let size = file["size"].as_u64().ok_or_else(invalid)?;
    let (kind, mime) = crate::artifacts::file::classify(name, data);
    if size == 0 || size > MEDIA_LIMIT || kind != file["kind"] || mime != file["mediaType"] {
        return Err(invalid());
    }
    let source = format!("{source} · v{} · {mime} · {size} B", file["version"]);
    match (target.as_str(), kind) {
        ("visual", "image")
            if matches!(
                mime,
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            ) => {}
        ("media", "pdf") if node.get("pages").is_some() => (),
        ("media", "video" | "audio") if node.get("pages").is_none() => (),
        ("table" | "chart" | "json", "code") if size <= DATA_LIMIT && size == data.len() as u64 => {
            if hex::encode(Sha256::digest(data)) != file["digest"] {
                return Err(invalid());
            }
            let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            if target == "json" && ext == "json" {
                node["payload"] = serde_json::from_slice(data).map_err(|_| invalid())?;
                node["help"] = source.into();
            } else if target != "json" {
                node["rows"] = rows(&node["columns"], &ext, data)?;
                node["source"] = source.into();
            } else {
                return Err(invalid());
            }
            return Ok(());
        }
        _ => return Err(invalid()),
    }
    node["artifact"] = file["id"].clone();
    node["help"] = source.into();
    Ok(())
}

fn rows(schema: &Value, extension: &str, data: &[u8]) -> Result<Value> {
    let columns = schema
        .as_array()
        .filter(|v| (1..=8).contains(&v.len()))
        .ok_or_else(invalid)?;
    let ids = columns.iter().map(|c| text(c, "id")).collect::<Vec<_>>();
    let records = match extension {
        "csv" | "tsv" => {
            let mut input = csv::ReaderBuilder::new()
                .delimiter(if extension == "csv" { b',' } else { b'\t' })
                .from_reader(data);
            if !input
                .headers()
                .map_err(|_| invalid())?
                .iter()
                .eq(ids.iter().copied())
            {
                return Err(invalid());
            }
            input
                .records()
                .take(101)
                .map(|row| {
                    let row = row.map_err(|_| invalid())?;
                    row.iter()
                        .zip(columns)
                        .map(|(value, column)| {
                            if value.is_empty() {
                                Ok(Value::Null)
                            } else if column["type"] == "number" {
                                value
                                    .parse::<serde_json::Number>()
                                    .map(Value::Number)
                                    .map_err(|_| invalid())
                            } else {
                                Ok(json!(value))
                            }
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .collect::<Result<Vec<_>>>()?
        }
        "json" => {
            let rows: Vec<serde_json::Map<String, Value>> =
                serde_json::from_slice(data).map_err(|_| invalid())?;
            rows.into_iter()
                .map(|mut row| {
                    if row.len() != ids.len() {
                        return Err(invalid());
                    }
                    ids.iter()
                        .map(|id| row.remove(*id).ok_or_else(invalid))
                        .collect::<Result<Vec<_>>>()
                })
                .collect::<Result<Vec<_>>>()?
        }
        _ => return Err(invalid()),
    };
    if !(1..=100).contains(&records.len()) {
        return Err(invalid());
    }
    let mut result = Vec::new();
    for (index, cells) in records.into_iter().enumerate() {
        // Never allow artifact arrays to become expressions in a table.
        for (v, c) in cells.iter().zip(columns) {
            if !(v.is_null()
                || v.is_number() && c["type"] == "number"
                || v.is_string() && c["type"] == "string")
            {
                return Err(invalid());
            }
        }
        result.push(json!({"id":format!("row{}",index+1),"cells":cells}));
    }
    Ok(Value::Array(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_fits_both_native_viewers() {
        let header = b"0000ftypisom";
        let mut movie = json!({"kind":"media"});
        let mut file = json!({
            "name":"demo.mp4","size":MEDIA_LIMIT,"kind":"video","id":"demo",
            "version":1,"mediaType":"video/mp4",
        });
        bind(&mut movie, &file, header, "Demo").unwrap();
        assert_eq!(movie["artifact"], "demo");
        file["size"] = json!(MEDIA_LIMIT + 1);
        assert!(bind(&mut movie, &file, header, "Demo").is_err());

        for (name, bytes) in [
            ("test.bmp", b"BM".as_slice()),
            ("test.avif", b"0000ftypavif"),
        ] {
            let (kind, mime) = crate::artifacts::file::classify(name, bytes);
            let image = json!({"name":name,"size":bytes.len(),"kind":kind,"mediaType":mime,"id":"x","version":1});
            assert!(bind(&mut json!({"kind":"visual"}), &image, bytes, "Image").is_err());
        }
    }

    #[test]
    fn typed_data_requires_the_exact_version_and_literal_cells() {
        let cols = json!([{"id":"name","type":"string"},{"id":"cost","type":"number"}]);
        let csv = b"name,cost\r\n\"a,b\",12.5\r\n";
        let mut table = json!({"kind":"table","columns":cols});
        let mut file = json!({
            "name":"cost.csv","size":csv.len(),"kind":"code","version":2,
            "mediaType":"text/plain; charset=utf-8","digest":hex::encode(Sha256::digest(csv)),
        });
        bind(&mut table, &file, csv, "Source").unwrap();
        assert_eq!(table["rows"][0]["cells"], json!(["a,b", 12.5]));
        assert!(table["source"].as_str().unwrap().contains("v2"));
        file["digest"] = json!("stale");
        assert!(bind(&mut table, &file, csv, "Source").is_err());
        file["mediaType"] = json!("text/html");
        assert!(bind(&mut table, &file, csv, "Source").is_err());
        assert_eq!(
            rows(&cols, "json", br#"[{"name":"a,b","cost":12.5}]"#).unwrap(),
            table["rows"]
        );
        assert!(rows(&cols, "json", br#"[{"name":["get","hidden"],"cost":1}]"#).is_err());
        assert!(rows(&cols, "csv", b"cost,name\n1,a").is_err());
        assert!(rows(&cols, "tsv", b"name\tcost\na\ttrue").is_err());
    }
}
