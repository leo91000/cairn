package build.cairn.app.ui

import android.net.Uri
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.Saver
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.setValue
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.ChatFallback
import build.cairn.contracts.ChatGoal
import build.cairn.contracts.ChatInput
import build.cairn.contracts.ChatMessageInput
import build.cairn.contracts.CreateChatInput
import build.cairn.contracts.EditChatMessage
import build.cairn.contracts.EditChatMessageInput
import build.cairn.contracts.PlanApproval
import build.cairn.contracts.SendChatMessageInput
import build.cairn.contracts.SetChatPausedInput
import build.cairn.contracts.createChat
import build.cairn.contracts.editChatMessage
import build.cairn.contracts.getChat
import build.cairn.contracts.sendChatMessage
import build.cairn.contracts.setChatPaused
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import java.util.Base64
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.serialization.json.encodeToJsonElement

internal const val FIRST_MESSAGE_HANDOFF_MS = 5000L

/** What the page shows when a message leaves: a send keeps to it until it ends. */
internal class SendContext(
    /** The open conversation, or null when this message starts one. */
    val chatId: String?,
    val draftKey: String,
    val provider: String,
    val knownProjects: List<Project>?,
    val planAvailable: Boolean,
    /** A turn runs, or a message is on its way to one. */
    val responding: Boolean,
    val queued: Boolean,
    /** The queue is paused and keeps what is added to it. */
    val held: Boolean,
    val resumesOnSend: Boolean,
    /** Whether the page still shows, asked again at each step. */
    val open: () -> Boolean,
    /** A message joins the open conversation at once, under this identifier. */
    val launch: (String) -> Unit,
    /** The proposed plan changed before its approval arrived. */
    val planOutdated: () -> Unit,
    val sent: () -> Unit,
    val openChat: (String) -> Unit,
)

/**
 * The message a conversation page is writing, and what sending it already reached.
 *
 * A retry reuses the conversation created, the files uploaded and the message identifier, so a lost
 * response neither creates another conversation nor repeats the message.
 */
