@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.AccountCodeInput
import build.cairn.contracts.AccountInput
import build.cairn.contracts.AccountProviderInput
import build.cairn.contracts.AccountProvidersOutput
import build.cairn.contracts.AccountSettings
import build.cairn.contracts.ConnectAccountInput
import build.cairn.contracts.ListAccountsInput
import build.cairn.contracts.ReplaceAccountInput
import build.cairn.contracts.ReplaceAccountKeyInput
import build.cairn.contracts.cancelCodingAgentAccountSignIn
import build.cairn.contracts.connectCodingAgentAccount
import build.cairn.contracts.deleteCodingAgentAccount
import build.cairn.contracts.listCodingAgentAccountProviders
import build.cairn.contracts.reconnectCodingAgentAccount
import build.cairn.contracts.replaceCodingAgentAccount
import build.cairn.contracts.replaceCodingAgentAccountKey
import build.cairn.contracts.submitCodingAgentAccountCode
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.roundToInt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/*
 * Coding-agent accounts: their summary in Connexions, a page per account and one
 * sign-in sheet for every coding agent. Selection rules and statuses come from the server.
 */

/** Remaining percentage under which a window is running low. */
internal const val LowPercent = 10.0

/** A short status beside the account; a ready account needs none. */
internal fun accountStatusLabel(account: Account, now: Long = System.currentTimeMillis()): String? =
    when (account.status) {
        "signIn" -> "Connexion à terminer"
        "reconnect" -> "À reconnecter"
        "paused" -> "En pause"
        "unavailable" -> "Usage indisponible"
        "waiting" -> account.resetsAt?.let { "Reprise ${resetsIn(it, now)}" } ?: "En attente"
        "full" -> "Complet"
        "next" -> "Prochain"
        "low" -> "Faible"
        else -> null
    }

/** "dans 48 min", "dans 2 h 10", then the local weekday and time. */
internal fun resetsIn(
    seconds: Long,
    now: Long = System.currentTimeMillis(),
    zone: ZoneId = ZoneId.systemDefault(),
): String {
    val left = seconds * 1000 - now
    val minutes = if (left <= 0) 0 else (left + 59_999) / 60_000
    return when {
        minutes <= 0 -> "maintenant"
        minutes < 60 -> "dans $minutes min"
        minutes < 1440 -> "dans ${minutes / 60} h ${"%02d".format(minutes % 60)}"
        else ->
            DateTimeFormatter.ofPattern("EEE HH:mm", Locale.FRENCH)
                .format(Instant.ofEpochSecond(seconds).atZone(zone))
    }
}

/** "5 heures", "Semaine" or a model window such as "Semaine · Opus". */
internal fun windowLabel(window: AccountWindow): String {
    if (window.label == "Monthly") return "Mois"
    val minutes = window.durationMins
    if (window.models.isEmpty() && minutes != null)
        when {
            minutes == 10080L -> return "Semaine"
            minutes % 1440 == 0L -> return count((minutes / 1440).toInt(), "jour")
            minutes % 60 == 0L -> return count((minutes / 60).toInt(), "heure")
        }
    // Model windows keep the server's label, such as "Weekly · Opus".
    return window.label
        .replace("Weekly", "Semaine")
        .replace(Regex("(\\d+)-(hour|day|minute) window")) { match ->
            count(
                match.groupValues[1].toInt(),
                mapOf("hour" to "heure", "day" to "jour")
                    .getOrDefault(match.groupValues[2], "minute"),
            )
        }
        .replace("Usage window", "Fenêtre d’usage")
}

internal fun antigravityQuotaLabel(label: String): String =
    when {
        label.startsWith("Weekly · ") -> "Semaine · ${label.removePrefix("Weekly · ")}"
        label.startsWith("5-hour window · ") ->
            "5 heures · ${label.removePrefix("5-hour window · ")}"
        else -> label
    }

private fun count(n: Int, unit: String) = "$n $unit${if (n > 1) "s" else ""}"

@Composable
internal fun ProviderBrand(provider: String, size: Dp = 34.dp, engine: Engine? = null) {
    Box(
        Modifier.size(size)
            .clip(RoundedCornerShape(size * 0.3f))
            .background(if (provider == "claude") ClaudeTint else signal.ink),
        contentAlignment = Alignment.Center,
    ) {
        ProviderMark(
            provider,
            size * 0.5f,
            if (provider == "claude") Color.White else signal.onInk,
            engine,
        )
    }
}

@Composable
private fun UsageBar(remaining: Double, muted: Boolean, modifier: Modifier = Modifier) {
    val tint =
        when {
            muted -> MaterialTheme.colorScheme.outline.copy(alpha = 0.6f)
            remaining <= 0 -> signal.attention
            remaining < LowPercent -> signal.warning
            else -> MaterialTheme.colorScheme.primary
        }
    Box(
        modifier.height(4.dp).clip(CircleShape).background(MaterialTheme.colorScheme.surfaceVariant)
    ) {
        Box(
            Modifier.fillMaxWidth(
                    (remaining / 100).toFloat().coerceIn(if (remaining > 0) 0.02f else 0f, 1f)
                )
                .fillMaxHeight()
                .clip(CircleShape)
                .background(tint)
        )
    }
}

/** The Gemini quota of a Google account, by period: the one its runs count on. */
internal fun Account.geminiWindows() =
    listOf("5-hour window · Gemini Models" to "5 h", "Weekly · Gemini Models" to "7 j")
        .mapNotNull { (label, period) ->
            antigravityQuota?.windows?.firstOrNull { it.label == label }?.let { period to it }
        }

