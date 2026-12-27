package build.cairn.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import java.util.UUID
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

private val quotaMessage =
    Regex(
        "^(?:you['’]ve hit your (?:(?:usage|session|weekly|spend|individual spend) )?limit|you have hit your (?:usage )?limit|usage limit (?:has been )?(?:reached|exceeded)|claude ai usage limit reached|(?:5-hour|session|weekly|opus) limit reached)\\b",
        RegexOption.IGNORE_CASE,
    )

internal fun isQuotaMessage(message: String?) =
    quotaMessage.containsMatchIn(message.orEmpty().trim())

internal data class ChatQuota(
    val provider: String,
    val message: String,
    val spend: Boolean,
    val reset: String?,
    val automatic: Boolean,
    val refusalTitle: String? = null,
    val canResumeRefusal: Boolean = false,
    val requiresFollowUp: Boolean = false,
    /** Why the agent's fallback did not take over either. */
    val fallback: String? = null,
)

private const val FRESH_INPUT = " Send a new message to continue."

private fun antigravityRefusalTitle(message: String?): String? =
    when (message) {
        "The Antigravity model is temporarily unavailable." ->
            "Modèle Antigravity temporairement indisponible"
        "Antigravity is temporarily rate limiting requests." ->
            "Limite de débit Antigravity atteinte"
        "Antigravity refused the request (429).",
        "Antigravity refused the request (429). Try again or choose another coding agent." ->
            "Antigravity a refusé la requête (429)"
        else -> null
    }

/** A live account wait that recovers automatically, without reconnecting an account. */
internal fun isQuotaWait(status: String, reason: String?, accountRequired: String?): Boolean =
    status in listOf("running", "queued") &&
        accountRequired.isNullOrEmpty() &&
        Regex(
                "^(?:Usage exhausted\\.|Waiting for a .+ account with available usage\\.)",
                RegexOption.IGNORE_CASE,
            )
            .containsMatchIn(reason.orEmpty())

/** A saved failure needs manual resume; only the manager's explicit wait is automatic. */
internal fun chatQuota(execution: ConversationExecution?, cards: List<TimelineCard>): ChatQuota? {
    if (execution == null) return null
    // The server marks the current turn's usage-limit failure, with the reset the engine gave.
    val current =
        cards
            .lastOrNull { card ->
                card.chatId == execution.chatId &&
                    (card.content as? build.cairn.contracts.TimelineContent.C)
                        ?.notice
                        ?.quota
                        ?.current == true
            }
            ?.let { (it.content as build.cairn.contracts.TimelineContent.C).notice.quota }
    val failureMessage = current?.message.orEmpty()
    val failureReset = current?.resetsAt
    val exhausted =
        execution.active &&
            execution.accountWaitReason.orEmpty().startsWith("Usage exhausted.", ignoreCase = true)
    val admission =
        execution.active &&
            Regex("^Waiting for a .+ account with available usage\\.", RegexOption.IGNORE_CASE)
                .containsMatchIn(execution.accountWaitReason.orEmpty())
    val waiting = exhausted || admission
    val provider = execution.snapshot?.agent?.provider ?: execution.provider ?: "codex"
    val requiresFollowUp =
        provider == "antigravity" && execution.error?.endsWith(FRESH_INPUT) == true
    val expiredRefusal =
        execution.error ==
            "Automatic recovery reached its 10-minute limit. Your conversation and files are preserved." &&
            execution.retry?.nextAttemptAt == null &&
            antigravityRefusalTitle(execution.retry?.cause?.message) != null
    val refusalTitle =
        when {
            execution.status != "failed" || provider != "antigravity" -> null
            expiredRefusal -> "Reprise automatique Antigravity terminée"
            else -> antigravityRefusalTitle(execution.error?.removeSuffix(FRESH_INPUT))
        }
    val savedQuota =
        execution.status == "failed" &&
            (isQuotaMessage(execution.error) ||
                (failureMessage.isNotEmpty() && failureMessage == execution.error))
    if (!waiting && !savedQuota && refusalTitle == null) return null
    // Admission has no current agent failure; saved failures have an authoritative error.
    val message =
        if (savedQuota || refusalTitle != null) execution.error.orEmpty()
        else if (exhausted) failureMessage else ""
    return ChatQuota(
        providerLabel(provider),
        message,
        message.contains("spend limit", ignoreCase = true),
        Regex("\\bresets\\b(.*)$", RegexOption.IGNORE_CASE)
            .find(message)
            ?.groupValues
            ?.get(1)
            ?.trim()
            ?.removeSuffix(".")
            ?.ifEmpty { null }
            ?: limitReset(failureReset).takeIf { it.isNotEmpty() && message == failureMessage },
        // Pausing the follow-up queue does not pause an execution's capacity wait.
        waiting,
        refusalTitle,
        refusalTitle != null && execution.resumeAvailable,
        requiresFollowUp,
        if (waiting) fallbackUnavailable(execution.accountWaitReason) else null,
    )
}

