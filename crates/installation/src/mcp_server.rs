mod chat_files;
pub(crate) mod chat_tools;
pub mod code_mode;
pub(crate) mod gateway_catalog;
mod model_result;
mod table_csv;

use crate::{
    error::{Error, Result, required},
    http::{App, Input},
    mcp_client::{LEGACY, MODERN, VERSIONS},
    rpc::jsonrpc::{Frame, Message},
    service::Service,
    store::Db,
    validation::{encoded_size, parse, text},
};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::{Arc, LazyLock};

const INVALID_REQUEST: i64 = -32600;
const UNSUPPORTED_VERSION: i64 = -32022;
const INTERNAL_ERROR: i64 = -32603;
/// Protocol version assumed when a request names none.
const DEFAULT_VERSION: &str = "2025-03-26";
const PROTOCOL_META: &str = "io.modelcontextprotocol/protocolVersion";

/// Listing results that modern clients may cache privately.
const CACHEABLE: [&str; 5] = [
    "server/discover",
    "tools/list",
    "resources/list",
    "resources/templates/list",
    "prompts/list",
];

// Leave headroom below the model-facing 1 MiB result budget: MCP serializes the
// result both as structured data and as escaped text for older clients.
const RUN_PAGE_BYTES: usize = 256 * 1024;

/// An entry of the management operation catalog (`schemas/mcp-operations.json`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogOperation {
    name: String,
    description: String,
    scope: String,
    #[serde(default)]
    destructive: bool,
    input_schema: Value,
}

static CATALOG: LazyLock<Vec<CatalogOperation>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../schemas/mcp-operations.json")).unwrap());

#[derive(Serialize)]
struct TextContent {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
}

/// A `tools/call` result.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolResult {
    content: [TextContent; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    structured_content: Option<Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_error: bool,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    meta: Option<Value>,
}

impl ToolResult {
    pub(crate) fn success(text: String, structured: Value) -> Self {
        Self {
            content: [TextContent { kind: "text", text }],
            structured_content: Some(structured),
            is_error: false,
            meta: None,
        }
    }

    pub(crate) fn failure(message: &str) -> Self {
        Self {
            content: [TextContent {
                kind: "text",
                text: message.to_owned(),
            }],
            structured_content: None,
            is_error: true,
            meta: None,
        }
    }

    /// Reports a failed call as a tool error, the protocol's way of showing it to the model.
    pub(crate) fn from_result(
        result: Result<Value>,
        describe: impl FnOnce(&Value) -> String,
    ) -> Result<Value> {
        let result = match result {
            Ok(value) => Self::success(describe(&value), value),
            Err(error) => Self::failure(&error.message),
        };
        Ok(serde_json::to_value(result)?)
    }
}

/// An empty listing for methods a server supports but has nothing for.
pub(crate) fn empty_listing(method: &str) -> Option<Value> {
    let key = match method {
        "resources/list" => "resources",
        "resources/templates/list" => "resourceTemplates",
        "prompts/list" => "prompts",
        _ => return None,
    };
    Some(Value::Object(Map::from_iter([(key.to_owned(), json!([]))])))
}

/// The MCP endpoints this server exposes.
enum Endpoint {
    /// `/mcp-installation`: opt-in installation tools, authorized by a run grant.
    Installation,
    /// `/mcp`: the owner's management tools, authorized by personal tokens.
    Management,
    /// `/mcp-workspace`: run-scoped workspace tools.
    Workspace,
    /// `/mcp-gateway/{id}`: a run-scoped proxy to a configured connection.
    Gateway(String),
}

impl Endpoint {
    /// The endpoint at exactly `path`: no other path is an MCP endpoint.
    fn of(path: &str) -> Option<Self> {
        match path {
            "/api/mcp" => Some(Self::Management),
            "/mcp-workspace" => Some(Self::Workspace),
            "/mcp-installation" => Some(Self::Installation),
            _ => path
                .strip_prefix("/mcp-gateway/")
                .filter(|id| !id.is_empty() && !id.contains('/'))
                .map(|id| Self::Gateway(id.to_owned())),
        }
    }
}

fn bearer(request: &Request) -> String {
    request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(kind, _)| kind.eq_ignore_ascii_case("bearer"))
        .map(|(_, value)| value.into())
        .unwrap_or_default()
}

async fn resource_metadata(s: &Service) -> String {
    format!(
        "{}/.well-known/oauth-protected-resource/mcp",
        crate::relay::beacon_address(&s.config.data_dir)
            .await
            .ok()
            .flatten()
            .map_or_else(String::new, |(origin, _)| origin)
    )
}

/// Checks the bearer for the endpoint. Management clients without a valid token
/// get the OAuth challenge that starts their sign-in.
async fn authenticate(s: &Service, endpoint: &Endpoint, bearer: &str) -> Result<Option<Response>> {
    match endpoint {
        Endpoint::Installation => {
            crate::installation_mcp::authorize(s, bearer).await?;
        }
        Endpoint::Workspace => {
            crate::project_workspaces::authorize(s, bearer).await?;
        }
        Endpoint::Gateway(id) => {
            crate::validation::uuid(id)?;
            s.mcps.grant(s, id, bearer).await?;
        }
        Endpoint::Management => {
            return Err(Error::unauthorized("Use the beacon MCP endpoint."));
        }
    }
    Ok(None)
}