/** What is left on an account, and whether that figure is out of date; null when unknown. */
internal data class QuotaLeft(val percent: Double, val stale: Boolean)

internal fun Account.quotaLeft(): QuotaLeft? {
    val gemini = geminiWindows().minOfOrNull { (_, window) -> window.remainingPercent }
    if (gemini != null)
        return QuotaLeft(
            gemini,
            antigravityQuota?.stale == true || antigravityQuota?.error != null,
        )
    return remainingPercent?.let { QuotaLeft(it, stale) }
}

/** What is left on an account and what runs there, in one line. */
internal fun accountSummary(account: Account): String {
    val quota = account.antigravityQuota
    val gemini =
        account.geminiWindows().map { (period, window) ->
            "$period ${window.remainingPercent.roundToInt()} %"
        }
    val stale = account.quotaLeft()?.stale == true
    val left =
        when {
            account.state != "ready" -> null
            gemini.isNotEmpty() ->
                "Gemini ${gemini.joinToString(", ")}" +
                    if (quota?.error != null) " (échec du relevé)"
                    else if (stale) " (relevé périmé)" else ""
            account.remainingPercent != null ->
                "${account.remainingPercent.roundToInt()} % restants" +
                    if (stale) " (périmé)" else ""
            account.usage?.error != null || quota?.error != null -> "Usage indisponible"
            quota?.windows?.isNotEmpty() == true -> "Quotas dans le détail"
            account.modelProvider != null && account.modelProvider != "opencode-go" ->
                "Usage non consulté"
            account.usage == null -> "Usage pas encore connu"
            else -> null
        }
    val running = account.activeChatIds.size
    val status = accountStatusLabel(account)?.takeIf { it != left }
    return listOfNotNull(
            status,
            left,
            "$running en cours".takeIf { running > 0 },
            account.engine?.label
                ?: account.email
                ?: account.modelProviderName?.substringBefore(" · manifest "),
        )
        .joinToString(" · ")
}

/** How to make an account usable again, or change what it signs in with. */
internal fun reconnectLabel(account: Account, short: Boolean = false): String =
    when {
        codingAgent(account.provider).accountSignIn && account.modelProvider == GOOGLE_CLOUD ->
            if (short) "Remplacer" else "Remplacer les identifiants"
        replacesKey(account) -> if (short) "Remplacer" else "Remplacer la clé API"
        account.state == "pending" -> "Se connecter"
        else -> "Reconnecter"
    }

internal fun accountRemovalMessage(account: Account): String =
    if (account.provider == ACP)
        "Les identifiants enregistrés seront supprimés. Les conversations liées à cette instance ne pourront plus reprendre. Pour suspendre temporairement les nouvelles exécutions, désactivez « Utiliser pour les nouvelles exécutions »."
    else
        "Ses identifiants sont supprimés du serveur. Les exécutions ${providerLabel(account.provider)} utiliseront vos autres comptes."

/** One usage window as the page shows it. */
internal class UsageWindow(val label: String, val remaining: Double, val resetsAt: Long?)

/** The windows of [account], the one that runs out first ahead. */
internal fun usageWindows(account: Account): List<UsageWindow> {
    val quota = account.antigravityQuota?.windows.orEmpty()
    if (quota.isNotEmpty())
        return quota.map {
            UsageWindow(antigravityQuotaLabel(it.label), it.remainingPercent, it.resetsAt)
        }
    val (general, models) = account.usage?.windows.orEmpty().partition { it.models.isEmpty() }
    return general
        .sortedBy { it.remaining }
        .plus(models)
        .map {
            UsageWindow(windowLabel(it), it.remaining, it.resetsAt)
        }
}

