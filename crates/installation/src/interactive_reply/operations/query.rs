use super::*;
use crate::{
    capabilities,
    interactive_reply::{Access, bindings},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Map;
use std::cmp::Ordering;

#[cfg(test)]
mod tests;

const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_ROWS: usize = 20_000;
const MAX_COLUMNS: usize = 32;
const MAX_CELLS: usize = 100_000;
const MAX_PAGE: usize = 160 * 1024;

fn this_conversation() -> String {
    "self".to_owned()
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Query {
    pub(super) kind: String,
    // The guide documents `self`, this conversation, as the default source.
    #[serde(default = "this_conversation")]
    id: String,
    #[serde(default)]
    fields: Vec<String>,
    #[serde(default)]
    filter: String,
    predicate: Option<Predicate>,
    sort: Option<String>,
    #[serde(default)]
    descending: bool,
    aggregate: Option<String>,
    sample: Option<usize>,
    limit: Option<usize>,
    #[serde(skip_serializing)]
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Predicate {
    column: String,
    test: String,
    value: Value,
}

impl Query {
    fn validate(&self) -> Result<()> {
        if self.fields.len() > MAX_COLUMNS
            || self.filter.chars().count() > 200
            || self.cursor.as_deref().is_some_and(|c| c.len() > 80)
            || !(1..=100).contains(&self.limit.unwrap_or(50))
            || self.sample.is_some_and(|n| !(1..=1000).contains(&n))
        {
            return Err(Error::bad(
                "Use at most 32 fields, a short filter, 1–100 rows and 1–1000 samples.",
            ));
        }
        if let Some(p) = &self.predicate
            && (!matches!(p.test.as_str(), "eq" | "gt" | "lt") || !scalar(&p.value))
        {
            return Err(Error::bad("Use eq, gt or lt with a scalar value."));
        }
        Ok(())
    }
}

fn scalar(value: &Value) -> bool {
    match value {
        Value::Number(n) => n
            .as_f64()
            .is_some_and(|v| v.abs() <= 9_007_199_254_740_991.0),
        Value::String(s) => s.len() <= 16_384,
        Value::Null | Value::Bool(_) => true,
        _ => false,
    }
}

fn invalid() -> Error {
    Error::bad(
        "Use a bounded JSON record array or UTF-8 CSV/TSV with unique columns and scalar values.",
    )
}

// Read through the regular artifact operation. Each chunk revalidates the
// caller, conversation, immutable version and its presence on disk.
pub(super) async fn artifact(
    s: &Service,
    scope: &Scope,
    context: &ResumeContext,
    id: &str,
    limit: usize,
) -> Result<(Value, Vec<u8>)> {
    let id = super::canonical_uuid(id)?;
    let op =
        capabilities::artifact_operation("read_chat_artifact").expect("registered artifact reader");
    let mut data = Vec::new();
    loop {
        let response = op
            .invoke(
                s,
                json!({
                    "chatId": scope.chat,
                    "artifactId": id,
                    "offset": data.len(),
                }),
                context.clone(),
            )
            .await?;
        let file = &response["file"];
        let size = file["size"].as_u64().ok_or_else(invalid)?;
        if size == 0 {
            return Err(Error::bad("Empty artifacts cannot be read or revised."));
        }
        if size > limit as u64 {
            return Err(Error::too_large(format!(
                "Choose an artifact of at most {limit} bytes."
            )));
        }
        let chunk = STANDARD
            .decode(text(&response, "data"))
            .map_err(Error::internal)?;
        if chunk.is_empty() || file["id"] != id || data.len() + chunk.len() > size as usize {
            return Err(invalid());
        }
        data.extend_from_slice(&chunk);
        if data.len() == size as usize {
            // Older versions have no recorded digest; their reads cannot be checked.
            let expected = text(file, "digest");
            if !expected.is_empty() && hex::encode(Sha256::digest(&data)) != expected {
                return Err(Error::conflict("Artifact version changed."));
            }
            return Ok((file.clone(), data));
        }
    }
}

fn records(file: &Value, bytes: &[u8]) -> Result<(Vec<Value>, Option<Vec<String>>)> {
    let name = text(file, "name");
    let (kind, mime) = crate::artifacts::file::classify(name, bytes);
    if kind != "code" || file["kind"] != kind || file["mediaType"] != mime {
        return Err(invalid());
    }
    let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if extension == "json" {
        let rows = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        return Ok((rows, None));
    }
    if !matches!(extension.as_str(), "csv" | "tsv") {
        return Err(invalid());
    }
    let mut input = csv::ReaderBuilder::new()
        .delimiter(if extension == "csv" { b',' } else { b'\t' })
        .from_reader(bytes);
    let columns = input.headers().map_err(|_| invalid())?.clone();
    validate_names(&columns.iter().collect::<Vec<_>>())?;
    if columns.is_empty() {
        return Err(invalid());
    }
    let header_names: Vec<String> = columns.iter().map(str::to_owned).collect();
    let cap = MAX_ROWS.min(MAX_CELLS / columns.len());
    let rows = input
        .records()
        .take(cap + 1)
        .enumerate()
        .map(|(i, row)| {
            if i >= cap {
                return Err(invalid());
            }
            let row = row.map_err(|_| invalid())?;
            let record = columns
                .iter()
                .zip(row.iter())
                .map(|(key, value)| {
                    let item = if value.is_empty() {
                        Value::Null
                    } else if let Ok(n) = value.parse::<serde_json::Number>()
                        && scalar(&Value::Number(n.clone()))
                    {
                        Value::Number(n)
                    } else {
                        Value::String(value.to_owned())
                    };
                    (key.to_owned(), item)
                })
                .collect::<Map<_, _>>();
            Ok(Value::Object(record))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((rows, Some(header_names)))
}

fn validate_names(names: &[&str]) -> Result<()> {
    for (i, key) in names.iter().enumerate() {
        if i >= MAX_COLUMNS
            || key.trim().is_empty()
            || key.len() > 128
            || key.chars().any(char::is_control)
            || names[..i].contains(key)
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) async fn start(
    s: &Arc<Service>,
    scope: &Scope,
    context: ResumeContext,
    input: cairn_contracts::ListPluginResourcesInput,
) -> Result<Value> {
    if scope
        .config
        .policy
        .blocked_plugins
        .contains(&input.plugin_id)
    {
        return Err(denied());
    }
    if input.query.chars().count() > 200
        || input.resource_type.len() > 128
        || input.plugin_id.len() > 128
        || !(1..=10000).contains(&input.page)
        || input
            .agent_id
            .as_ref()
            .is_some_and(|a| a.to_string() != scope.agent)
    {
        return Err(Error::bad(
            "Check the resource page, query and current conversation agent.",
        ));
    }
    scope.recheck(s, true).await?;
    let plugin = input.plugin_id.clone();
    let started = capabilities::plugin_package_operation("list_plugin_resources")
        .expect("registered resource list")
        .invoke(s, serde_json::to_value(input)?, context)
        .await?;
    // Remember which plugin this read belongs to, so the policy also governs
    // loading its result and only the principal that started it can load it.
    // Re-checked with the write: a chat deleted or a policy changed while the
    // read started leaves no marker behind.
    let op_id = text(&started, "operation").to_owned();
    let key = plugin_read_key(scope, &op_id);
    let persist = async {
        scope.authority.recheck(s).await?;
        let audience = scope.clone();
        s.store
            .transaction(move |db| {
                audience.check(db, true)?;
                db.set(&key, &json!(plugin), Some(now() + 60 * 60_000))
            })
            .await
    }
    .await;
    if let Err(error) = persist {
        let _ = s.plugins.operations.cancel(&op_id);
        return Err(error);
    }
    Ok(started)
}

fn plugin_read_key(scope: &Scope, operation: &str) -> String {
    format!(
        "reply-plugin-read:{}:{}:{operation}",
        scope.chat, scope.principal
    )
}

async fn resource(
    s: &Arc<Service>,
    context: ResumeContext,
    kind: &str,
    id: &str,
    chat: &str,
) -> Result<Value> {
    let binding = json!({"kind":kind, "id":id, "chatId":chat});
    let target = if kind == "plan" { "text" } else { "json" };
    let mut doc = json!({
        "nodes":[{"kind":target, "bind":[binding]}]
    })
    .to_string();
    bindings::materialize(&mut doc, Access::Management(s, context, None)).await?;
    let result: Value = serde_json::from_str(&doc)?;
    let node = &result["nodes"][0];
    if target == "text" {
        return Ok(json!({"plan":node["label"]}));
    }
    let mut row = node["payload"].clone();
    // Bound lists (evidence and wait members) are single, inspectable values.
    for value in row.as_object_mut().ok_or_else(invalid)?.values_mut() {
        if value.is_array() {
            *value = Value::String(value.to_string());
        }
    }
    Ok(row)
}

pub(super) async fn read(
    s: &Arc<Service>,
    scope: &Scope,
    context: ResumeContext,
    mut query: Query,
) -> Result<Value> {
    static READS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let permit = READS
        .try_acquire()
        .map_err(|_| Error::too_many_requests("Reply queries are busy. Try again shortly."))?;
    query.validate()?;
    if query.id == "self" {
        query.id.clone_from(&scope.chat);
    }
    query.id = super::canonical_uuid(&query.id)?;
    let mut next_page = None;
    let mut header_columns = None;
    let rows = match query.kind.as_str() {
        "artifact" => {
            let (file, data) = artifact(s, scope, &context, &query.id, MAX_FILE).await?;
            let (rows, headers) = tokio::task::spawn_blocking(move || records(&file, &data))
                .await
                .map_err(Error::internal)??;
            header_columns = headers;
            rows
        }
        "plugin" => {
            let key = plugin_read_key(scope, &query.id);
            let plugin = s
                .store
                .read(move |db| db.kv(&key))
                .await?
                .ok_or_else(denied)?;
            if plugin
                .as_str()
                .is_none_or(|p| scope.config.policy.blocked_plugins.iter().any(|b| b == p))
            {
                return Err(denied());
            }
            let result = capabilities::plugin_package_operation("get_plugin_resource_operation")
                .expect("registered resource read")
                .invoke(s, json!({"operationId": query.id}), context)
                .await?;
            if result["state"] != "completed" {
                return Ok(json!({
                    "state": result["state"],
                    "source": format!("plugin:{}", query.id),
                    "at": now(),
                    "partial": true,
                    "rows": [],
                    "columns": [],
                    "total": 0,
                }));
            }
            let page = &result["result"]["page"];
            next_page = page["nextPage"].as_u64();
            let items = if let Some(items) = page["items"].as_array() {
                items.as_slice()
            } else {
                std::slice::from_ref(&result["result"]["resolution"]["resource"])
            };
            if items.iter().any(|r| !r.is_object()) {
                return Err(invalid());
            }
            items
                .iter()
                .map(|r| json!({"name":r["name"],"id":r["id"],"resourceType":r["resourceType"]}))
                .collect()
        }
        "job" | "task" | "conversation" | "plan" | "wait" => {
            if query.kind != "job" && query.id != scope.chat {
                return Err(denied());
            }
            vec![resource(s, context, &query.kind, &query.id, &scope.chat).await?]
        }
        _ => {
            return Err(Error::bad(
                "Use an artifact, plugin read, job, task, conversation, plan or wait.",
            ));
        }
    };
    let principal = scope.principal.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        page_with_columns(&query, &principal, rows, header_columns, next_page)
    })
    .await
    .map_err(Error::internal)?
}

fn compare(a: &Value, b: &Value) -> Ordering {
    let rank = |v: &Value| match v {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        _ => 3,
    };
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a
            .as_f64()
            .partial_cmp(&b.as_f64())
            .unwrap_or(Ordering::Equal),
        (Value::String(a), Value::String(b)) => a.cmp(b),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        _ => rank(a).cmp(&rank(b)),
    }
}

struct HashWriter(Sha256);

impl std::io::Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
fn page(q: &Query, audience: &str, data: Vec<Value>, next_page: Option<u64>) -> Result<Value> {
    page_with_columns(q, audience, data, None, next_page)
}

fn page_with_columns(
    q: &Query,
    audience: &str,
    mut data: Vec<Value>,
    header_columns: Option<Vec<String>>,
    next_page: Option<u64>,
) -> Result<Value> {
    let names = match data.first() {
        None => header_columns.unwrap_or_default(),
        Some(row) => row
            .as_object()
            .ok_or_else(invalid)?
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
    };
    validate_names(&names.iter().map(String::as_str).collect::<Vec<_>>())?;
    if data.len() > MAX_ROWS
        || data.len() * names.len() > MAX_CELLS
        || data.iter().any(|row| {
            row.as_object().is_none_or(|fields| {
                fields.len() != names.len()
                    || fields.is_empty()
                    || names
                        .iter()
                        .any(|k| fields.get(k).is_none_or(|v| !scalar(v)))
            })
        })
    {
        return Err(invalid());
    }

    let fields = if q.fields.is_empty() {
        &names
    } else {
        &q.fields
    };
    validate_names(&fields.iter().map(String::as_str).collect::<Vec<_>>())?;
    if !names.is_empty()
        && fields
            .iter()
            .chain(&q.sort)
            .chain(&q.aggregate)
            .chain(q.predicate.iter().map(|p| &p.column))
            .any(|k| !names.contains(k))
    {
        return Err(Error::bad("Select an existing column."));
    }
    let mut hasher = HashWriter(Sha256::new());
    serde_json::to_writer(&mut hasher, &(audience, q, &data, next_page))?;
    let revision = hex::encode(hasher.0.finalize());
    let offset = match &q.cursor {
        None => 0,
        Some(cursor) => cursor
            .split_once('.')
            .filter(|(version, _)| *version == revision)
            .and_then(|(_, part)| part.parse::<usize>().ok())
            .ok_or_else(|| {
                Error::conflict("Source or query changed. Restart at the first page.")
            })?,
    };
    let needle = q.filter.to_lowercase();
    data.retain(|row| {
        let matches = needle.is_empty()
            || fields.iter().any(|field| {
                let cell = &row[field];
                cell.as_str()
                    .map_or_else(|| cell.to_string(), str::to_owned)
                    .to_lowercase()
                    .contains(&needle)
            });
        matches
            && q.predicate.as_ref().is_none_or(|p| {
                let cell = &row[&p.column];
                match p.test.as_str() {
                    // Numbers compare by value, so 1 matches a cell written 1.0.
                    "eq" => match (cell.as_f64(), p.value.as_f64()) {
                        (Some(a), Some(b)) => a == b,
                        _ => cell == &p.value,
                    },
                    "gt" | "lt"
                        if !cell.is_null()
                            && std::mem::discriminant(cell) == std::mem::discriminant(&p.value) =>
                    {
                        compare(cell, &p.value)
                            == if p.test == "gt" {
                                Ordering::Greater
                            } else {
                                Ordering::Less
                            }
                    }
                    _ => false,
                }
            })
    });
    if let Some(key) = &q.sort {
        data.sort_by(|a, b| {
            let order = compare(&a[key], &b[key]);
            if q.descending { order.reverse() } else { order }
        });
    }
    let total = data.len();
    let mut stats = Value::Null;
    if let Some(key) = &q.aggregate {
        let mut count = 0usize;
        let mut sum = 0.0;
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for row in &data {
            if row[key].is_null() {
                continue;
            }
            let n = row[key]
                .as_f64()
                .ok_or_else(|| Error::bad("Aggregate a numeric column."))?;
            count += 1;
            sum += n;
            min = min.min(n);
            max = max.max(n);
        }
        stats = if count == 0 {
            json!({"count":0,"sum":0,"min":null,"max":null,"mean":null})
        } else {
            json!({"count":count,"sum":sum,"min":min,"max":max,"mean":sum/count as f64})
        };
    }
    let sampled = q.sample.unwrap_or(total).min(total);
    if offset > sampled {
        return Err(Error::bad("Invalid page offset."));
    }
    let mut rows = Vec::new();
    let mut size = 0;
    for i in offset..sampled.min(offset + q.limit.unwrap_or(50)) {
        let item = &data[i * total / sampled];
        let row: Map<_, _> = fields
            .iter()
            .map(|k| (k.clone(), item[k].clone()))
            .collect();
        size += encoded_size(&row)?;
        if size > MAX_PAGE {
            if rows.is_empty() {
                return Err(Error::too_large("Select fewer fields to fit one row."));
            }
            break;
        }
        rows.push(row);
    }
    let end = offset + rows.len();
    let cursor = (end < sampled).then(|| format!("{revision}.{end}"));
    Ok(json!({
        "source": format!("{}:{}", q.kind, q.id),
        "at": now(),
        "state": "completed",
        "revision": revision,
        "total": total,
        "columns": fields,
        "rows": rows,
        "stats": stats,
        "partial": offset > 0 || end < total || next_page.is_some(),
        "nextCursor": cursor,
        "nextPage": next_page,
        "query": q,
    }))
}
