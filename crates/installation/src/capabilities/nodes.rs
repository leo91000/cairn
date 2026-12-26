//! Inventory and enrollment commands shared by the apps and both agent tools.
use super::{ResumeContext, decode};
use crate::{
    error::{Error, Result},
    nodes,
    service::Service,
};
use cairn_contracts::*;
use serde_json::{Value, json};

crate::capabilities::operations! {
    NodeOperation, NodeOperationId, NODE_OPERATIONS, node_operation;
    GetConversationPlacement = "get_conversation_placement", "read", GetPlacementInput => ConversationPlacement,
        "Read the conversation's placement and its agent's currently authorized nodes.";
    ConfigureConversationPlacement = "configure_conversation_placement", "manage", ConfigurePlacementInput => ConversationPlacement,
        "Replace pinned/preferred node selection within the conversation agent's current grants. This does not grant node access or exclusivity.";
    MoveToNode = "move_to_node", "run", MoveToNodeInput => NodeMoveStarted,
        "Move the conversation to an authorized node, including one on another execution backend. If the working environment has already expired, you can change the destination without discardWorkingFiles. Otherwise the move requires discardWorkingFiles: true and expires the environment, deleting its working files. The conversation history, attachments and artifacts are kept. The running turn stops and open questions close. A scheduled wait of an already completed turn can resume on the destination. When a turn stops with a pending wait, Cairn keeps the wait, recorded results and queued messages until the next message. The new environment waits for capacity while the node stays authorized. Background work also waits when the only free slots there are kept for messages from people. Returns an operation id; poll get_node_move_operation in separate tool calls. Validation failure leaves the current environment unchanged; once expired, files cannot be recovered.";
    GetNodeMoveOperation = "get_node_move_operation", "run", NodeMoveOperationInput => NodeMoveOperation,
        "Read this caller's node change or its final result. Poll in separate tool calls.";
    CancelNodeMoveOperation = "cancel_node_move_operation", "run", NodeMoveOperationInput => NodeMoveOperation,
        "Cancel this caller's node change before it is admitted, then poll its result. An admitted change has already expired the working environment.";
    ReleaseNodeReservation = "release_node_reservation", "manage", ReleaseExclusiveInput => ExclusiveReservation,
        "Release a node's exclusive reservation. Other work resumes only after the controller confirms release.";
    ListNodes = "list_nodes", "read" [outside], ListNodesInput => Vec<ExecutionNode>,
        "List node inventory, detected capacity, availability and current agent grants. A node with four slots or more keeps max(1, slots / 8) of them for messages from people: availableSlots includes them, but background work, such as a delegated task, normally cannot use them. occupiedBy names the conversations holding occupiedSlots. Check updateError for native supervisor recovery instructions. Tags and hardware do not grant authority.";
    ListNativeCallers = "list_native_callers", "manage" [outside], ListNodesInput => Vec<NativeCaller>,
        "List current installation people eligible for an explicit native trust selection.";
    CreateNodeEnrollment = "create_node_enrollment", "manage" [outside], CreateNodeEnrollmentInput => NodeEnrollment,
        "Invite a new machine, retaining the current certificate, identity, backend and single-use enrollment proof.";
    UpdateNode = "update_node", "manage" [outside], UpdateNodeInput => ExecutionNode,
        "Replace node configuration at its current revision. New trusted administrative people require explicit human owner confirmation.";
    ChangeNativeNodeMode = "change_native_node_mode", "manage" [outside], ChangeNativeNodeModeInput => NativeModeChangeOutput,
        "Preview or confirm the node's current native mode and exact affected access. Agents may propose administrator mode; only the authenticated owner can approve it.";
    UpdateNodeStorage = "update_node_storage", "manage" [outside], UpdateNodeStorageInput => ExecutionNode,
        "Replace a node's disk reserve at its current revision. Working disks stay on that node.";
    DeleteStaleDisks = "delete_stale_disks", "manage" [outside], DeleteStaleDisksInput => StaleDiskCleanup,
        "Permanently delete old working disks of deleted or moved conversations on this node. Check staleDisks in list_nodes first. Requires confirm: true. Supply a unique operationId for idempotent retries. Poll get_stale_disk_cleanup while pending is positive.";
    GetStaleDiskCleanup = "get_stale_disk_cleanup", "manage" [outside], GetStaleDiskCleanupInput => StaleDiskCleanup,
        "Read a cleanup batch for seven days. Reports confirmed disk count and inventory MiB, refusals, outstanding requests and disks scheduled for background retry.";
    RevokeNode = "revoke_node", "manage" [outside], RevokeNodeInput => NodeRevocation,
        "Revoke the node identity and its live grants, optionally releasing pinned/preferred placements. Every working environment on the node expires: its working files are lost; history, attachments and artifacts are kept. Requires discardWorkingFiles: true; a request without it is refused with that warning.";
}