@Composable
internal fun ChatQuotaCard(
    quota: ChatQuota,
    canManage: Boolean,
    busy: Boolean,
    openConnections: () -> Unit,
    resume: () -> Unit,
    choices: List<CodingAgentChoice> = emptyList(),
    switching: String? = null,
    // The turn moves to its agent's fallback, for a reason the quota may have nothing to do with.
    automaticSwitch: Boolean = false,
    switchError: String? = null,
    switch: (String) -> Unit = {},
    cancelSwitch: () -> Unit = {},
    loading: Boolean = false,
    // Someone who cannot use the conversation's agent sees why it stopped, without its actions.
    readOnly: Boolean = false,
) {
    var expanded by rememberSaveable(quota.message) { mutableStateOf(false) }
    Surface(
        Modifier.fillMaxWidth().testTag("chat-quota").semantics {
            liveRegion = LiveRegionMode.Polite
        },
        color = MaterialTheme.colorScheme.surface,
        contentColor = MaterialTheme.colorScheme.onSurface,
        shape = RoundedCornerShape(12.dp),
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    ) {
        Column(
            Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                if (switching != null)
                    CircularProgressIndicator(
                        Modifier.padding(top = 4.dp).size(14.dp),
                        strokeWidth = 2.dp,
                    )
                else
                    Box(
                        Modifier.padding(top = 7.dp)
                            .size(6.dp)
                            .background(signal.warning, CircleShape)
                    )
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(
                        when {
                            switching != null && automaticSwitch -> "Passage au modèle de secours…"
                            switching != null -> "Passage à $switching…"
                            quota.refusalTitle != null -> quota.refusalTitle
                            quota.spend -> "Limite de dépense ${quota.provider} atteinte"
                            else -> "Quota ${quota.provider} atteint"
                        },
                        style = MaterialTheme.typography.titleSmall,
                    )
                    val guidance =
                        when {
                            switching != null -> "La conversation et les fichiers sont conservés."
                            quota.requiresFollowUp -> "Envoyez un nouveau message pour continuer."
                            quota.canResumeRefusal && choices.isNotEmpty() ->
                                "Réessayez ou continuez avec un autre agent de code."
                            quota.canResumeRefusal -> "Réessayez de reprendre la conversation."
                            quota.refusalTitle != null && choices.isNotEmpty() ->
                                "Continuez avec un autre agent de code."
                            quota.refusalTitle != null -> null
                            quota.automatic ->
                                "Reprise automatique dès qu’un compte est disponible."
                            !readOnly && quota.provider == "Codex" ->
                                "Reprenez avec un autre compte Codex si disponible."
                            else -> "Reprenez la conversation quand un compte est disponible."
                        }
                    if (guidance != null)
                        Text(
                            guidance,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    if (switching == null)
                        quota.fallback?.let {
                            Text(
                                it,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    if (switching == null)
                        quota.reset?.let {
                            Text(
                                "Réinitialisation annoncée : $it",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                }
            }
            if (readOnly || quota.requiresFollowUp) {
                // No actions: switching or resuming directs the agent.
            } else if (switching != null) {
                TextButton(onClick = cancelSwitch, enabled = !busy) {
                    Text("Annuler le changement")
                }
            } else if (choices.isNotEmpty() || !quota.automatic || loading) {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    choices.forEach { choice ->
                        FilledTonalButton(onClick = { switch(choice.provider) }, enabled = !busy) {
                            Text("Continuer avec ${choice.label}")
                        }
                    }
                    if (loading && choices.isEmpty())
                        Row(
                            Modifier.padding(vertical = 8.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp)
                            Text(
                                "Vérification des alternatives…",
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                    if (!quota.automatic && (quota.refusalTitle == null || quota.canResumeRefusal))
                        TextButton(onClick = resume, enabled = !busy) {
                            Text("Reprendre la conversation")
                        }
                }
            }
            if (canManage || quota.message.isNotBlank())
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (canManage && quota.refusalTitle == null)
                        TextButton(onClick = openConnections, enabled = !busy) {
                            Text("Gérer les comptes")
                        }
                    if (quota.message.isNotBlank())
                        TextButton(onClick = { expanded = !expanded }) {
                            Icon(
                                if (expanded) CairnIcons.Down else CairnIcons.Right,
                                null,
                                Modifier.size(16.dp),
                            )
                            Spacer(Modifier.width(6.dp))
                            Text("Détails techniques")
                        }
                }
            if (expanded && quota.message.isNotBlank())
                Text(quota.message, style = MaterialTheme.typography.bodySmall)
            switchError?.let {
                Text(it, color = signal.warning, style = MaterialTheme.typography.bodySmall)
            }
            if (
                quota.refusalTitle == null &&
                    !readOnly &&
                    !canManage &&
                    choices.isEmpty() &&
                    switching == null &&
                    !loading &&
                    switchError == null
            )
                Text(
                    "Demandez au propriétaire de l’installation de vérifier les comptes.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
        }
    }
}

/** One explicit choice, with the manager retaining a switch across disconnects/restarts. */
@Composable
internal fun ChatQuotaRecovery(
    vm: CairnViewModel,
    chat: Chat,
    quota: ChatQuota?,
    canManage: Boolean,
    busy: Boolean,
    openConnections: () -> Unit,
    resume: () -> Unit,
    followConversation: () -> Unit,
    readOnly: Boolean = false,
) {
    var options by remember(chat.id) { mutableStateOf<CodingAgentOptions?>(null) }
    var pending by remember(chat.id) { mutableStateOf<String?>(null) }
    // Cairn, not a person, moves the turn: what the composer holds for the next message stays.
    var pendingAutomatic by remember(chat.id) { mutableStateOf(false) }
    var failure by remember(chat.id) { mutableStateOf<String?>(null) }
    var readFailure by remember(chat.id) { mutableStateOf<String?>(null) }
    var sending by remember(chat.id) { mutableStateOf(false) }
    var loading by remember(chat.id) { mutableStateOf(false) }
    var optionsRefresh by remember(chat.id) { mutableIntStateOf(0) }
    val scope = rememberCoroutineScope()
    val switching = pending ?: options?.switching?.provider ?: chat.codingAgentSwitch?.provider
    val automaticSwitch =
        if (pending != null) pendingAutomatic
        else (options?.switching ?: chat.codingAgentSwitch)?.automatic == true
    LaunchedEffect(
        chat.id,
        quota != null,
        chat.codingAgentSwitch,
        pending,
        sending,
        optionsRefresh,
    ) {
        if (sending || (quota == null && switching == null)) return@LaunchedEffect
        do {
            loading = options == null
            try {
                val result =
                    wireJson.decodeFromString<CodingAgentOptions>(
                        vm.api.request("GET", "/chats/${segment(chat.id)}/coding-agent")
                    )
                options = result
                if (result.switching != null && pending == null) {
                    pending = result.switching.provider
                    pendingAutomatic = result.switching.automatic == true
                    if (!pendingAutomatic) followConversation()
                }
                if (pending != null && result.switching == null && !sending) {
                    pending = null
                }
                readFailure = null
            } catch (cancel: kotlinx.coroutines.CancellationException) {
                throw cancel
            } catch (error: Exception) {
                readFailure = error.message
            } finally {
                loading = false
            }
            if (quota == null && pending == null && options?.switching == null) break
            delay(
                if (pending != null || options?.switching != null) 1000
                else if (readFailure != null) 2000 else 5000
            )
        } while (true)
    }
    val shown =
        quota
            ?: if (switching != null)
                ChatQuota(
                    codingAgent(options?.provider ?: "codex").label,
                    "",
                    false,
                    null,
                    true,
                )
            else null
    if (shown == null) return
    ChatQuotaCard(
        shown,
        canManage,
        busy || sending,
        openConnections,
        resume,
        choices = options?.choices.orEmpty(),
        loading = loading,
        readOnly = readOnly,
        switching = switching?.let { codingAgent(it).label },
        automaticSwitch = automaticSwitch,
        switchError = failure ?: readFailure ?: options?.switching?.error,
        switch = { provider ->
            val selected = options
            if (selected?.turnId != null && !sending) {
                sending = true
                pending = provider
                pendingAutomatic = false
                failure = null
                scope.launch {
                    try {
                        vm.api.request(
                            "POST",
                            "/chats/${segment(chat.id)}/coding-agent",
                            buildJsonObject {
                                put("requestId", UUID.randomUUID().toString())
                                put("turnId", selected.turnId)
                                put("provider", provider)
                            },
                        )
                        followConversation()
                    } catch (cancel: kotlinx.coroutines.CancellationException) {
                        throw cancel
                    } catch (error: Exception) {
                        pending = null
                        failure = error.message
                        optionsRefresh++
                    } finally {
                        sending = false
                    }
                }
            }
        },
        cancelSwitch = {
            sending = true
            failure = null
            scope.launch {
                try {
                    vm.api.request("POST", "/chats/${segment(chat.id)}/stop")
                    pending = null
                    options = null
                } catch (cancel: kotlinx.coroutines.CancellationException) {
                    throw cancel
                } catch (error: Exception) {
                    failure = error.message
                } finally {
                    sending = false
                }
            }
        },
    )
}