fn bad_request(id: Value, message: &str) -> Response {
    let frame = Frame::error(id, INVALID_REQUEST, message, None);
    (StatusCode::BAD_REQUEST, Json(frame)).into_response()
}

fn valid_request(body: &Value, method: &str, id: &Value) -> bool {
    body["jsonrpc"] == "2.0"
        && !method.is_empty()
        && (id.is_null() || id.is_string() || id.is_number())
}

/// Modern requests repeat the method and version in headers; both must agree.
fn headers_match(input: &Input, method: &str, version: &str) -> bool {
    let header_method = input
        .headers
        .get("mcp-method")
        .and_then(|v| v.to_str().ok());
    let body_version = input.body["params"]["_meta"][PROTOCOL_META].as_str();
    !header_method.is_some_and(|m| m != method) && !body_version.is_some_and(|v| v != version)
}

pub async fn handle(State(app): State<App>, request: Request) -> Result<Response> {
    respond(&app.service, request).await
}

/// Run-scoped MCP received on the channel of `run`: a VM reaches only the
/// workspace, installation and gateway endpoints, with a token granted to that same run.
pub(crate) async fn run_scoped(s: &Arc<Service>, run: &str, request: Request) -> Result<Response> {
    if request.uri().path() == "/plugin-command" {
        let granted = crate::mcps::granted_run(s, &bearer(&request)).await?;
        if granted.as_deref() != Some(run) {
            return Err(Error::unauthorized(
                "Plugin run access expired or was revoked.",
            ));
        }
        return crate::plugins::command_response(s, request).await;
    }
    if request.uri().path() == "/browser-profile" {
        let granted = crate::mcps::granted_run(s, &bearer(&request)).await?;
        if granted.as_deref() != Some(run) {
            return Err(Error::unauthorized(
                "Browser profile access expired or was revoked.",
            ));
        }
        return crate::browser_profiles::channel_response(s, request).await;
    }
    let endpoint = Endpoint::of(request.uri().path());
    if !matches!(
        endpoint,
        Some(Endpoint::Workspace | Endpoint::Installation | Endpoint::Gateway(_))
    ) {
        return Err(Error::not_found("Not found."));
    }
    let granted = crate::mcps::granted_run(s, &bearer(&request)).await?;
    if granted.as_deref() != Some(run) {
        return Err(Error::unauthorized(
            "MCP run access expired or was revoked.",
        ));
    }
    respond(s, request).await
}