/** Everything about one account: its usage windows, what runs on it and its settings. */
@Composable
internal fun AccountPage(
    vm: CairnViewModel,
    state: Workspace,
    account: Account,
    /** The other accounts of the same coding agent. */
    others: List<Account>,
    openChat: (String) -> Unit,
    openAccount: (String) -> Unit,
    reconnect: () -> Unit,
    checkUsage: () -> Unit,
    changed: suspend () -> Unit,
    back: () -> Unit,
) {
    var renaming by rememberSaveable(account.id) { mutableStateOf(false) }
    var removing by rememberSaveable(account.id) { mutableStateOf(false) }
    var activeChats by remember { mutableStateOf<List<Chat>>(emptyList()) }
    LaunchedEffect(account.activeChatIds) {
        val active =
            if (account.activeChatIds.isEmpty()) emptyList()
            else
                runCatching { vm.api.get<List<Chat>>("/chats") }
                    .getOrDefault(emptyList())
                    .filter { it.id in account.activeChatIds }
        withContext(Dispatchers.Main) { activeChats = active }
    }
    suspend fun CairnViewModel.saveSettings(
        name: String = account.name,
        enabled: Boolean? = null,
        maxConcurrentRuns: Long = account.maxConcurrentRuns,
    ) {
        api.replaceCodingAgentAccount(
            ReplaceAccountInput(
                accountId = account.id,
                revision = account.revision,
                settings =
                    AccountSettings(
                        name = name,
                        enabled = enabled ?: account.enabled,
                        maxConcurrentRuns = maxConcurrentRuns,
                    ),
            )
        )
        if (enabled != null) {
            Analytics.track(
                "coding_agent_account_toggled",
                mapOf("provider" to account.provider, "paused" to !enabled),
            )
        }
        changed()
    }

    val free = !state.busy && account.activeChatIds.isEmpty()
    SignalPage(
        account.name,
        back,
        Modifier.testTag("account-page"),
        subtitle =
            listOfNotNull(
                    account.engine?.label ?: providerLabel(account.provider),
                    accountStatusLabel(account),
                    account.plan,
                    account.email ?: account.modelProviderName.takeIf { account.provider != ACP },
                )
                .joinToString(" · "),
        leading = { ProviderBrand(account.provider, 32.dp, account.engine) },
        action = {
            AccountMenu(
                reconnectLabel(account),
                free,
                rename = {
                    vm.clearMessage()
                    renaming = true
                },
                checkUsage = checkUsage,
                reconnect = reconnect,
                remove = {
                    vm.clearMessage()
                    removing = true
                },
            )
        },
    ) {
        if (account.provider == ACP) account.modelProviderName?.let { EngineDetails(it) }
        if (account.needsOwner()) {
            Text(
                account.error.ifBlank {
                    if (account.state == "pending") "La connexion de ce compte n’est pas terminée."
                    else "Reconnectez ce compte pour continuer à l’utiliser."
                },
                Modifier.padding(vertical = 8.dp),
                color = signal.warning,
                style = MaterialTheme.typography.bodyMedium,
            )
            SignalButton(
                reconnectLabel(account),
                Modifier.fillMaxWidth().padding(bottom = 12.dp),
                icon = CairnIcons.Key,
                expand = true,
                enabled = free,
                onClick = reconnect,
            )
        }
        UsageCard(account)
        Column(Modifier.padding(top = 12.dp)) {
            Toggle("Utiliser pour les nouvelles exécutions", account.enabled) { enabled ->
                if (!state.busy && account.state != "pending")
                    vm.perform { saveSettings(enabled = enabled) }
            }
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            Row(
                Modifier.padding(vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Column(Modifier.weight(1f)) {
                    Explained(
                        "Conversations simultanées",
                        "Réduire ce nombre laisse finir les conversations en cours.",
                    ) {
                        Text(
                            "Conversations simultanées",
                            Modifier.weight(1f, fill = false),
                            style = MaterialTheme.typography.bodyLarge,
                        )
                    }
                    Text(
                        "${account.activeChatIds.size} en cours sur ${account.maxConcurrentRuns}",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Stepper(account.maxConcurrentRuns, !state.busy) {
                    vm.perform { saveSettings(maxConcurrentRuns = it) }
                }
            }
        }
        SignalSection(
            "En cours sur ce compte",
            account.activeChatIds.size.takeIf { it > 0 },
        )
        if (account.activeChatIds.isEmpty()) Note("Rien ne tourne sur ce compte.")
        account.activeChatIds.forEachIndexed { index, chatId ->
            val chat = activeChats.find { it.id == chatId }
            if (index > 0) RowDivider()
            SignalRow(
                chat?.title?.ifBlank { null } ?: "Conversation",
                chat?.agentName?.ifBlank { null } ?: "Agent",
                leading = {
                    WorkingAvatar(
                        chat?.agentName?.ifBlank { null } ?: "Agent",
                        chat?.agentId ?: chatId,
                        40.dp,
                    )
                },
            ) {
                openChat(chatId)
            }
        }
        if (others.isNotEmpty()) {
            SignalSection("Autres comptes ${providerLabel(account.provider)}", others.size)
            others.forEachIndexed { index, other ->
                if (index > 0) RowDivider()
                AccountRow(other, open = { openAccount(other.id) })
            }
        }
    }
    if (renaming)
        RenameAccount(account.name, state, close = { renaming = false }) { name ->
            vm.perform {
                saveSettings(name = name)
                renaming = false
            }
        }
    if (removing)
        Confirm(
            "Retirer ${account.name} ?",
            accountRemovalMessage(account),
            state.busy,
            state.error,
            { removing = false },
        ) {
            vm.perform {
                api.deleteCodingAgentAccount(AccountInput(account.id)).requireCompleted()
                Analytics.track(
                    "coding_agent_account_deleted",
                    mapOf("provider" to account.provider),
                )
                removing = false
                changed()
                back()
            }
        }
}

@Composable
private fun AccountMenu(
    reconnectLabel: String,
    /** Neither busy nor running anything: its sign-in may change. */
    free: Boolean,
    rename: () -> Unit,
    checkUsage: () -> Unit,
    reconnect: () -> Unit,
    remove: () -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    @Composable
    fun Item(
        text: String,
        icon: androidx.compose.ui.graphics.vector.ImageVector,
        enabled: Boolean = true,
        danger: Boolean = false,
        act: () -> Unit,
    ) {
        val tint = if (danger) MaterialTheme.colorScheme.error else LocalContentColor.current
        DropdownMenuItem(
            text = { Text(text, color = if (enabled) tint else Color.Unspecified) },
            leadingIcon = { Icon(icon, null, Modifier.size(20.dp)) },
            enabled = enabled,
            onClick = {
                open = false
                act()
            },
        )
    }
    Box {
        RoundAction("Plus d’actions", CairnIcons.More) { open = true }
        DropdownMenu(open, { open = false }) {
            Item("Renommer", CairnIcons.Pencil, act = rename)
            Item("Vérifier l’usage", CairnIcons.Retry, act = checkUsage)
            Item(reconnectLabel, CairnIcons.Key, enabled = free, act = reconnect)
            Item("Retirer le compte", CairnIcons.Trash, enabled = free, danger = true, act = remove)
        }
    }
}

@Composable
private fun RenameAccount(
    current: String,
    state: Workspace,
    close: () -> Unit,
    save: (String) -> Unit,
) {
    var name by rememberSaveable { mutableStateOf(current) }
    val ready = !state.busy && name.isNotBlank() && name.trim() != current
    AlertDialog(
        onDismissRequest = close,
        title = { Text("Renommer le compte") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it.take(100) },
                    label = { Text("Nom") },
                    singleLine = true,
                    enabled = !state.busy,
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                    keyboardActions = KeyboardActions(onDone = { if (ready) save(name.trim()) }),
                    modifier = Modifier.fillMaxWidth(),
                )
                state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            }
        },
        confirmButton = {
            TextButton(onClick = { save(name.trim()) }, enabled = ready) { Text("Enregistrer") }
        },
        dismissButton = { TextButton(onClick = close) { Text("Annuler") } },
    )
}