impl NodeOperation {
    fn annotations(&self) -> Value {
        crate::capabilities::standard_annotations(
            self.scope == "read"
                || matches!(
                    self.id,
                    NodeOperationId::GetNodeMoveOperation | NodeOperationId::GetStaleDiskCleanup
                ),
        )
    }

    pub(crate) async fn invoke(
        &self,
        s: &Service,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        let audience = match &context {
            ResumeContext::Human(_) => None,
            ResumeContext::Public(_, credential) => credential
                .as_ref()
                .map(|credential| nodes::move_operations::Audience::Public(credential.clone())),
            ResumeContext::Installation(bearer) => Some(
                nodes::move_operations::Audience::Installation(crate::auth::hex_digest(bearer)),
            ),
        };
        context.require_scope(self.scope)?;
        let public_credential = match &context {
            ResumeContext::Public(_, credential) => {
                Some(credential.clone().ok_or_else(|| {
                    Error::unauthorized("A verified public credential is required.")
                })?)
            }
            ResumeContext::Human(_) | ResumeContext::Installation(_) => None,
        };
        let (_, authorize) = context.management(s, self.scope).await?;
        let before = authorize.clone();
        s.store.read(move |db| before.authorize(db)).await?;
        match self.id {
            NodeOperationId::GetConversationPlacement => {
                let input: GetPlacementInput = decode(input)?;
                let placement_authorization = authorize.clone();
                nodes::placement::configure_authorized(
                    s,
                    &input.chat_id.to_string(),
                    None,
                    move |db| placement_authorization.authorize(db),
                )
                .await
            }
            NodeOperationId::ConfigureConversationPlacement => {
                let input: ConfigurePlacementInput = decode(input)?;
                let chat = input.chat_id.to_string();
                let target = chat.clone();
                let native = crate::native::policy::run_authorization(&chat);
                nodes::placement::configure_authorized(
                    s,
                    &target,
                    Some(serde_json::to_value(input.selection)?),
                    move |db| {
                        authorize.authorize(db)?;
                        native(db)
                    },
                )
                .await
            }
            NodeOperationId::MoveToNode => {
                let input: MoveToNodeInput = decode(input)?;
                input.validate().map_err(Error::bad)?;
                let run = s.store.run(&input.chat_id.to_string()).await?;
                if run["environmentExpired"] != true {
                    crate::environment_expiration::require_discard(
                        input.discard_working_files,
                        crate::environment_expiration::WARNING,
                    )?;
                }
                let authorization = nodes::moves::Authorization::new(|_| Ok(()), public_credential)
                    .with_management_authorization(authorize);
                if let Some(audience) = audience {
                    return s.node_move_operations.start(
                        s.clone(),
                        run,
                        serde_json::to_value(input)?,
                        authorization,
                        audience,
                    );
                }
                nodes::moves::request_authorized(
                    s,
                    &run,
                    &serde_json::to_value(input)?,
                    authorization,
                )
                .await
            }
            NodeOperationId::GetNodeMoveOperation | NodeOperationId::CancelNodeMoveOperation => {
                let input: NodeMoveOperationInput = decode(input)?;
                let audience = audience.ok_or_else(|| {
                    Error::forbidden(
                        "Move operation results belong to their initiating tool caller.",
                    )
                })?;
                let id = input.operation_id.to_string();
                if self.id == NodeOperationId::CancelNodeMoveOperation {
                    s.node_move_operations.cancel(s, &id, &audience).await
                } else {
                    s.node_move_operations.get(s, &id, &audience).await
                }
            }
            NodeOperationId::ReleaseNodeReservation => {
                let input: ReleaseExclusiveInput = decode(input)?;
                nodes::exclusive::release_authorized(s, &input.reservation_id, None, move |db| {
                    authorize.authorize(db)
                })
                .await
            }
            NodeOperationId::ListNodes => {
                let _: ListNodesInput = decode(input)?;
                let _ = nodes::refresh_local(s).await;
                let result = nodes::typed_inventory(s).await?;
                authorize.recheck().await?;
                s.store
                    .read(move |db| {
                        authorize.authorize(db)?;
                        Ok(serde_json::to_value(result)?)
                    })
                    .await
            }
            NodeOperationId::ListNativeCallers => {
                let _: ListNodesInput = decode(input)?;
                nodes::native_callers_live(s, authorize).await
            }
            NodeOperationId::CreateNodeEnrollment => {
                let input: CreateNodeEnrollmentInput = decode(input)?;
                nodes::invite_live(s, serde_json::to_value(input)?, authorize).await
            }
            NodeOperationId::UpdateNode => {
                let input: UpdateNodeInput = decode(input)?;
                nodes::configure_node_live(
                    s,
                    &input.node_id.to_string(),
                    serde_json::to_value(input.node)?,
                    authorize,
                )
                .await
            }
            NodeOperationId::DeleteStaleDisks => {
                let input: DeleteStaleDisksInput = decode(input)?;
                if !input.confirm {
                    return Err(Error::bad(
                        "Confirm permanent deletion of old working disks with confirm: true.",
                    ));
                }
                nodes::cleanup::start(s, input, authorize).await
            }
            NodeOperationId::GetStaleDiskCleanup => {
                nodes::cleanup::status(s, decode(input)?, authorize).await
            }
            NodeOperationId::UpdateNodeStorage => {
                let input: UpdateNodeStorageInput = decode(input)?;
                nodes::configure_storage_live(
                    s,
                    &input.node_id.to_string(),
                    &serde_json::to_value(&input)?,
                    authorize,
                )
                .await
            }
            NodeOperationId::ChangeNativeNodeMode => {
                let input: ChangeNativeNodeModeInput = decode(input)?;
                let value = nodes::native_mode::change_live(
                    s,
                    &input.node_id.to_string(),
                    serde_json::to_value(input.change)?,
                    authorize,
                )
                .await?;
                let output = if value["previewId"].is_string() {
                    let preview: NativeModePreview = decode(value)?;
                    NativeModeChangeOutput::Preview {
                        preview_id: preview.preview_id,
                        preview: preview.preview,
                    }
                } else if value["status"] == "awaiting-owner" {
                    NativeModeChangeOutput::AwaitingOwner {
                        node: decode(value["node"].clone())?,
                        message: value["message"].as_str().unwrap_or_default().into(),
                    }
                } else {
                    NativeModeChangeOutput::Requested {
                        node: decode(value)?,
                    }
                };
                Ok(serde_json::to_value(output)?)
            }
            NodeOperationId::RevokeNode => {
                let input: RevokeNodeInput = decode(input)?;
                nodes::revoke_live(
                    s,
                    &input.node_id.to_string(),
                    json!({
                        "releasePlacements": input.release_placements,
                        "discardWorkingFiles": input.discard_working_files,
                    }),
                    authorize,
                )
                .await
            }
        }
    }
}