@Stable
internal class ComposerState
private constructor(
    draft: ChatDraft,
    /** Keeps the caret and IME composition; [text] reads it live. */
    val field: TextFieldState,
    outgoing: ChatMessage?,
) {
    constructor(
        draft: ChatDraft,
        outgoing: ChatMessage? = null,
    ) : this(draft, TextFieldState(safeDraftText(draft.text)), outgoing)

    val review = SensitiveDraft()
    val text by derivedStateOf { field.text.toString() }
    private val draftText by derivedStateOf { safeDraftText(text) }
    val ready by derivedStateOf { review.ready(text) }

    /** Where a new conversation starts. */
    var agent by mutableStateOf(draft.target?.agent.orEmpty())
    private var projectId by mutableStateOf(draft.target?.project.orEmpty())
    var project: String
        get() = projectId
        set(value) {
            if (value != projectId) review.clear()
            projectId = value
        }

    var agentProposed by mutableStateOf(draft.agentProposed)

    /** The conversation created for a first message that has yet to reach it. */
    var createdId by mutableStateOf(draft.created)
    var comparison by mutableStateOf(draft.comparison?.takeIf { it.safeComparisonText() })

    var provider by mutableStateOf(draft.provider)
    var model by mutableStateOf(draft.model)
    var reasoning by mutableStateOf(draft.reasoning)
    var speed by mutableStateOf(draft.speed)
    var planning by mutableStateOf(draft.plan)
    private var fallbackAt by mutableStateOf(draft.fallbackAt)

    private var catalog by mutableStateOf(draft.catalog)
    private var catalogAsked by mutableStateOf(draft.catalogAsked)

    private val choosesAssistant
        get() = model.isNotEmpty() || reasoning.isNotEmpty() || speed.isNotEmpty()

    /**
     * The coding agent this message asks for: the one chosen, or the one whose catalog was shown
     * when a choice was made before the agent was read. Empty, the message follows its agent.
     */
    val codingAgent
        get() = provider.ifEmpty { if (choosesAssistant && catalogAsked) catalog else "" }

    /**
     * The coding agent a message leaves with. A choice also stays with its catalog when
     * [agentProvider] changes after it: another device moved the conversation, or the agent was
     * edited. Empty, the server picks the agent's own.
     */
    fun sentProvider(agentProvider: String?): String = codingAgent.ifEmpty {
        val moved = choosesAssistant && catalog.isNotEmpty() && agentProvider != null
        if (moved) catalog else agentProvider.orEmpty()
    }

    /**
     * Applies a choice made in the catalog of [shown]. A model, or a first choice, comes from that
     * catalog; [agentProvider], the agent's own coding agent, is null until the agent is read.
     */
    fun choose(
        shown: String,
        agentProvider: String?,
        model: String = this.model,
        reasoning: String = this.reasoning,
        speed: String = this.speed,
    ) {
        if (!choosesAssistant || model != this.model) {
            catalog = shown
            catalogAsked = shown != agentProvider
        }
        this.model = model
        this.reasoning = reasoning
        this.speed = speed
    }

    /**
     * The model chosen for a message is kept for the next ones. Once the conversation has left it
     * for its [fallback], what is [chosen] for that model goes; only a new choice goes back.
     */
    fun followFallback(fallback: ChatFallback, chosen: ChosenModel) {
        if (fallback.at == fallbackAt) return
        fallbackAt = fallback.at
        // So does a message still sending its files; its other choices are read after them.
        val leaving = ChosenModel(sendingProvider.ifEmpty { fallback.provider }, model)
        if (leftWithFirstModel(fallback, leaving)) sendingProvider = ""
        // A send whose response was lost follows too: tried again, it stays the same message.
        val submitted =
            ChosenModel(submissionProvider.ifEmpty { fallback.provider }, submissionModel)
        if (submissionMovedKey.isNotEmpty() && leftWithFirstModel(fallback, submitted)) {
            submissionKey = submissionMovedKey
            submissionProvider = ""
            submissionModel = ""
        }
        if (!leftWithFirstModel(fallback, chosen)) return
        provider = ""
        model = ""
        reasoning = ""
        speed = ""
        forgetCatalog()
    }

    private fun forgetCatalog() {
        catalog = ""
        catalogAsked = false
    }

    /** A model belongs to its coding agent: another agent's starts on its own. */
    fun changeAgent(next: String, agents: List<Agent>) {
        fun providerOf(id: String) = agents.find { it.id == id }?.provider
        // Its agent may have been edited or deleted since the choice.
        val previous = catalog.ifEmpty { providerOf(agent) }
        val destination = providerOf(next)
        val acpChange =
            next != agent && (previous == ACP || destination == ACP || codingAgent == ACP)
        val kept = !acpChange && (codingAgent.isNotEmpty() || previous == destination)
        if (agent != next) review.clear()
        agent = next
        if (!kept) inheritAgentModel()
    }

    /** Preserve message text, attachments and Plan intent while dropping stale overrides. */
    fun inheritAgentModel() {
        provider = ""
        forgetCatalog()
        model = ""
        reasoning = ""
        speed = ""
    }

    fun incompatibleAcpChoice(agentProvider: String?, assignedModel: String): Boolean {
        val chosen = sentProvider(agentProvider)
        if (agentProvider == null || (agentProvider != ACP && chosen != ACP)) return false
        return chosen != agentProvider ||
            (model.isNotBlank() && acpInstance(model) != acpInstance(assignedModel))
    }

    // Per-file states: refused before upload, uploading, or failed to upload.
    var attachments by mutableStateOf(draft.attachments)
    var rejected by mutableStateOf(draft.rejected)
    val uploadProgress = mutableStateMapOf<String, Float>()
    val uploadErrors = mutableStateMapOf<String, String>()

    /** The queued message being edited. */
    var editing by mutableStateOf(draft.editing)

    /** The message identifier a retry reuses while [submissionKey] still describes its content. */
    var submissionId by mutableStateOf(draft.submissionId)
        private set

    /** The coding agent a message leaves with, while its files are still on their way. */
    private var sendingProvider = ""
    private var submissionKey by mutableStateOf(draft.submissionKey)
    private var submissionProvider by mutableStateOf(draft.submissionProvider)
    private var submissionModel by mutableStateOf(draft.submissionModel)

    /** [submissionKey] once the conversation has left its model for the fallback. */
    private var submissionMovedKey by mutableStateOf(draft.submissionMovedKey)

    /** The message shown before the conversation confirms it. */
    var outgoing by mutableStateOf(outgoing)

    var acceptedMessage by mutableStateOf("")
        private set

    val isEmpty
        get() = text.isBlank() && attachments.isEmpty() && rejected.isEmpty()

    /** The draft to keep; [page] names the page of a new conversation, null for an existing one. */
    fun draft(page: String?): ChatDraft =
        ChatDraft(
            text = draftText,
            model = model,
            reasoning = reasoning,
            attachments = attachments,
            editing = editing,
            submissionId = submissionId,
            submissionKey = submissionKey,
            submissionProvider = submissionProvider,
            submissionModel = submissionModel,
            submissionMovedKey = submissionMovedKey,
            provider = provider,
            catalog = catalog,
            catalogAsked = catalogAsked,
            rejected = rejected,
            plan = planning,
            speed = speed,
            fallbackAt = fallbackAt,
            target = ConversationTarget(agent, project).takeIf { page != null },
            page = page,
            created = createdId.takeIf { page != null },
            comparison = comparison.takeIf { page != null },
            agentProposed = agentProposed && page != null,
        )

    fun persist(vm: CairnViewModel, key: String, scope: String, page: String?) {
        val previous = vm.chatDrafts[key]
        val writer = previous?.page
        val replaced = page != null && writer != null && writer != page
        if (replaced || !vm.canSaveChatDraft(key, scope)) return
        val next = draft(page)
        // The last draft written comes last, so its place picks it up again.
        if (previous?.text != next.text || previous.target != next.target) vm.chatDrafts.remove(key)
        vm.chatDrafts[key] = next
    }

    /** Files over the limits stay visible as refused cards; the others join the draft. */
    fun attach(
        vm: CairnViewModel,
        uris: List<Uri>,
        mediaType: String? = null,
        staged: () -> Unit = {},
    ) {
        if (uris.isNotEmpty())
            vm.perform {
                try {
                    require(attachments.size + uris.size <= MAX_MESSAGE_ATTACHMENTS) {
                        "Vous pouvez joindre jusqu’à 8 fichiers."
                    }
                    val (accepted, refused) = files.stageAll(attachments, uris, mediaType)
                    attachments = attachments + accepted
                    rejected = rejected + refused
                } finally {
                    staged()
                }
            }
    }

    fun removeAttachment(files: Files, key: String) {
        files.discard(attachments.filter { it.attachment.id == key })
        attachments = attachments.filter { it.attachment.id != key }
        uploadErrors.remove(key)
    }

    fun clear(files: Files) {
        comparison = null
        files.discard(attachments)
        attachments = emptyList()
        rejected = emptyList()
        uploadErrors.clear()
        field.clearText()
        review.clear()
        editing = null
        forgetSubmission()
    }

    /** The next send goes out under a new message identifier. */
    private fun forgetSubmission() {
        submissionKey = ""
        submissionProvider = ""
        submissionModel = ""
        submissionMovedKey = ""
        submissionId = ""
    }

    /** [agentProvider] is null until the agent is read: the server then keeps picking its own. */
    fun edit(message: ChatMessage, agentProvider: String?) {
        editing = message.id
        review.clear()
        field.setTextAndPlaceCursorAtEnd(review.captureQueued(message.text))
        provider = message.provider.ifBlank { agentProvider.orEmpty() }
        forgetCatalog()
        model = message.model
        reasoning = message.reasoning
        planning = message.plan == true
        speed = message.speed
        attachments = message.attachments.map { DraftAttachment(it) }
    }

    /** The message being edited came back undelivered: the edit becomes an ordinary draft. */
    fun keepReturnedEdit(message: ChatMessage, goal: ChatGoal?) {
        editing = null
        review.revoke()
        val setGoal = commandText(message.text, goal) != message.text.trim()
        if (setGoal && goalCommand(text) == null)
            field.setTextAndPlaceCursorAtEnd("/goal ${text.trim()}")
    }

    /** Brings back messages a failed or stopped turn never delivered, ahead of any draft. */
    fun restore(returned: List<ChatMessage>, agentProvider: String?, goal: ChatGoal? = null) {
        // A send whose response was lost and whose message came back starts over with a new
        // identifier.
        if (returned.any { it.id == submissionId }) forgetSubmission()
        // The message comes back as written: its plan request and agent choices included.
        // A draft already written keeps its own agent choices; a plan request stays one.
        val empty = text.isBlank() && attachments.isEmpty()
        review.revoke()
        val restored = restoredComposer(returned, text, goal, review)
        review.reconcile(restored.text)
        field.setTextAndPlaceCursorAtEnd(restored.text)
        val kept = attachments.mapTo(mutableSetOf()) { it.attachment.id }
        attachments =
            attachments +
                restored.attachments.filter { kept.add(it.id) }.map { DraftAttachment(it) }
        if (empty) {
            provider = restored.provider.ifBlank { agentProvider.orEmpty() }
            forgetCatalog()
            model = restored.model
            reasoning = restored.reasoning
            speed = restored.speed
        }
        planning = planning || restored.plan
    }

    fun send(
        vm: CairnViewModel,
        context: SendContext,
        mode: String,
        plan: Boolean,
        planApproval: PlanApproval? = null,
        /** What the conversation keeps working toward, when this message sets its goal. */
        objective: String? = null,
    ) {
        vm.perform {
            try {
                sendingDraft(context.draftKey) {
                    deliver(this, context, mode, plan, planApproval, objective)
                }
            } catch (e: ApiException) {
                recover(this, context, e)
                throw e
            }
        }
    }

    private suspend fun deliver(
        vm: CairnViewModel,
        context: SendContext,
        mode: String,
        plan: Boolean,
        planApproval: PlanApproval?,
        objective: String?,
    ) {
        require(!plan || context.planAvailable) {
            "Le mode Plan nécessite Codex, Claude Code ou Antigravity. Désactivez Plan pour une demande ordinaire."
        }
        val draftText = text
        val body =
            if (planApproval != null) "Implémente le plan que tu as proposé."
            else objective ?: draftText.trim()
        val delivery = review.forDelivery(draftText, body)
        val reviewed = delivery != body
        sendingProvider = context.provider
        val direct =
            editing == null &&
                !context.held &&
                (mode == "steer" || (!context.responding && !context.queued))
        val chatId = context.chatId ?: createdId ?: create(vm, context, plan)
        upload(vm, chatId)
        val provider = sendingProvider
        // Keep inheritance live; only explicit choices override the next turn.
        val chosen =
            EditChatMessage(
                text = delivery,
                allowSensitiveText = true.takeIf { reviewed },
                mode = mode,
                provider = provider,
                model = model,
                reasoning = reasoning,
                plan = plan,
                speed = speed,
                attachmentIds = attachments.map { it.attachment.id },
            )
        // The mode is no part of the key: the first try may have started the turn that a second
        // one joins.
        fun keyOf(message: EditChatMessage): String {
            val asked = wireJson.encodeToJsonElement(message.copy(mode = "queue", provider = ""))
            // A retry can recognize a reviewed message without persisting the original.
            val fingerprint =
                if (reviewed)
                    Base64.getEncoder()
                        .encodeToString(
                            MessageDigest.getInstance("SHA-256")
                                .digest(asked.toString().toByteArray())
                        )
                else asked.toString()
            return "$chatId/${editing.orEmpty()}/$fingerprint/$planApproval/${objective != null}"
        }
        val key = keyOf(chosen)
        // Another coding agent makes another message. A first try left it to the server when the
        // agent was not read, as this one may: without a choice, it is the same message.
        val repeats =
            submissionProvider == provider ||
                (codingAgent.isEmpty() && (submissionProvider.isEmpty() || provider.isEmpty()))
        if (key != submissionKey || !repeats) {
            submissionKey = key
            submissionMovedKey = keyOf(chosen.copy(model = "", reasoning = "", speed = ""))
            submissionProvider = provider
            submissionModel = model
            submissionId = UUID.randomUUID().toString()
        }
        val content = chosen.copy(provider = submissionProvider)
        if (context.chatId == null)
            vm.draftProgress(context.draftKey, context.open()) {
                it.copy(
                    submissionKey = submissionKey,
                    submissionProvider = submissionProvider,
                    submissionModel = submissionModel,
                    submissionMovedKey = submissionMovedKey,
                    submissionId = submissionId,
                )
            }
        val edited = editing
        if (edited == null)
            outgoing =
                ChatMessage(
                    id = submissionId,
                    chatId = chatId,
                    text = body,
                    model = content.model,
                    reasoning = content.reasoning,
                    mode = mode,
                    status = "sending",
                    createdAt = System.currentTimeMillis(),
                    attachments = attachments.map { it.attachment },
                    provider = content.provider,
                    plan = plan,
                    speed = content.speed.orEmpty(),
                )
        if (direct && context.chatId != null) context.launch(submissionId)
        try {
            if (edited == null) {
                val messageId = submissionId
                vm.api.sendChatMessage(
                    SendChatMessageInput(
                        chatId = chatId,
                        message =
                            ChatMessageInput(
                                id = messageId,
                                text = content.text,
                                allowSensitiveText = content.allowSensitiveText,
                                mode = content.mode,
                                provider = content.provider,
                                model = content.model,
                                reasoning = content.reasoning,
                                plan = content.plan == true,
                                planApproval = planApproval,
                                goal = objective != null,
                                speed = content.speed.orEmpty(),
                                attachmentIds = content.attachmentIds,
                            ),
                    )
                )
                Analytics.turnSent(chatId, messageId)
                acceptedMessage = messageId
                Analytics.track(
                    "conversation_message_sent",
                    mapOf(
                        "coding_agent" to provider.ifEmpty { null },
                        "mode" to if (direct && mode != "steer") "send" else mode,
                        "plan_mode" to plan,
                        "attachment_count" to attachments.size,
                        "plan_approval" to (planApproval != null),
                    ),
                )
                if (objective != null) Analytics.track("conversation_goal_set")
                if (context.resumesOnSend)
                    vm.api.setChatPaused(SetChatPausedInput(chatId = chatId, paused = false))
            } else
                vm.api.editChatMessage(
                    EditChatMessageInput(chatId = chatId, messageId = edited, message = content)
                )
        } catch (e: Exception) {
            outgoing = null
            if (planApproval != null && e is ApiException && e.status == 409) {
                forgetSubmission()
                context.planOutdated()
            }
            throw e
        }
        if (planApproval == null) vm.draftSent(context.draftKey, text.trim(), context.open())
        context.sent()
        clear(vm.files)
        if (context.chatId == null) opened(vm, context, chatId, plan)
    }

    private suspend fun create(vm: CairnViewModel, context: SendContext, plan: Boolean): String {
        val chatId =
            vm.api
                .createChat(
                    CreateChatInput(
                        agentId = agent,
                        projectId = destination(context.knownProjects, project).ifEmpty { null },
                    )
                )
                .id
        createdId = chatId
        vm.draftProgress(context.draftKey, context.open()) { it.copy(created = chatId) }
        Analytics.track(
            "conversation_created",
            mapOf(
                "coding_agent" to context.provider.ifEmpty { null },
                "has_model" to model.isNotEmpty(),
                "has_reasoning" to reasoning.isNotEmpty(),
                "has_speed" to speed.isNotEmpty(),
                "plan_mode" to plan,
                "attachment_count" to attachments.size,
                "project_count" to if (project.isNotEmpty()) 1 else 0,
                "source" to "composer",
            ),
        )
        return chatId
    }

    /** Uploads the files this conversation does not hold yet. */
    private suspend fun upload(vm: CairnViewModel, chatId: String) {
        for (entry in attachments.toList()) {
            if (entry.localPath == null || entry.attachment.chatId == chatId) continue
            val key = entry.attachment.id
            uploadErrors.remove(key)
            uploadProgress[key] = 0f
            val uploaded =
                try {
                    vm.api.upload(
                        "/chats/${segment(chatId)}/attachments/${segment(key)}?name=${segment(entry.attachment.name)}",
                        File(entry.localPath),
                    ) {
                        uploadProgress[key] = it
                    }
                } catch (e: Exception) {
                    if (e !is CancellationException)
                        uploadErrors[key] = e.message ?: "Réseau indisponible"
                    throw e
                } finally {
                    uploadProgress.remove(key)
                }
            attachments = attachments.map {
                if (it.attachment.id == uploaded.id) it.copy(attachment = uploaded) else it
            }
        }
    }

    /** Hands the first message to the conversation it created. */
    private fun opened(vm: CairnViewModel, context: SendContext, chatId: String, plan: Boolean) {
        // This page may come back from the back stack: it then starts another one.
        createdId = null
        // Plan mode follows the first message into the conversation it created.
        if (plan) vm.chatDrafts[chatId] = ChatDraft(plan = true)
        outgoing?.let {
            val now = System.currentTimeMillis()
            vm.firstMessages.values.removeAll { first ->
                now - first.openedAt > FIRST_MESSAGE_HANDOFF_MS
            }
            vm.firstMessages[chatId] = FirstMessage(it, now)
        }
        // Closed meanwhile: the reader stays where they went.
        if (context.open()) context.openChat(chatId) else vm.draftSentTo(context.draftKey, chatId)
    }

    /** Decides what a retry may reuse once the conversation created for this message refused it. */
    private suspend fun recover(vm: CairnViewModel, context: SendContext, error: ApiException) {
        val created = createdId
        if (context.chatId != null || created == null || error.status !in setOf(404, 409)) return
        // Why it was refused: unknown when the conversation cannot be read.
        val found =
            if (error.status == 404) null
            else
                try {
                    vm.api.getChat(ChatInput(chatId = created))
                } catch (unread: ApiException) {
                    if (unread.status != 404) return
                    null
                } catch (_: IOException) {
                    return
                }
        // Deleted since: sending again makes another conversation.
        val gone = found?.lifecycle != "active"
        // Only a message returned unsent may go out again under a new identifier: an unconfirmed
        // one may have been delivered.
        val returned =
            found?.messages.orEmpty().any { it.id == submissionId && it.returnedTo != null }
        if (gone) createdId = null
        if (gone || returned) {
            forgetSubmission()
            vm.draftProgress(context.draftKey, context.open()) {
                it.copy(
                    created = it.created.takeIf { !gone },
                    submissionKey = "",
                    submissionMovedKey = "",
                    submissionId = "",
                )
            }
        }
    }

    companion object {
        /**
         * [outgoing] is never saved: a restored page only shows a first message just handed to it.
         */
        fun saver(outgoing: ChatMessage?): Saver<ComposerState, Any> =
            listSaver(
                save = {
                    listOf(
                        // Never serialize the editor undo stack.
                        with(TextFieldState.Saver) {
                            save(TextFieldState(it.draftText, it.field.selection))
                        },
                        wireJson.encodeToString(it.draft(page = "").copy(text = "")),
                    )
                },
                restore = {
                    ComposerState(
                        wireJson.decodeFromString<ChatDraft>(it[1] as String),
                        checkNotNull(TextFieldState.Saver.restore(checkNotNull(it[0]))),
                        outgoing,
                    )
                },
            )
    }
}