async fn respond(s: &Arc<Service>, request: Request) -> Result<Response> {
    let started = std::time::Instant::now();
    let bearer = bearer(&request);
    let endpoint =
        Endpoint::of(request.uri().path()).ok_or_else(|| Error::not_found("Not found."))?;
    let scopes = request
        .extensions()
        .get::<crate::auth::InstallationIdentity>()
        .and_then(|identity| identity.mcp_scopes.clone());
    let relayed_management = request.uri().path() == "/api/mcp";
    if relayed_management {
        if scopes.is_none() {
            return Err(Error::unauthorized(
                "A verified beacon MCP grant is required.",
            ));
        }
    } else if let Some(challenge) = authenticate(s, &endpoint, &bearer).await? {
        return Ok(challenge);
    }
    if request.method() != "POST" {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    let input = Input::read(request).await?;
    let body = &input.body;
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = text(body, "method");
    if !valid_request(body, method, &id) {
        return Ok(bad_request(id, "Invalid JSON-RPC request."));
    }
    let version = input
        .headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
        .or_else(|| body["params"]["_meta"][PROTOCOL_META].as_str())
        .unwrap_or(DEFAULT_VERSION);
    if !VERSIONS.contains(&version) {
        let data = json!({
            "requested": version,
            "supported": VERSIONS
        });
        let frame = Frame::error(
            id,
            UNSUPPORTED_VERSION,
            "Unsupported protocol version.",
            Some(data),
        );
        return Ok(Json(frame).into_response());
    }
    let modern = version == MODERN;
    if modern && !headers_match(&input, method, version) {
        return Ok(bad_request(
            id,
            "MCP request headers do not match the body.",
        ));
    }
    if id.is_null() {
        return Ok(StatusCode::ACCEPTED.into_response());
    }
    let migration_owner = input
        .identity
        .as_ref()
        .filter(|identity| {
            relayed_management && identity.role == crate::auth::InstallationRole::Owner
        })
        .map(|identity| identity.account_id.clone());
    let dispatched = crate::worker::held::CALL_ID
        .scope(
            id.clone(),
            crate::backend_migration::OWNER.scope(
                migration_owner,
                dispatch(
                    s,
                    &endpoint,
                    &bearer,
                    input.identity.as_ref(),
                    method,
                    &body["params"],
                    modern,
                ),
            ),
        )
        .await;
    if method == "initialize" || CACHEABLE.contains(&method) {
        let (endpoint, connection_id) = match &endpoint {
            Endpoint::Management => ("management", "unknown"),
            Endpoint::Workspace => ("workspace", "unknown"),
            Endpoint::Installation => ("installation", "unknown"),
            Endpoint::Gateway(id) => ("gateway", crate::performance::identity(id)),
        };
        tracing::info!(target: "cairn_performance", operation = "mcp_startup", event = "completed",
            endpoint, connection_id, method, elapsed_ms = started.elapsed().as_millis() as u64,
            success = dispatched.is_ok());
    }
    let dispatched = dispatched.and_then(|result| {
        finish_result(
            result,
            method,
            modern,
            matches!(endpoint, Endpoint::Gateway(_)),
        )
    });
    let frame = match dispatched {
        Ok(result) => Frame::strict(Message::Result { id, result }),
        Err(error) => {
            let code = if error.is_not_found() {
                crate::rpc::jsonrpc::METHOD_NOT_FOUND
            } else {
                INTERNAL_ERROR
            };
            Frame::error(id, code, &error.message, None)
        }
    };
    let mut response = Json(frame).into_response();
    response.headers_mut().insert(
        "mcp-protocol-version",
        HeaderValue::from_str(version).unwrap(),
    );
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Adapts a result to the negotiated protocol's result metadata.
fn finish_result(mut result: Value, method: &str, modern: bool, gateway: bool) -> Result<Value> {
    if !result.is_object() {
        return Err(Error::bad_gateway(
            "MCP response result must be an object. Tool outcome is unknown; do not repeat the operation automatically.",
        ));
    }
    if modern && CACHEABLE.contains(&method) {
        result["ttlMs"] = 0.into();
        result["cacheScope"] = "private".into();
    }
    if modern && result.get("resultType").is_none() {
        result["resultType"] = "complete".into();
    }
    if !modern && let Some(object) = result.as_object_mut() {
        object.remove("resultType");
    }
    if method == "tools/list" {
        return model_result::advertise(result, gateway);
    }
    if method == "tools/call" {
        return model_result::finish(result);
    }
    Ok(result)
}

async fn dispatch(
    s: &Arc<Service>,
    endpoint: &Endpoint,
    bearer: &str,
    identity: Option<&crate::auth::InstallationIdentity>,
    method: &str,
    params: &Value,
    modern: bool,
) -> Result<Value> {
    let gateway = matches!(endpoint, Endpoint::Gateway(_));
    let name = if gateway {
        "cairn-mcp-gateway"
    } else {
        "cairn-installation"
    };
    let server_info = json!({
        "name": name,
        "version": env!("CARGO_PKG_VERSION")
    });
    let capabilities = if gateway {
        json!({
            "tools": {},
            "resources": {},
            "prompts": {}
        })
    } else {
        json!({ "tools": {} })
    };
    match method {
        "server/discover" => Ok(json!({
            "supportedVersions": VERSIONS,
            "capabilities": capabilities,
            "_meta": { "io.modelcontextprotocol/serverInfo": server_info },
        })),
        "initialize" if !modern => {
            let offered = text(params, "protocolVersion");
            let chosen = if VERSIONS[1..].contains(&offered) {
                offered
            } else {
                LEGACY
            };
            Ok(json!({
                "protocolVersion": chosen,
                "capabilities": capabilities,
                "serverInfo": server_info,
            }))
        }
        "ping" => Ok(json!({})),
        _ => match endpoint {
            Endpoint::Workspace => crate::project_workspaces::rpc(s, bearer, method, params).await,
            Endpoint::Gateway(id) => proxy(s, id, bearer, method, params.clone()).await,
            Endpoint::Management => management(s, identity, method, params).await,
            Endpoint::Installation => crate::installation_mcp::rpc(s, bearer, method, params).await,
        },
    }
}

async fn management(
    s: &Arc<Service>,
    identity: Option<&crate::auth::InstallationIdentity>,
    method: &str,
    params: &Value,
) -> Result<Value> {
    if let Some(listing) = empty_listing(method) {
        return Ok(listing);
    }
    match method {
        "tools/list" => Ok(json!({ "tools": catalog() })),
        "tools/call" => {
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let owner = identity
                .filter(|identity| identity.role == crate::auth::InstallationRole::Owner)
                .map(|identity| identity.account_id.clone());
            // Keep verified public callers separate from run-scoped delegation.
            // Box the dispatcher so nested task-local scopes keep a bounded stack.
            crate::auth::MCP_ACCOUNT
                .scope(
                    identity.map(|identity| identity.account_id.clone()),
                    crate::native::policy::CALLER.scope(
                        owner,
                        Box::pin(call(s, identity, text(params, "name"), args)),
                    ),
                )
                .await
        }
        _ => Err(Error::not_found("Method not found")),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolAnnotations {
    read_only_hint: bool,
    destructive_hint: bool,
    open_world_hint: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OperationDescriptor {
    name: &'static str,
    description: &'static str,
    title: String,
    input_schema: &'static Value,
    #[serde(rename = "_meta")]
    meta: Value,
    annotations: ToolAnnotations,
}

pub(crate) fn operations() -> &'static [Value] {
    static OPERATIONS: LazyLock<Vec<Value>> = LazyLock::new(build_operations);
    &OPERATIONS
}

fn build_operations() -> Vec<Value> {
    let mut operations: Vec<Value> = CATALOG
        .iter()
        .map(|tool| {
            let name = tool.name.as_str();
            let scope = tool.scope.as_str();
            let destructive = tool.destructive
                || scope == "run"
                || name.starts_with("update_")
                || name == "save_skill";
            serde_json::to_value(OperationDescriptor {
                name,
                description: &tool.description,
                title: name.replace('_', " "),
                input_schema: &tool.input_schema,
                meta: json!({ "securitySchemes": [{ "type": "oauth2", "scopes": [scope] }] }),
                annotations: ToolAnnotations {
                    read_only_hint: scope == "read",
                    destructive_hint: destructive,
                    open_world_hint: scope != "read",
                },
            })
            .expect("serializable tool descriptor")
        })
        .collect();
    operations.extend(
        crate::capabilities::AGENT_OPERATIONS
            .iter()
            .map(crate::capabilities::AgentOperation::descriptor),
    );
    operations.extend(
        crate::capabilities::MCP_OPERATIONS
            .iter()
            .map(crate::capabilities::McpOperation::descriptor),
    );
    operations.extend(
        crate::capabilities::ACCOUNT_OPERATIONS
            .iter()
            .map(crate::capabilities::AccountOperation::descriptor),
    );
    operations.push(crate::capabilities::MANAGE_PLUGIN.descriptor());
    operations.extend(
        crate::capabilities::PLUGIN_PACKAGE_OPERATIONS
            .iter()
            .map(crate::capabilities::plugin_packages::PluginPackageOperation::descriptor),
    );
    operations.extend(
        crate::capabilities::NODE_OPERATIONS
            .iter()
            .map(crate::capabilities::NodeOperation::descriptor),
    );
    operations.extend(
        crate::capabilities::CHAT_OPERATIONS
            .iter()
            .map(crate::capabilities::conversations::ChatOperation::mcp_descriptor),
    );
    operations.extend(
        crate::capabilities::PROJECT_OPERATIONS
            .iter()
            .map(crate::capabilities::ProjectOperation::descriptor),
    );
    operations.extend(
        crate::rules::RULE_OPERATIONS
            .iter()
            .map(crate::rules::RuleOperation::descriptor),
    );
    operations.extend(
        crate::capabilities::PERSONAL_OPERATIONS
            .iter()
            .map(crate::capabilities::personal::PersonalOperation::descriptor),
    );
    operations.extend(
        crate::capabilities::SETTINGS_OPERATIONS
            .iter()
            .map(crate::capabilities::settings::SettingsOperation::descriptor),
    );
    operations.extend(
        crate::capabilities::RESOURCE_OPERATIONS
            .iter()
            .map(crate::capabilities::ResourceOperation::descriptor),
    );
    operations.extend(
        crate::capabilities::ARTIFACT_OPERATIONS
            .iter()
            .map(crate::capabilities::artifacts::ArtifactOperation::descriptor),
    );
    operations
}

pub(crate) fn catalog() -> Vec<Value> {
    serde_json::from_str(include_str!("../schemas/mcp-tools.json")).unwrap()
}

async fn call(
    s: &Arc<Service>,
    identity: Option<&crate::auth::InstallationIdentity>,
    name: &str,
    args: Value,
) -> Result<Value> {
    let scopes = identity
        .and_then(|identity| identity.mcp_scopes.as_ref())
        .ok_or_else(|| Error::unauthorized("A verified beacon MCP grant is required."))?;
    code_mode::call(
        s,
        code_mode::Authorization::Public(
            scopes.to_vec(),
            identity.and_then(|identity| identity.mcp_credential_digest.clone()),
        ),
        name,
        args,
    )
    .await
}

/// Both MCP transports reach the same typed handlers. Authentication, plan
/// filtering and the execution's parent scope belong to the transport.
pub(crate) async fn operation(
    s: &Arc<Service>,
    context: crate::capabilities::ResumeContext,
    name: &str,
    args: Value,
) -> Result<Value> {
    use crate::capabilities::*;

    if name == "manage_live_session" {
        return crate::live_sessions::manage(s, context, args).await;
    }
    if let Some(op) = artifact_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if let Some(op) = plugin_package_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if let Some(op) = crate::rules::rule_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if let Some(op) = mcp_operation(name) {
        return op.invoke(s, args, context, None).await;
    }
    if let Some(op) = agent_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if let Some(op) = account_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if let Some(op) = chat_operation(name) {
        return op.invoke(s, args, context, None).await;
    }
    if let Some(op) = node_operation(name) {
        // Keep placement futures off the shared RPC stack.
        return Box::pin(op.invoke(s, args, context)).await;
    }
    if let Some(op) = resource_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if let Some(op) = project_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if let Some(op) = personal_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if let Some(op) = settings_operation(name) {
        return op.invoke(s, args, context).await;
    }
    if name == "manage_plugin" {
        return MANAGE_PLUGIN.invoke(s, args, context).await;
    }
    // Only the remaining untyped operations use the legacy parser.
    let tool = CATALOG
        .iter()
        .find(|tool| tool.name == name)
        .ok_or_else(|| Error::not_found("Unknown operation"))?;
    match context {
        ResumeContext::Public(scopes, _) => {
            if !scopes.contains(&tool.scope) {
                return Err(Error::forbidden(format!(
                    "The {} scope is required.",
                    tool.scope
                )));
            }
            let args = parse(&format!("mcp:{name}"), args)?;
            invoke(s, name, args, None).await
        }
        ResumeContext::Installation(bearer) => {
            let args = parse(&format!("mcp:{name}"), args)?;
            crate::installation_mcp::invoke(s, &bearer, name, args).await
        }
        ResumeContext::Human(_) => Err(Error::forbidden("An MCP grant is required.")),
    }
}

fn event_preview(event: cairn_contracts::ChatEvent) -> Result<cairn_contracts::ChatEventPage> {
    use cairn_contracts::{ChatEventPage, EventPreview};
    let total_bytes = encoded_size(&event)? as u64;
    let complete = ChatEventPage::Complete { event };
    if encoded_size(&complete)? <= RUN_PAGE_BYTES - 2 {
        return Ok(complete);
    }
    let ChatEventPage::Complete { event } = complete else {
        unreachable!()
    };
    let mut preview = ChatEventPage::Truncated {
        total_bytes,
        preview: EventPreview {
            id: event.id,
            chat_id: event.chat_id,
            created_at: event.created_at,
            kind: None,
            text: None,
        },
    };
    if let ChatEventPage::Truncated {
        preview: fields, ..
    } = &mut preview
    {
        // Unknown adapter markers can themselves be oversized. The full event
        // remains addressable by ID; omit fields that do not fit the preview.
        let marker = event.kind.as_str().to_owned();
        let remaining = RUN_PAGE_BYTES - 1024;
        let marker_bytes = encoded_size(&marker)?;
        let text_bytes = encoded_size(&event.text)?;
        if marker_bytes <= remaining {
            fields.kind = Some(marker);
        }
        if marker_bytes.saturating_add(text_bytes) <= remaining {
            fields.text = Some(event.text);
        }
    }
    Ok(preview)
}

/// Keep the newest contiguous suffix of the UI window. A preview retains its
/// event ID for read_chat_content; trimming sets hasOlder and never skips a cursor.
pub(crate) fn bounded_history_window(
    page: cairn_contracts::HistoryPage,
) -> Result<cairn_contracts::ChatHistoryWindowOutput> {
    let mut events = Vec::new();
    let mut bytes = 2;
    let mut has_older = page.has_older;
    let mut oldest = page.oldest;
    for event in page.events.into_iter().rev() {
        let id = event.id;
        let preview = event_preview(event)?;
        let size = encoded_size(&preview)? + usize::from(!events.is_empty());
        if !events.is_empty() && bytes + size > RUN_PAGE_BYTES {
            has_older = true;
            break;
        }
        bytes += size;
        oldest = id;
        events.push(preview);
    }
    events.reverse();
    Ok(cairn_contracts::ChatHistoryWindowOutput {
        events,
        history: page.history,
        oldest,
        has_older,
    })
}

/// The newest cards before a position, as complete cards or explicit previews that
/// keep the card's identity, cursor and source event for read_chat_content.
pub(crate) fn chat_timeline(
    db: &Db<'_>,
    chat: &str,
    input: &cairn_contracts::ReadChatTimelineInput,
) -> Result<cairn_contracts::ChatTimelineOutput> {
    use cairn_contracts::{TimelineContent, TimelineCursor, TimelineEntryPage, TimelinePreview};
    const PREVIEW_BYTES: usize = 1024;
    let (first, newest) = crate::live::event_bounds(db, chat)?;
    let history = crate::live::history_token(db, chat, first)?;
    let changes = input.changes.as_ref();
    if changes.is_some_and(|cursor| cursor.history != history || cursor.revision > newest) {
        return Err(Error::conflict(
            "Timeline history changed; restart from the newest page.",
        ));
    }
    if input
        .snapshot
        .as_ref()
        .is_some_and(|cursor| cursor.history != history || cursor.revision > newest)
    {
        return Err(Error::conflict(
            "Timeline history changed; restart from the newest page.",
        ));
    }
    let (cards, mut has_older) = if let Some(cursor) = changes {
        let (mut cards, limited) =
            crate::timeline::changes_after(db, chat, cursor.revision, cursor.id.as_deref(), 101)?;
        let more = limited || cards.len() > 100;
        cards.truncate(100);
        (cards, more)
    } else {
        let (mut cards, more) = crate::timeline::page(db, chat, input.before, 100)?;
        cards.reverse();
        (cards, more)
    };
    let mut entries = Vec::new();
    let mut bytes = 2;
    let mut oldest = input.before;
    let mut last_change = None;
    for entry in cards {
        let position = entry.position;
        let cursor = (entry.revision, entry.id.clone());
        let total_bytes = encoded_size(&entry)? as u64;
        let complete = TimelineEntryPage::Complete {
            entry: Box::new(entry),
        };
        let page = if encoded_size(&complete)? <= RUN_PAGE_BYTES - 2 {
            complete
        } else {
            let TimelineEntryPage::Complete { entry } = complete else {
                unreachable!()
            };
            let entry = *entry;
            let (kind, text) = match &entry.content {
                TimelineContent::UserMessage { text, .. } => ("userMessage", text.as_str()),
                TimelineContent::AgentMessage { text, .. } => ("agentMessage", text.as_str()),
                TimelineContent::Notice { notice } => {
                    ("notice", notice.detail.as_deref().unwrap_or_default())
                }
            };
            let mut end = text.len().min(PREVIEW_BYTES);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            TimelineEntryPage::Truncated {
                total_bytes,
                preview: TimelinePreview {
                    id: entry.id.clone(),
                    position,
                    revision: entry.revision,
                    source: entry.source,
                    kind: kind.to_owned(),
                    text: text[..end].to_owned(),
                    snapshot: Box::new(crate::live::large_reference(entry).snapshot),
                },
            }
        };
        let size = encoded_size(&page)? + usize::from(!entries.is_empty());
        if !entries.is_empty() && bytes + size > RUN_PAGE_BYTES {
            has_older = true;
            break;
        }
        bytes += size;
        oldest = position;
        last_change = Some(cursor);
        entries.push(page);
    }
    if changes.is_none() {
        entries.reverse();
    }
    let has_more_changes = changes.is_some() && has_older;
    let change_cursor = if has_more_changes {
        let (revision, id) = last_change.expect("a bounded page always includes one card");
        TimelineCursor {
            revision,
            id: Some(id),
            history,
        }
    } else if let Some(snapshot) = &input.snapshot {
        snapshot.clone()
    } else {
        TimelineCursor {
            revision: newest,
            id: None,
            history,
        }
    };
    Ok(cairn_contracts::ChatTimelineOutput {
        entries,
        oldest,
        has_older: changes.is_none() && has_older,
        change_cursor,
        has_more_changes,
    })
}

pub(crate) fn read_chat_event_content(
    db: &Db<'_>,
    args: &cairn_contracts::ReadChatContentInput,
) -> Result<Value> {
    let chat_id = args.chat_id.to_string();
    let id = chat_id.as_str();
    let data = if let Some(snapshot) = &args.timeline_snapshot {
        if args.entry_id.as_deref() != Some(snapshot.id.as_str())
            || args.event_id.is_some()
            || encoded_size(snapshot)? > RUN_PAGE_BYTES - 1024
        {
            return Err(Error::bad("Invalid timeline content reference."));
        }
        table_csv::card(
            crate::timeline::snapshot_from_source(db, id, (**snapshot).clone())?,
            args.table_index,
        )?
    } else if let Some(entry_id) = &args.entry_id {
        table_csv::card(
            required(
                crate::timeline::entry(db, id, entry_id)?,
                "Timeline entry not found in this conversation",
            )?,
            args.table_index,
        )?
    } else if let Some(event_id) = args.event_id {
        let event = db
            .event_batch(id, event_id - 1, 1, RUN_PAGE_BYTES)?
            .into_iter()
            .find(|event| event.id == event_id);
        // Keep the stored payload as RawValue: reading every chunk must not rebuild
        // a potentially huge nested JSON object just to serialize it again.
        let event = required(event, "Event not found in this conversation")?;
        if let Some(retired) = crate::chats::continuation::read_retired_receipts(db, id, &event)? {
            serde_json::to_string(&retired)?
        } else {
            serde_json::to_string(&event)?
        }
    } else {
        return Err(Error::bad("Event or timeline reference required."));
    };
    chunk_chat_content(&data, args)
}

pub(crate) fn chunk_chat_content(
    data: &str,
    args: &cairn_contracts::ReadChatContentInput,
) -> Result<Value> {
    let chat_id = args.chat_id.to_string();
    let digest = crate::auth::hex_digest(data);
    let offset = usize::try_from(args.offset).map_err(|_| Error::bad("Invalid content offset."))?;
    if (offset > 0 || args.sha256.is_some()) && args.sha256.as_deref() != Some(&digest) {
        return Err(Error::conflict(
            "Content changed or checksum missing. Restart at offset 0 and pass the returned sha256 with each subsequent chunk.",
        ));
    }
    if offset > data.len() || !data.is_char_boundary(offset) {
        return Err(Error::bad(
            "Offset must be a UTF-8 byte boundary within the content. Use nextOffset from the previous response.",
        ));
    }
    // Bound the encoded response, including escaping and room for the envelope.
    // Large plain-text answers can use almost the entire budget instead of
    // requiring many more full-card checksum reads.
    let budget = RUN_PAGE_BYTES - 16 * 1024;
    let mut end = data.floor_char_boundary((offset + budget).min(data.len()));
    while serde_json::to_vec(&data[offset..end])?.len() > budget {
        end = data.floor_char_boundary(offset + (end - offset) / 2);
    }
    let chunk = cairn_contracts::ChatContentOutput {
        chat_id,
        event_id: args.event_id,
        entry_id: args.entry_id.clone(),
        encoding: "utf-8".into(),
        format: if args.table_index.is_some() {
            "csv"
        } else {
            "json"
        }
        .into(),
        offset: offset as i64,
        total_bytes: data.len() as i64,
        sha256: digest,
        data: data[offset..end].to_owned(),
        next_offset: (end < data.len()).then_some(end as i64),
    };
    Ok(serde_json::to_value(chunk)?)
}

pub(crate) async fn invoke(
    s: &Arc<Service>,
    name: &str,
    args: Value,
    bearer: Option<&str>,
) -> Result<Value> {
    let authorize = crate::installation_mcp::management_authorization(s, bearer).await?;
    match name {
        "get_chat_backend_migration" => {
            crate::backend_migration::preview_live(s, text(&args, "chatId"), authorize).await
        }
        "migrate_chat_backend" => s.migrate_chat_backend_live(args, authorize).await,

        "list_chat_attachments" | "read_chat_attachment" => {
            chat_files::invoke(s, name, args, bearer).await
        }

        _ => Err(Error::not_found("Unknown tool")),
    }
}

/// Once the upstream session is open, a failed request is the request's outcome,
/// not the connection's, unless the server withdrew access.
fn connection_failed(connected: bool, error: &Error) -> bool {
    !connected || error.is_unauthorized() || crate::mcp_client::upstream_access_denied(error)
}

/// Forwards an allowed request to the granted connection.
async fn proxy(
    s: &Arc<Service>,
    id: &str,
    bearer: &str,
    method: &str,
    params: Value,
) -> Result<Value> {
    if method == "tools/list" {
        return gateway_catalog::list(s, id, bearer).await;
    }
    if let Some(listing) = gateway_catalog::listings::first_page(method, &params) {
        return gateway_catalog::listings::list(s, id, bearer, listing).await;
    }
    let _guard = s.mcps.lock(id).await;
    let (server, scope, authority) = s.mcps.grant_authorized(s, id, bearer).await?;
    let authorize = crate::authorization::Authorization::live(s, authority.clone());
    if method == "tools/call" && !scope.allows(text(&params, "name")) {
        return Err(Error::forbidden("This tool is unavailable to this agent."));
    }
    let _change = (method == "tools/call").then(|| gateway_catalog::listings::Change::begin(s, id));
    let mut connected = false;
    let result = async {
        let mut client =
            crate::mcp_client::Client::connect_server_live(s, &server, authority.clone()).await?;
        connected = true;
        let unsupported = match method {
            "resources/list" | "resources/templates/list" => {
                client.capabilities.get("resources").is_none()
            }
            "prompts/list" => client.capabilities.get("prompts").is_none(),
            _ => false,
        };
        let result = match method {
            _ if unsupported => Ok(empty_listing(method).unwrap_or_default()),
            "tools/call"
            | "resources/list"
            | "resources/templates/list"
            | "resources/read"
            | "prompts/list"
            | "prompts/get" => client.request(method, params).await,
            _ => Err(Error::not_found("Method not found")),
        };
        client.close().await;
        result
    }
    .await;
    authority.recheck(s).await?;
    s.store
        .read({
            let authorize = authorize.clone();
            move |db| authorize.authorize(db)
        })
        .await?;
    if let Err(error) = &result
        && connection_failed(connected, error)
    {
        // Recheck the same gateway grant before publishing a failure after network work.
        s.mcps
            .record_discovery_live(s, server, Err(error.clone()), authorize)
            .await?;
    }
    result
}

/// OAuth sign-ins are bound to the identity validated at the API auth seam.
fn oauth_binding(input: &Input) -> Result<&str> {
    let identity = input
        .identity
        .as_ref()
        .ok_or_else(|| Error::unauthorized("Please sign in."))?;
    Ok(identity.oauth_binding())
}

pub async fn routes(s: &Arc<Service>, input: &Input) -> Result<Value> {
    let segments = input
        .path
        .trim_start_matches("/api/")
        .split('/')
        .collect::<Vec<_>>();
    match (input.method.as_str(), segments.as_slice()) {
        ("POST", ["mcps", "oauth", "callback"]) => {
            let parameters = serde_json::from_value(input.body.clone())?;
            if s.mcps.capture_native_callback(s, &parameters).await? {
                return Ok(json!({ "result": "native" }));
            }
            let outcome = s
                .mcps
                .callback_outcome(s, &parameters, oauth_binding(input)?)
                .await?;
            Ok(json!({
                "result": outcome.result,
                "connectionId": outcome.connection_id,
            }))
        }
        _ => {
            let (name, body) = match (input.method.as_str(), segments.as_slice()) {
                ("GET", ["mcps"]) => ("list_mcps", json!({})),
                ("POST", ["mcps"]) => ("create_mcp", input.body.clone()),
                ("POST", ["mcps", "probe"]) => ("probe_mcp", input.body.clone()),
                ("PUT", ["mcps", id]) => {
                    let command: cairn_contracts::UpdateMcpInput =
                        serde_json::from_value(input.body.clone())
                            .map_err(|e| Error::bad(e.to_string()))?;
                    if command.id != *id {
                        return Err(Error::bad("Connection identity does not match the path."));
                    }
                    ("update_mcp", input.body.clone())
                }
                ("DELETE", ["mcps", id]) => ("delete_mcp", json!({"id":id})),
                ("POST", ["mcps", id, "test-at-revision"]) => {
                    let command: cairn_contracts::TestMcpAtRevisionInput =
                        serde_json::from_value(input.body.clone())
                            .map_err(|e| Error::bad(e.to_string()))?;
                    if command.id != *id {
                        return Err(Error::bad("Connection identity does not match the path."));
                    }
                    ("test_mcp", input.body.clone())
                }
                ("POST", ["mcps", id, "disconnect"]) => ("disconnect_mcp", json!({"id":id})),
                ("POST", ["mcps", id, "connect"]) => {
                    let mut body = input.body.clone();
                    if !body.is_object() {
                        body = json!({});
                    }
                    body["id"] = (*id).into();
                    ("begin_mcp_connection", body)
                }
                ("POST", ["mcps", id, "callback"]) => ("mcp_connection_status", json!({"id":id})),
                ("POST", ["mcps", id, "cancel"]) => ("cancel_mcp_connection", json!({"id":id})),
                _ => return Err(Error::not_found("Not found")),
            };
            let context = crate::capabilities::ResumeContext::http(input)?;
            let binding = if input
                .identity
                .as_ref()
                .is_some_and(|identity| identity.mcp_scopes.is_none())
            {
                Some(oauth_binding(input)?.to_owned())
            } else {
                None
            };
            crate::capabilities::mcp_operation(name)
                .unwrap()
                .invoke(s, body, context, binding)
                .await
        }
    }
}

#[test]
fn management_operation_names_are_unique() {
    let mut names = std::collections::HashSet::new();
    for tool in operations() {
        let name = tool["name"].as_str().unwrap();
        assert!(names.insert(name), "duplicate operation {name}");
    }
}

#[cfg(test)]
mod run_scoped_browser_tests {
    use super::run_scoped;
    use crate::{config::Config, service::Service};
    use axum::{body::Body, http::Request};
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn run_scoped_browser_profile_enforces_same_run_bearer() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::for_test(dir.path());
        cfg.public_url = "http://localhost:4310".into();
        let s = Arc::new(Service::new(cfg).await.unwrap());
        std::fs::create_dir_all(&s.config.home).unwrap();

        let agent = s
            .store
            .agent(crate::config::MAIN_AGENT_ID)
            .await
            .unwrap()
            .unwrap();
        let mut updated = agent.clone();
        updated.settings.access.browser = true;
        s.store
            .transaction(move |db| db.save_agent(&updated))
            .await
            .unwrap();

        let run_a = crate::config::id();
        let run_b = crate::config::id();
        for run_id in [&run_a, &run_b] {
            let chat = s
                .chat_create(json!({ "agentId": crate::config::MAIN_AGENT_ID }))
                .await
                .unwrap();
            let _ = chat;
            let _ = run_id;
        }
        let chats = s.store.read(|db| db.conversations()).await.unwrap();
        let (chat_a, chat_b) = (chats[0].id.clone(), chats[1].id.clone());
        for chat_id in [&chat_a, &chat_b] {
            s.chat_send(
                chat_id,
                json!({ "id": crate::config::id(), "text": "Browse test" }),
            )
            .await
            .unwrap();
        }
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        for chat_id in [&chat_a, &chat_b] {
            s.store
                .change_run(
                    chat_id,
                    crate::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
                )
                .await
                .unwrap();
        }
        let run_val_a = s.store.run(&chat_a).await.unwrap();
        let run_val_b = s.store.run(&chat_b).await.unwrap();
        let tok_a =
            s.mcps.run_configuration(&s, &run_val_a).await.unwrap()["env"]["CAIRN_MCP_RUN_TOKEN"]
                .as_str()
                .unwrap()
                .to_owned();
        let tok_b =
            s.mcps.run_configuration(&s, &run_val_b).await.unwrap()["env"]["CAIRN_MCP_RUN_TOKEN"]
                .as_str()
                .unwrap()
                .to_owned();

        let make_req = |token: &str| {
            Request::builder()
                .method("POST")
                .uri("/browser-profile")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(json!({ "action": "pull_start" }).to_string()))
                .unwrap()
        };

        // Cross-run bearer on run_a's channel must be rejected with 401.
        let cross = run_scoped(&s, &chat_a, make_req(&tok_b)).await.unwrap_err();
        assert_eq!(cross.status, 401);

        // Matching bearer on run_a's channel succeeds.
        let ok = run_scoped(&s, &chat_a, make_req(&tok_a)).await.unwrap();
        assert_eq!(ok.status(), axum::http::StatusCode::OK);
    }
}