/** What is left on the account: the window that runs out first in large, then the others. */
@Composable
private fun UsageCard(account: Account) {
    val windows = usageWindows(account)
    val quota = account.antigravityQuota
    val muted =
        account.status == "paused" ||
            if (quota?.windows?.isNotEmpty() == true) quota.stale else account.stale
    val google = quota?.windows?.isNotEmpty() == true
    SignalCard(Modifier.fillMaxWidth().testTag("account-usage")) {
        Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
            windows.forEachIndexed { index, window ->
                if (index > 0) HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                // Google counts each model family on its own: none stands for the account.
                UsageLine(window, muted, large = index == 0 && !google)
            }
            usageNotes(account, windows.isEmpty()).forEach { Note(it) }
        }
    }
}

@Composable
private fun UsageLine(window: UsageWindow, muted: Boolean, large: Boolean) {
    val percent = "${window.remaining.roundToInt()} %"
    Column(
        Modifier.clearAndSetSemantics {
            contentDescription =
                listOfNotNull(
                        "${window.label} : $percent restants",
                        window.resetsAt?.let(::resetLabel),
                    )
                    .joinToString(", ")
        },
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (large)
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                itemVerticalAlignment = Alignment.Bottom,
            ) {
                Text(percent, style = MaterialTheme.typography.displaySmall)
                Text(
                    "restants · ${window.label}",
                    Modifier.padding(bottom = 5.dp),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        else
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    window.label,
                    Modifier.weight(1f),
                    style = MaterialTheme.typography.titleSmall,
                )
                Text(percent, style = MaterialTheme.typography.titleSmall)
            }
        UsageBar(window.remaining, muted, Modifier.fillMaxWidth())
        window.resetsAt?.let {
            Text(
                resetLabel(it),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

private fun resetLabel(seconds: Long) =
    if (seconds * 1000 <= System.currentTimeMillis()) "Échéance passée"
    else "Reprise ${resetsIn(seconds)}"

/** What the figures leave out: why there are none, how old they are, what comes next. */
internal fun usageNotes(account: Account, none: Boolean): List<String> = buildList {
    val quota = account.antigravityQuota
    val prerequisite =
        when {
            account.state == "error" -> "Reconnectez ce compte Google pour vérifier son quota."
            !account.enabled ->
                "Activez « Utiliser pour les nouvelles exécutions » pour vérifier le quota."
            else -> null
        }
    val quotaNotice = buildList {
        if (quota?.error != null) add("Impossible de lire le quota Antigravity.")
        if (quota?.stale == true && quota.windows.isNotEmpty()) add("Ces valeurs datent.")
        if (isNotEmpty())
            add(
                prerequisite ?: "Utilisez « Vérifier l’usage » dans le menu pour les mettre à jour."
            )
    }
        .joinToString(" ")
    if (none)
        add(
            when {
                account.state == "pending" ->
                    "Terminez la connexion pour voir l’usage de ce compte."
                account.usage?.error != null -> account.usage.error
                account.provider == ACP ->
                    "Consultez votre consommation auprès du fournisseur du modèle."
                account.provider == "antigravity" ->
                    if (account.modelProvider == "google")
                        quotaNotice.ifEmpty { prerequisite }
                            ?: "Utilisez « Vérifier l’usage » dans le menu."
                    else "Consultez l’usage de votre projet dans le tableau de bord Google."
                account.status == "unavailable" -> "Première vérification sous une minute."
                else ->
                    "${providerLabel(account.provider)} n’a pas encore indiqué son usage. Compte utilisable."
            }
        )
    else if (quotaNotice.isNotEmpty()) add(quotaNotice)
    account.usage
        ?.resets
        ?.available
        ?.takeIf { it > 0 }
        ?.let {
            add(
                "${it} réinitialisation${if (it > 1) "s" else ""} en réserve, utilisée${if (it > 1) "s" else ""} à 2 % restant."
            )
        }
    if (account.resetError.isNotBlank()) add(account.resetError)
    // Google figures have their own age, told above: the account itself always reads stale there.
    else if (!none && account.antigravityQuota?.windows.isNullOrEmpty() && account.stale)
        add(account.usage?.error ?: "Valeurs anciennes · nouvelle vérification automatique.")
    if (account.usage?.useBalance == true)
        add(
            "L’option Use balance est activée dans OpenCode. Les requêtes peuvent utiliser des crédits Zen payants une fois les limites Go atteintes."
        )
}

@Composable
private fun Stepper(value: Long, enabled: Boolean, change: (Long) -> Unit) {
    Row(
        Modifier.clip(CircleShape).background(MaterialTheme.colorScheme.surfaceContainer),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        TextButton(
            onClick = { change(value - 1) },
            enabled = enabled && value > 1,
            modifier = Modifier.semantics { contentDescription = "Moins d’exécutions parallèles" },
        ) {
            Text("−", style = MaterialTheme.typography.titleMedium)
        }
        Text(
            value.toString(),
            Modifier.widthIn(min = 24.dp),
            style = MaterialTheme.typography.titleMedium,
            textAlign = TextAlign.Center,
        )
        TextButton(
            onClick = { change(value + 1) },
            enabled = enabled,
            modifier = Modifier.semantics { contentDescription = "Plus d’exécutions parallèles" },
        ) {
            Text("+", style = MaterialTheme.typography.titleMedium)
        }
    }
}

@Composable
private fun AccountKeyField(
    value: String,
    label: String,
    enabled: Boolean,
    help: String,
    change: (String) -> Unit,
) {
    OutlinedTextField(
        value = value,
        onValueChange = { change(it.take(8192)) },
        label = { Text(label) },
        trailingIcon = { HelpTip(label, help) },
        singleLine = true,
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
        enabled = enabled,
        modifier = Modifier.fillMaxWidth(),
    )
}

private val ApiKeyProvider.qualificationOnly: Boolean
    get() = id.startsWith("qualification-only-")

private val ApiKeyProvider.acpLabel: String
    get() =
        when {
            qualificationOnly -> "$name · En qualification, connexion indisponible"
            name.contains(" · manifest ") ->
                name.substringBefore(" · manifest ") + " · " + id.removePrefix("local-").take(12)
            else -> name
        }

/** Only offers profiles from the installation. Changing a key keeps the exact profile. */
@Composable
private fun AcpProfilePicker(
    profiles: List<ApiKeyProvider>,
    selected: String,
    busy: Boolean,
    choose: (String) -> Unit,
) {
    val current = profiles.find { it.id == selected }
    if (profiles.isEmpty()) {
        Note("Aucun autre moteur ACP autorisé sur cette installation.")
        return
    }
    var query by remember { mutableStateOf("") }
    Note("Choisissez un moteur autorisé par le propriétaire. La recherche ne télécharge rien.")
    fun matches(profile: ApiKeyProvider, query: String) =
        query.trim().split(Regex("\\s+")).all { word ->
            profile.name.contains(word, ignoreCase = true) ||
                profile.id.contains(word, ignoreCase = true)
        }
    SearchField("Rechercher un moteur ACP", query, Modifier.testTag("acp-search")) {
        if (!busy) {
            query = it
            if (current != null && !matches(current, it)) choose("")
        }
    }
    val shown = profiles.filter { matches(it, query) }
    if (shown.isEmpty()) Note("Aucun moteur trouvé.")
    shown.forEach { profile ->
        val selectable = !busy && !profile.qualificationOnly
        Surface(
            selected = profile.id == selected,
            enabled = selectable,
            onClick = {
                if (selectable && profile.id != selected) choose(profile.id)
            },
            modifier = Modifier.fillMaxWidth(),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                RadioButton(selected = profile.id == selected, onClick = null, enabled = selectable)
                Text(
                    profile.acpLabel,
                    Modifier.weight(1f).padding(8.dp),
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
        }
    }
}

/**
 * Adds an account or signs one in again, with the same steps for every coding agent: the beacon
 * page opens in the browser and this sheet follows until the account is verified.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AccountSignInSheet(
    vm: CairnViewModel,
    state: Workspace,
    signIn: AccountSignIn?,
    initialProvider: String?,
    account: Account? = null,
    changed: suspend () -> Unit,
    close: () -> Unit,
) {
    val catalog =
        if (
            signIn?.state != "pending" &&
                signIn?.state != "failed" &&
                (account == null || account.provider == ACP)
        )
            rememberAcpCatalog(vm)
        else AcpCatalog()
    var card by remember { mutableStateOf(account?.engine?.id ?: initialProvider ?: "codex") }
    val direct = profileEngine(card)
    val provider = if (direct != null) ACP else card
    var name by remember { mutableStateOf(account?.name ?: direct?.label.orEmpty()) }
    var editedName by remember { mutableStateOf(false) }
    var apiKey by remember(card) { mutableStateOf("") }
    var modelProvider by
        remember(card) {
            mutableStateOf(
                account?.modelProvider ?: direct?.id ?: if (provider == ACP) "" else "opencode"
            )
        }
    var keyProviders by remember(provider) { mutableStateOf<List<ApiKeyProvider>>(emptyList()) }
    var providerError by remember(provider) { mutableStateOf("") }
    var loadingProviders by remember(provider) { mutableStateOf(false) }
    var providerMenu by remember(provider) { mutableStateOf(false) }
    // Google Cloud credentials never enter saved instance state either.
    var credentials by remember(provider) { mutableStateOf("") }
    var project by remember(provider) { mutableStateOf("") }
    var location by remember(provider) { mutableStateOf("") }
    val agent = codingAgent(provider)
    val acp = provider == ACP
    // Antigravity offers its connection kinds natively: a key, Google Cloud or a Google account.
    val antigravity = agent.accountSignIn
    val googleCloud = antigravity && modelProvider == GOOGLE_CLOUD
    val grok = acp && modelProvider == GROK_BUILD
    val usesKey = agent.apiKeys && !grok && !(antigravity && modelProvider == GOOGLE_ACCOUNT)
    val profile =
        if (acp) catalog.profiles.find { it.id == modelProvider && !it.qualificationOnly } else null
    val acpApproved = profile != null
    val keyReady =
        when {
            googleCloud ->
                credentials.isNotBlank() && googleCloudCredentialsError(credentials) == null
            acp ->
                name.isNotBlank() &&
                    !loadingProviders &&
                    acpApproved &&
                    (grok || apiKey.isNotBlank())
            antigravity -> apiKey.isNotBlank()
            else -> !loadingProviders && keyProviders.isNotEmpty() && apiKey.isNotBlank()
        }
    LaunchedEffect(provider) {
        if (antigravity && antigravityConnections.none { it.first == modelProvider })
            modelProvider = GEMINI_KEY
        loadingProviders = agent.apiKeys && !antigravity && !acp
        if (loadingProviders) {
            try {
                keyProviders =
                    withContext(Dispatchers.IO) {
                        when (
                            val result =
                                vm.api.listCodingAgentAccountProviders(
                                    AccountProviderInput(provider)
                                )
                        ) {
                            is AccountProvidersOutput.A -> result.providers
                            is AccountProvidersOutput.B -> error(result.message)
                        }
                    }
                if (keyProviders.none { it.id == modelProvider })
                    modelProvider = keyProviders.firstOrNull()?.id.orEmpty()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                providerError = e.message ?: "Impossible de charger les fournisseurs."
            } finally {
                loadingProviders = false
            }
        }
    }
    // Authorization codes never enter saved instance state or preferences.
    var code by remember { mutableStateOf("") }
    var submitted by remember(signIn?.accountId, signIn?.state) { mutableStateOf(false) }
    val flow = signIn?.takeIf { it.state == "pending" || it.state == "failed" }
    fun dismiss() {
        if (flow != null)
            vm.perform {
                api.cancelCodingAgentAccountSignIn(ListAccountsInput()).requireCompleted()
                changed()
            }
        close()
    }
    ModalBottomSheet(
        onDismissRequest = ::dismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surface,
    ) {
        Column(Modifier.padding(horizontal = 20.dp)) { ConnectionFeedbackNotice() }
        Column(
            Modifier.fillMaxWidth()
                .weight(1f, fill = false)
                .testTag("account-sign-in")
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Column {
                Text(
                    when {
                        flow == null ->
                            if (account == null) "Ajouter un compte"
                            else if (googleCloud) "Remplacer les identifiants"
                            else "Remplacer la clé API"
                        flow.state == "failed" -> "Nouvel essai nécessaire"
                        flow.provider == ACP -> "Connecter votre compte Grok"
                        codingAgent(flow.provider).accountSignIn -> "Connecter votre compte Google"
                        else ->
                            "Connecter votre ${codingAgent(flow.provider).subscription.replaceFirstChar { it.lowercase() }}"
                    },
                    style = MaterialTheme.typography.headlineSmall,
                )
                // The choices below already name what Antigravity accepts.
                if (flow == null && !antigravity && direct == null)
                    Text(
                        if (acp)
                            "Chaque instance ACP associe un moteur à un compte ou à une clé API."
                        else if (usesKey) "Une clé API par fournisseur de modèles."
                        else "Votre mot de passe reste chez ${agent.vendor}.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            }
            when {
                flow == null -> {
                    if (account == null)
                        ConnectionCards(catalog, card, state.busy) { next ->
                            card = next
                            if (!editedName) name = profileEngine(next)?.label.orEmpty()
                        }
                    OutlinedTextField(
                        value = name,
                        onValueChange = {
                            name = it.take(100)
                            editedName = true
                        },
                        label = { Text(if (acp && direct == null) "Nom de l’instance" else "Nom") },
                        placeholder = { Text("ex. Travail") },
                        singleLine = true,
                        enabled = !state.busy && account == null,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (antigravity) {
                        AntigravityConnectionChoice(
                            modelProvider,
                            enabled = !state.busy && account == null,
                        ) {
                            modelProvider = it
                            apiKey = ""
                            credentials = ""
                        }
                        when (modelProvider) {
                            GOOGLE_ACCOUNT -> Note(GOOGLE_SIGN_IN_NOTICE)
                            GOOGLE_CLOUD ->
                                GoogleCloudFields(
                                    credentials,
                                    project,
                                    location,
                                    enabled = !state.busy,
                                    changeCredentials = { credentials = it },
                                    changeProject = { project = it },
                                    changeLocation = { location = it },
                                )
                            else ->
                                AccountKeyField(
                                    apiKey,
                                    "Clé API Gemini",
                                    enabled = !state.busy,
                                    help =
                                        "Une clé créée dans Google AI Studio. Elle est chiffrée sur votre installation. Antigravity n’indique pas l’usage restant.",
                                ) {
                                    apiKey = it
                                }
                        }
                        if (usesKey)
                            Note(
                                "${if (googleCloud) "Chiffrés" else "Chiffrée"} sur votre installation."
                            )
                    } else if (usesKey || acp) {
                        if (providerError.isNotBlank())
                            Text(providerError, color = MaterialTheme.colorScheme.error)
                        if (acp) {
                            when {
                                catalog.error.isNotBlank() ->
                                    Text(catalog.error, color = MaterialTheme.colorScheme.error)
                                catalog.loading -> LinearProgressIndicator(Modifier.fillMaxWidth())
                                account != null || direct != null ->
                                    if (profile == null)
                                        Note(
                                            "Ce profil n’est plus autorisé. La connexion reste inchangée."
                                        )
                                else ->
                                    AcpProfilePicker(
                                        catalog.profiles.filter { profileEngine(it.id) == null },
                                        modelProvider,
                                        state.busy,
                                    ) {
                                        modelProvider = it
                                        apiKey = ""
                                    }
                            }
                            if (profile != null) {
                                Note(
                                    if (grok)
                                        "Linux x86-64 en mode YOLO sur machine native ou VM Firecracker."
                                    else "VM Firecracker Linux x86-64 en mode YOLO uniquement."
                                )
                                EngineDetails(profile.name)
                            }
                        } else
                            ExposedDropdownMenuBox(
                                expanded = providerMenu,
                                onExpandedChange = {
                                    if (!state.busy && !loadingProviders && account == null)
                                        providerMenu = it
                                },
                            ) {
                                OutlinedTextField(
                                    value =
                                        keyProviders.find { it.id == modelProvider }?.name
                                            ?: modelProvider,
                                    onValueChange = {},
                                    readOnly = true,
                                    label = { Text("Fournisseur du modèle") },
                                    trailingIcon = {
                                        ExposedDropdownMenuDefaults.TrailingIcon(providerMenu)
                                    },
                                    enabled = !state.busy && !loadingProviders && account == null,
                                    modifier =
                                        Modifier.fillMaxWidth()
                                            .menuAnchor(
                                                ExposedDropdownMenuAnchorType.PrimaryNotEditable
                                            ),
                                )
                                ExposedDropdownMenu(
                                    expanded = providerMenu,
                                    onDismissRequest = { providerMenu = false },
                                ) {
                                    keyProviders.forEach { item ->
                                        DropdownMenuItem(
                                            text = { Text(item.name) },
                                            onClick = {
                                                modelProvider = item.id
                                                apiKey = ""
                                                providerMenu = false
                                            },
                                        )
                                    }
                                }
                            }
                        if (grok) {
                            Note(
                                "Connectez votre compte Grok par code pour utiliser votre abonnement avec Grok Build. Les limites de votre offre s’appliquent."
                            )
                        } else {
                            AccountKeyField(
                                apiKey,
                                "Clé API",
                                enabled = !state.busy && !loadingProviders && (!acp || acpApproved),
                                help =
                                    (if (modelProvider == "opencode-go")
                                        "La clé est chiffrée sur votre installation. L’usage OpenCode Go est vérifié automatiquement."
                                    else
                                        "La clé est chiffrée sur votre installation. L’usage de ces clés n’est pas consulté ici.") +
                                        "\n\nL’accès aux modèles est vérifié à l’envoi. L’offre, le solde et les réglages Privacy du fournisseur s’appliquent.",
                            ) {
                                apiKey = it
                            }
                            Note(
                                if (acp)
                                    "La clé est chiffrée sur votre installation. Le moteur la reçoit lors de l’exécution. Choisissez un moteur de confiance. Les identifiants d’Antigravity ne sont pas réutilisés."
                                else
                                    "Chiffrée sur votre installation. L’offre et le solde du fournisseur s’appliquent."
                            )
                        }
                    }
                    fun submit() = vm.perform {
                        val accountName =
                            name.trim().ifBlank { "Compte ${providerLabel(provider)}" }
                        val key =
                            if (googleCloud) googleCloudKey(credentials, project, location)
                            else apiKey
                        if (usesKey && account != null) {
                            api.replaceCodingAgentAccountKey(
                                    ReplaceAccountKeyInput(
                                        accountId = account.id,
                                        modelProvider = modelProvider,
                                        apiKey = key,
                                    )
                                )
                                .requireConnection()
                        } else {
                            api.connectCodingAgentAccount(
                                    ConnectAccountInput(
                                        provider = provider,
                                        name = accountName,
                                        modelProvider =
                                            if (usesKey || grok) modelProvider else null,
                                        apiKey = if (usesKey) key else null,
                                    )
                                )
                                .requireConnection()
                            Analytics.track(
                                "coding_agent_account_added",
                                mapOf(
                                    "provider" to provider,
                                    "auth_kind" to if (usesKey) "api_key" else "oauth",
                                ),
                            )
                        }
                        changed()
                        if (usesKey)
                            withContext(Dispatchers.Main) {
                                apiKey = ""
                                credentials = ""
                                close()
                            }
                    }
                    SignalButton(
                        if (googleCloud)
                            if (account == null) "Enregistrer les identifiants"
                            else "Remplacer les identifiants"
                        else if (grok) "Se connecter à Grok"
                        else if (acp && account == null) "Préparer et connecter"
                        else if (usesKey)
                            if (account == null) "Enregistrer la clé API"
                            else "Remplacer la clé API"
                        else "Continuer vers la connexion",
                        icon = if (usesKey) null else CairnIcons.External,
                        container = MaterialTheme.colorScheme.primary,
                        content = MaterialTheme.colorScheme.onPrimary,
                        expand = true,
                        enabled = !state.busy && ((!usesKey && !acp) || keyReady),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        if (!acp || keyReady) submit()
                    }
                }
                flow.state == "failed" -> {
                    Text(
                        flow.error ?: "La connexion n’a pas abouti.",
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    )
                    fun retry() = vm.perform {
                        api.reconnectCodingAgentAccount(AccountInput(flow.accountId))
                            .requireConnection()
                        changed()
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        SignalButton(
                            "Réessayer",
                            container = MaterialTheme.colorScheme.primary,
                            content = MaterialTheme.colorScheme.onPrimary,
                            enabled = !state.busy,
                        ) {
                            retry()
                        }
                        TextButton(onClick = ::dismiss, enabled = !state.busy) { Text("Fermer") }
                    }
                }
                else -> {
                    val verifying = flow.phase == "verifying" || submitted
                    if (flow.provider == "codex" || flow.provider == ACP) {
                        Step(
                            if (flow.code != null) StepState.DONE else StepState.CURRENT,
                            "1",
                            if (flow.code != null) "Code prêt" else "Obtention d’un code sécurisé…",
                        )
                        Step(
                            if (verifying) StepState.DONE
                            else if (flow.code != null) StepState.CURRENT else StepState.LATER,
                            "2",
                            if (flow.provider == ACP) "Confirmez ce code sur le site de xAI"
                            else "Saisissez ce code sur OpenAI",
                        ) {
                            if (flow.code != null && !verifying) {
                                Surface(
                                    shape = RoundedCornerShape(16.dp),
                                    color = MaterialTheme.colorScheme.surfaceContainer,
                                ) {
                                    Row(
                                        Modifier.fillMaxWidth()
                                            .padding(
                                                start = 16.dp,
                                                end = 4.dp,
                                                top = 6.dp,
                                                bottom = 6.dp,
                                            ),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Text(
                                            flow.code,
                                            Modifier.weight(1f).semantics {
                                                contentDescription =
                                                    "Code de vérification ${flow.code}"
                                            },
                                            style = MaterialTheme.typography.headlineSmall,
                                            fontFamily =
                                                androidx.compose.ui.text.font.FontFamily.Monospace,
                                            letterSpacing = 2.sp,
                                        )
                                        CopyButton("Copier", flow.code)
                                    }
                                }
                                flow.url?.let {
                                    ExternalButton("Ouvrir la page de vérification", it)
                                }
                            }
                        }
                    } else {
                        // Claude Code and Antigravity's Google account share the pasted-code steps.
                        val google = codingAgent(flow.provider).accountSignIn
                        val vendor = if (google) "Google" else "Anthropic"
                        val brand = if (google) "Google" else "Claude"
                        Step(
                            if (flow.url != null) StepState.DONE else StepState.CURRENT,
                            "1",
                            if (flow.url != null)
                                "Connectez-vous sur la page ${if (google) "de " else "d’"}$vendor"
                            else "Préparation du lien de connexion…",
                        ) {
                            if (flow.url != null && !verifying)
                                ExternalButton("Ouvrir la connexion $brand", flow.url)
                        }
                        Step(
                            if (verifying) StepState.DONE
                            else if (flow.acceptsCode) StepState.CURRENT else StepState.LATER,
                            "2",
                            "Collez le code affiché par $vendor",
                        ) {
                            if (flow.acceptsCode && !verifying) {
                                OutlinedTextField(
                                    value = code,
                                    onValueChange = { code = it },
                                    label = { Text("Code d’autorisation $brand") },
                                    singleLine = true,
                                    keyboardOptions = InputKeyboards.Password,
                                    visualTransformation = PasswordVisualTransformation(),
                                    enabled = !state.busy,
                                    modifier = Modifier.fillMaxWidth(),
                                )
                                SignalButton(
                                    "Terminer la connexion",
                                    container = MaterialTheme.colorScheme.primary,
                                    content = MaterialTheme.colorScheme.onPrimary,
                                    expand = true,
                                    enabled = !state.busy && code.isNotBlank(),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    vm.perform {
                                        api.submitCodingAgentAccountCode(
                                                AccountCodeInput(code.trim())
                                            )
                                            .requireCompleted()
                                        code = ""
                                        submitted = true
                                        changed()
                                    }
                                }
                            }
                        }
                    }
                    Step(
                        if (verifying) StepState.CURRENT else StepState.LATER,
                        "3",
                        if (verifying) "Vérification du compte…"
                        else "Approuvez l’accès — cette fenêtre se termine seule",
                    )
                    TextButton(
                        onClick = ::dismiss,
                        enabled = !state.busy && flow.phase != "verifying",
                    ) {
                        Text("Annuler la connexion")
                    }
                }
            }
            state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        }
    }
}

private enum class StepState {
    DONE,
    CURRENT,
    LATER,
}

@Composable
private fun Step(
    step: StepState,
    number: String,
    title: String,
    content: @Composable ColumnScope.() -> Unit = {},
) {
    Row {
        Box(
            Modifier.size(28.dp)
                .clip(CircleShape)
                .background(
                    when (step) {
                        StepState.CURRENT -> MaterialTheme.colorScheme.primary
                        StepState.DONE -> MaterialTheme.colorScheme.primaryContainer
                        StepState.LATER -> MaterialTheme.colorScheme.surfaceVariant
                    }
                ),
            contentAlignment = Alignment.Center,
        ) {
            if (step == StepState.DONE)
                Icon(
                    CairnIcons.Check,
                    null,
                    Modifier.size(14.dp),
                    tint = MaterialTheme.colorScheme.primary,
                )
            else
                Text(
                    number,
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = FontWeight.Bold,
                    color =
                        if (step == StepState.CURRENT) MaterialTheme.colorScheme.onPrimary
                        else MaterialTheme.colorScheme.onSurfaceVariant,
                )
        }
        Spacer(Modifier.width(12.dp))
        Column(
            Modifier.weight(1f).padding(top = 4.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                title,
                style = MaterialTheme.typography.titleSmall,
                color =
                    if (step == StepState.LATER) MaterialTheme.colorScheme.onSurfaceVariant
                    else MaterialTheme.colorScheme.onSurface,
            )
            content()
        }
    }
}
