@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.foundation.Canvas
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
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
import kotlinx.serialization.json.JsonPrimitive

/*
 * Coding-agent accounts: one list per coding agent, a detail sheet per account and one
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
internal fun ProviderBrand(provider: String, size: Dp = 34.dp) {
    Box(
        Modifier.size(size)
            .clip(RoundedCornerShape(size * 0.3f))
            .background(if (provider == "claude") ClaudeTint else signal.ink),
        contentAlignment = Alignment.Center,
    ) {
        ProviderMark(provider, size * 0.5f, if (provider == "claude") Color.White else signal.onInk)
    }
}

@Composable
internal fun AccountBadge(account: Account, modifier: Modifier = Modifier) {
    val label = accountStatusLabel(account) ?: return
    val (container, content) =
        when (account.status) {
            "next" ->
                MaterialTheme.colorScheme.primaryContainer to MaterialTheme.colorScheme.primary
            "low" -> signal.warningSoft to signal.warning
            "signIn",
            "reconnect" -> signal.attentionSoft to signal.attention
            else ->
                MaterialTheme.colorScheme.surfaceVariant to
                    MaterialTheme.colorScheme.onSurfaceVariant
        }
    Row(
        modifier
            .clip(CircleShape)
            .background(container)
            .padding(horizontal = 9.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (account.status == "next") {
            Box(Modifier.size(6.dp).background(content, CircleShape))
            Spacer(Modifier.width(5.dp))
        }
        Text(
            label,
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            color = content,
            maxLines = 1,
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

/** One account in its coding agent's card. */
@Composable
internal fun AccountRow(account: Account, open: () -> Unit) {
    val windows = account.usage?.general.orEmpty().take(2)
    val quota = account.antigravityQuota
    val geminiWindows =
        listOf("5-hour window · Gemini Models" to "5 h", "Weekly · Gemini Models" to "7 j")
            .mapNotNull { (label, period) ->
                quota?.windows?.firstOrNull { it.label == label }?.let { period to it }
            }
    val remaining =
        geminiWindows.minOfOrNull { (_, window) -> window.remainingPercent }?.roundToInt()
            ?: account.remainingPercent?.toInt()
    val geminiLabel =
        when {
            geminiWindows.isEmpty() -> null
            quota?.error != null -> "Gemini · Échec du relevé"
            quota?.stale == true -> "Gemini · Relevé périmé"
            else -> "Gemini"
        }
    val running = account.activeChatIds.size
    val stale =
        if (geminiLabel != null) quota?.stale == true || quota?.error != null else account.stale
    val muted = account.status == "paused" || stale
    // The badge already says when the account needs signing in.
    val note =
        when {
            account.state != "ready" -> null
            geminiLabel != null -> null
            account.usage?.error != null || account.antigravityQuota?.error != null ->
                "Usage indisponible"
            account.antigravityQuota?.windows?.isNotEmpty() == true ->
                "Quotas dans les détails du compte"
            account.modelProvider != null && account.modelProvider != "opencode-go" ->
                "Usage non consulté"
            windows.isEmpty() -> "Usage pas encore connu"
            else -> null
        }
    Surface(
        onClick = open,
        color = Color.Transparent,
        modifier =
            Modifier.fillMaxWidth().semantics(mergeDescendants = true) {
                contentDescription =
                    listOfNotNull(
                            account.name,
                            accountStatusLabel(account),
                            remaining?.let {
                                if (geminiLabel != null) "$it % restants pour Gemini"
                                else "$it % restants"
                            },
                        )
                        .joinToString(", ")
            },
    ) {
        Column(
            Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (running > 0) WorkingAvatar(account.name, account.id, 36.dp)
                else AgentAvatar(account.name, account.id, 36.dp)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            account.name,
                            Modifier.weight(1f, fill = false),
                            style = MaterialTheme.typography.titleSmall,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Spacer(Modifier.width(7.dp))
                        AccountBadge(account)
                    }
                    Text(
                        account.email ?: account.modelProviderName ?: "Pas encore connecté",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Spacer(Modifier.width(10.dp))
                Column(horizontalAlignment = Alignment.End) {
                    Text(
                        remaining?.let { "$it %" } ?: "—",
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                        color =
                            if (muted) MaterialTheme.colorScheme.onSurfaceVariant
                            else MaterialTheme.colorScheme.onSurface,
                    )
                    val detail = if (running > 0) "$running en cours" else note
                    if (detail != null)
                        Text(
                            detail,
                            style = MaterialTheme.typography.bodySmall,
                            fontWeight =
                                if (running > 0) FontWeight.SemiBold else FontWeight.Normal,
                            color =
                                if (running > 0) MaterialTheme.colorScheme.primary
                                else MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                        )
                }
            }
            if (geminiLabel != null)
                Column(
                    Modifier.padding(start = 48.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    Text(
                        geminiLabel,
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        geminiWindows.forEach { (period, window) ->
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(4.dp),
                            ) {
                                Text(
                                    "$period · ${window.remainingPercent.roundToInt()} %",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                                UsageBar(
                                    window.remainingPercent,
                                    muted,
                                    Modifier.fillMaxWidth().semantics {
                                        contentDescription = antigravityQuotaLabel(window.label)
                                        progressBarRangeInfo =
                                            ProgressBarRangeInfo(
                                                window.remainingPercent.toFloat(),
                                                0f..100f,
                                            )
                                    },
                                )
                            }
                        }
                    }
                }
            else if (windows.isNotEmpty())
                Row(
                    Modifier.padding(start = 48.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    windows.forEach { UsageBar(it.remaining, muted, Modifier.weight(1f)) }
                }
        }
    }
}

/** The accounts of one coding agent. */
@Composable
internal fun CodingAgentCard(
    agent: CodingAgent,
    accounts: List<Account>,
    required: Boolean,
    add: () -> Unit,
    reorder: ((List<String>) -> Unit)? = null,
    open: (Account) -> Unit,
) {
    val provider = agent.provider
    // Auto tries ordered connections top to bottom.
    val accounts =
        if (agent.ordered)
            accounts.sortedWith(compareBy({ it.priority ?: Int.MAX_VALUE }, { it.createdAt ?: 0L }))
        else accounts
    val movable = agent.ordered && reorder != null && accounts.size > 1
    val running = accounts.sumOf { it.activeChatIds.size }
    SignalCard(
        Modifier.fillMaxWidth().testTag("accounts-$provider").semantics {
            contentDescription = "Comptes ${providerLabel(provider)}"
        },
        padding = PaddingValues(0.dp),
    ) {
        Row(
            Modifier.padding(start = 16.dp, end = 4.dp, top = 12.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            ProviderBrand(provider)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(providerLabel(provider), style = MaterialTheme.typography.titleMedium)
                Text(
                    "${agent.vendor} · ${accounts.size} compte${if (accounts.size > 1) "s" else ""}" +
                        if (running > 0) " · $running en cours" else "",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            RoundAction(
                "Ajouter un compte ${providerLabel(provider)}",
                CairnIcons.Plus,
                size = 40.dp,
                onClick = add,
            )
        }
        if (movable) {
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            Text(
                "Un modèle proposé par plusieurs connexions passe par la première disponible, de haut en bas.",
                Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        accounts.forEachIndexed { index, account ->
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            if (!movable) AccountRow(account) { open(account) }
            else
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.weight(1f)) { AccountRow(account) { open(account) } }
                    Column(Modifier.padding(end = 4.dp)) {
                        fun move(offset: Int) {
                            val ids = accounts.map { it.id }.toMutableList()
                            ids.add(index + offset, ids.removeAt(index))
                            reorder?.invoke(ids)
                        }
                        IconButton(
                            onClick = { move(-1) },
                            enabled = index > 0,
                            modifier = Modifier.size(36.dp),
                        ) {
                            Icon(CairnIcons.Up, "Monter ${account.name}", Modifier.size(16.dp))
                        }
                        IconButton(
                            onClick = { move(1) },
                            enabled = index < accounts.lastIndex,
                            modifier = Modifier.size(36.dp),
                        ) {
                            Icon(
                                CairnIcons.Bottom,
                                "Descendre ${account.name}",
                                Modifier.size(16.dp),
                            )
                        }
                    }
                }
        }
        if (accounts.isEmpty()) {
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            Text(
                "Aucun compte ${providerLabel(provider)}." +
                    if (required)
                        " Les exécutions ${providerLabel(provider)} attendent que vous en ajoutiez un."
                    else "",
                Modifier.padding(16.dp),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** Usage left as concentric rings: the short window inside, the long one outside. */
@Composable
internal fun UsageRing(
    windows: List<AccountWindow>,
    remaining: Double?,
    muted: Boolean,
    size: Dp = 112.dp,
) {
    val primary = MaterialTheme.colorScheme.primary
    val track = MaterialTheme.colorScheme.surfaceVariant
    val outline = MaterialTheme.colorScheme.outline
    val warning = signal.warning
    Box(
        Modifier.size(size).clearAndSetSemantics {
            contentDescription = remaining?.let { "${it.toInt()} % restants" } ?: "Usage inconnu"
        },
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.fillMaxSize()) {
            val stroke = this.size.minDimension / 11
            windows.take(2).forEachIndexed { index, window ->
                val inset =
                    stroke / 2 + if (windows.size > 1 && index == 0) stroke + 3.dp.toPx() else 0f
                val topLeft = Offset(inset, inset)
                val arc = Size(this.size.width - inset * 2, this.size.height - inset * 2)
                drawArc(track, 0f, 360f, false, topLeft, arc, style = Stroke(stroke))
                val color =
                    when {
                        muted -> outline.copy(alpha = 0.6f)
                        window.remaining < LowPercent -> warning
                        index == 1 || windows.size == 1 -> primary.copy(alpha = 0.5f)
                        else -> primary
                    }
                drawArc(
                    color,
                    -90f,
                    (360 * window.remaining / 100).toFloat(),
                    false,
                    topLeft,
                    arc,
                    style = Stroke(stroke, cap = StrokeCap.Round),
                )
            }
        }
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(
                remaining?.let { "${it.toInt()} %" } ?: "—",
                style = MaterialTheme.typography.headlineSmall,
                fontSize = (size.value * 0.19f).sp,
            )
            Text(
                "restant",
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** Everything about one account: its usage windows, what runs on it and its settings. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AccountSheet(
    vm: CairnViewModel,
    state: Workspace,
    account: Account,
    openChat: (String) -> Unit,
    reconnect: () -> Unit,
    changed: suspend () -> Unit,
    close: () -> Unit,
) {
    var name by remember(account.id) { mutableStateOf(account.name) }
    var removing by remember { mutableStateOf(false) }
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
    fun update(vararg fields: Pair<String, JsonPrimitive>) = vm.perform {
        val changes = fields.toMap()
        val nextEnabled = changes["enabled"]?.content?.toBooleanStrict()
        api.replaceCodingAgentAccount(
            ReplaceAccountInput(
                accountId = account.id,
                revision = account.revision,
                settings =
                    AccountSettings(
                        name = changes["name"]?.content ?: account.name,
                        enabled = nextEnabled ?: account.enabled,
                        maxConcurrentRuns =
                            changes["maxConcurrentRuns"]?.content?.toLong()
                                ?: account.maxConcurrentRuns,
                    ),
            )
        )
        if (nextEnabled != null) {
            Analytics.track(
                "coding_agent_account_toggled",
                mapOf("provider" to account.provider, "paused" to !nextEnabled),
            )
        }
        changed()
    }
    val quota = account.antigravityQuota
    val quotaWindows = quota?.windows.orEmpty()
    val quotaPrerequisite =
        when {
            account.state == "error" -> "Reconnectez ce compte Google pour vérifier son quota."
            !account.enabled ->
                "Activez « Utiliser pour les nouvelles exécutions » pour vérifier le quota."
            else -> null
        }
    val quotaNotice = buildList {
        if (quota?.error != null) add("Impossible de lire le quota Antigravity.")
        if (quota?.stale == true && quotaWindows.isNotEmpty()) add("Ces valeurs datent.")
        if (isNotEmpty())
            add(
                quotaPrerequisite
                    ?: "Utilisez Vérifier l’usage maintenant dans Connexions pour les mettre à jour."
            )
    }
        .joinToString(" ")
    val general = account.usage?.general.orEmpty()
    val others = account.usage?.windows.orEmpty().filter { it.models.isNotEmpty() }
    val muted = account.status == "paused" || account.stale
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surface,
    ) {
        Column(Modifier.padding(horizontal = 20.dp)) { ConnectionFeedbackNotice() }
        Column(
            Modifier.fillMaxWidth()
                .weight(1f, fill = false)
                .testTag("account-sheet")
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                if (account.activeChatIds.isNotEmpty())
                    WorkingAvatar(account.name, account.id, 48.dp)
                else AgentAvatar(account.name, account.id, 48.dp)
                Spacer(Modifier.width(14.dp))
                Column(Modifier.weight(1f)) {
                    Text(
                        account.name,
                        style = MaterialTheme.typography.headlineSmall,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        ProviderMark(account.provider, 13.dp)
                        Spacer(Modifier.width(5.dp))
                        Text(
                            listOfNotNull(
                                    providerLabel(account.provider),
                                    account.email,
                                    account.plan,
                                )
                                .joinToString(" · "),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                AccountBadge(account)
            }
            if (account.state == "error")
                Text(
                    account.error.ifBlank { "Reconnectez ce compte pour continuer à l’utiliser." },
                    color = MaterialTheme.colorScheme.error,
                    style = MaterialTheme.typography.bodyMedium,
                )
            Eyebrow("Usage restant")
            if (quotaWindows.isNotEmpty()) {
                quotaWindows.forEach { window ->
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        Row {
                            Text(
                                antigravityQuotaLabel(window.label),
                                Modifier.weight(1f),
                                style = MaterialTheme.typography.bodySmall,
                            )
                            Text(
                                "${window.remainingPercent.roundToInt()} %",
                                style = MaterialTheme.typography.bodySmall,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                        UsageBar(
                            window.remainingPercent,
                            account.status == "paused" || quota?.stale == true,
                            Modifier.fillMaxWidth(),
                        )
                        window.resetsAt?.let { reset ->
                            Text(
                                if (reset * 1000 <= System.currentTimeMillis()) "Échéance passée"
                                else "Reprise ${resetsIn(reset)}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
                if (quotaNotice.isNotEmpty())
                    Text(
                        quotaNotice,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            } else if (general.isNotEmpty()) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    UsageRing(general, account.remainingPercent, muted)
                    Spacer(Modifier.width(18.dp))
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        general.forEachIndexed { index, window ->
                            Legend(
                                if (index == 0) MaterialTheme.colorScheme.primary
                                else MaterialTheme.colorScheme.primary.copy(alpha = 0.5f),
                                "${windowLabel(window)} · ${window.remaining.toInt()} %",
                                window.resetsAt?.let { "Reprise ${resetsIn(it)}" },
                            )
                        }
                        account.usage
                            ?.resets
                            ?.takeIf { it.available > 0 }
                            ?.let {
                                Legend(
                                    MaterialTheme.colorScheme.outline,
                                    "${it.available} réinitialisation${if (it.available > 1) "s" else ""} en réserve",
                                    "Utilisées à 2 % restant",
                                )
                            }
                    }
                }
            } else
                Text(
                    when {
                        account.state == "pending" ->
                            "Terminez la connexion pour voir l’usage de ce compte."
                        account.usage?.error != null -> account.usage.error
                        account.provider == "antigravity" ->
                            if (account.modelProvider == "google")
                                quotaNotice.ifEmpty { quotaPrerequisite }
                                    ?: "Utilisez Vérifier l’usage maintenant dans Connexions pour consulter le quota de ce compte Google."
                            else "Consultez l’usage de votre projet dans le tableau de bord Google."
                        account.status == "unavailable" ->
                            "L’usage apparaît après la première vérification, sous une minute."
                        else ->
                            "${providerLabel(account.provider)} n’a pas encore indiqué son usage. Les exécutions peuvent utiliser ce compte."
                    },
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            others.forEach { window ->
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row {
                        Text(
                            windowLabel(window),
                            Modifier.weight(1f),
                            style = MaterialTheme.typography.bodySmall,
                        )
                        Text(
                            "${window.remaining.toInt()} %",
                            style = MaterialTheme.typography.bodySmall,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    UsageBar(window.remaining, muted, Modifier.fillMaxWidth())
                }
            }
            if (account.resetError.isNotBlank())
                Text(
                    account.resetError,
                    style = MaterialTheme.typography.bodySmall,
                    color = signal.warning,
                )
            else if (general.isNotEmpty() && account.stale)
                Text(
                    account.usage?.error
                        ?: "Ces valeurs datent. L’usage est vérifié à nouveau automatiquement.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )

            if (account.usage?.useBalance == true)
                Text(
                    "L’option Use balance est activée dans OpenCode. Les requêtes peuvent utiliser des crédits Zen payants une fois les limites Go atteintes.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )

            Eyebrow("En cours · ${account.activeChatIds.size} sur ${account.maxConcurrentRuns}")
            if (account.activeChatIds.isEmpty())
                Text(
                    "Rien ne tourne sur ce compte.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            account.activeChatIds.forEach { chatId ->
                val activeChat = activeChats.find { it.id == chatId }
                val title = activeChat?.title?.ifBlank { null } ?: "Conversation"
                val avatarName = activeChat?.agentName?.ifBlank { null } ?: "Agent"
                Surface(
                    onClick = {
                        close()
                        openChat(chatId)
                    },
                    shape = RoundedCornerShape(14.dp),
                    color = MaterialTheme.colorScheme.surfaceContainer,
                ) {
                    Row(
                        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        WorkingAvatar(avatarName, activeChat?.agentId ?: chatId, 24.dp)
                        Spacer(Modifier.width(10.dp))
                        Text(
                            title,
                            Modifier.weight(1f),
                            style = MaterialTheme.typography.bodyMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Icon(
                            CairnIcons.Right,
                            null,
                            Modifier.size(16.dp),
                            tint = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }

            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            OutlinedTextField(
                value = name,
                onValueChange = { name = it.take(100) },
                label = { Text("Nom") },
                singleLine = true,
                enabled = !state.busy,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions =
                    KeyboardActions(
                        onDone = {
                            if (name.isNotBlank() && name.trim() != account.name)
                                update("name" to JsonPrimitive(name.trim()))
                        }
                    ),
                modifier = Modifier.fillMaxWidth(),
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("Exécutions parallèles", style = MaterialTheme.typography.bodyMedium)
                    Text(
                        "Réduire laisse finir les exécutions en cours",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Stepper(account.maxConcurrentRuns, !state.busy) {
                    update("maxConcurrentRuns" to JsonPrimitive(it))
                }
            }
            Toggle("Utiliser pour les nouvelles exécutions", account.enabled) { enabled ->
                if (!state.busy && account.state != "pending")
                    update("enabled" to JsonPrimitive(enabled))
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SignalButton(
                    if (
                        codingAgent(account.provider).accountSignIn &&
                            account.modelProvider == GOOGLE_CLOUD
                    )
                        "Remplacer les identifiants"
                    else if (replacesKey(account)) "Remplacer la clé API"
                    else if (account.state == "pending") "Se connecter" else "Reconnecter",
                    icon = CairnIcons.Retry,
                    container = MaterialTheme.colorScheme.surface,
                    content = MaterialTheme.colorScheme.onSurface,
                    border = true,
                    height = 40.dp,
                    enabled = !state.busy && account.activeChatIds.isEmpty(),
                    onClick = reconnect,
                )
                Spacer(Modifier.weight(1f))
                TextButton(
                    onClick = {
                        vm.clearMessage()
                        removing = true
                    },
                    enabled = !state.busy && account.activeChatIds.isEmpty(),
                ) {
                    Text("Retirer", color = signal.attention)
                }
            }
        }
    }
    if (removing)
        Confirm(
            "Retirer ${account.name} ?",
            "Ses identifiants sont supprimés du serveur. Les exécutions ${providerLabel(account.provider)} utiliseront vos autres comptes.",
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
                close()
            }
        }
}

@Composable
private fun Legend(color: Color, title: String, detail: String?) {
    Row {
        Box(Modifier.padding(top = 6.dp).size(8.dp).background(color, CircleShape))
        Spacer(Modifier.width(8.dp))
        Column {
            Text(
                title,
                style = MaterialTheme.typography.bodySmall,
                fontWeight = FontWeight.SemiBold,
            )
            if (detail != null)
                Text(
                    detail,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
        }
    }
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
    var provider by remember { mutableStateOf(initialProvider ?: "codex") }
    var name by remember { mutableStateOf(account?.name.orEmpty()) }
    var apiKey by remember { mutableStateOf("") }
    var modelProvider by remember { mutableStateOf(account?.modelProvider ?: "opencode") }
    var keyProviders by remember { mutableStateOf<List<ApiKeyProvider>>(emptyList()) }
    var providerError by remember { mutableStateOf("") }
    var loadingProviders by remember { mutableStateOf(false) }
    var providerMenu by remember { mutableStateOf(false) }
    // Google Cloud credentials never enter saved instance state either.
    var credentials by remember { mutableStateOf("") }
    var project by remember { mutableStateOf("") }
    var location by remember { mutableStateOf("") }
    var googleWarning by remember { mutableStateOf(false) }
    val agent = codingAgent(provider)
    // Antigravity offers its connection kinds natively: a key, Google Cloud or a Google account.
    val antigravity = agent.accountSignIn
    val googleCloud = antigravity && modelProvider == GOOGLE_CLOUD
    val usesKey = agent.apiKeys && !(antigravity && modelProvider == GOOGLE_ACCOUNT)
    val keyReady =
        when {
            googleCloud ->
                credentials.isNotBlank() && googleCloudCredentialsError(credentials) == null
            antigravity -> apiKey.isNotBlank()
            else -> !loadingProviders && keyProviders.isNotEmpty() && apiKey.isNotBlank()
        }
    LaunchedEffect(provider) {
        apiKey = ""
        credentials = ""
        providerError = ""
        keyProviders = emptyList()
        if (antigravity && antigravityConnections.none { it.first == modelProvider })
            modelProvider = GEMINI_KEY
        loadingProviders = agent.apiKeys && !antigravity
        if (agent.apiKeys && !antigravity) {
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
                        codingAgent(flow.provider).accountSignIn -> "Connecter votre compte Google"
                        else ->
                            "Connecter votre ${codingAgent(flow.provider).subscription.replaceFirstChar { it.lowercase() }}"
                    },
                    style = MaterialTheme.typography.headlineSmall,
                )
                if (flow == null)
                    Text(
                        if (antigravity)
                            "Une clé API Gemini, des identifiants Google Cloud ou un compte Google."
                        else if (usesKey) "Une clé API par fournisseur de modèles."
                        else "Votre mot de passe reste chez ${agent.vendor}.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            }
            when {
                flow == null -> {
                    if (account == null)
                        ProviderTiles(codingAgents.map { it.provider to it.subscription }) {
                            value,
                            detail,
                            modifier ->
                            ProviderTile(
                                value,
                                detail,
                                provider == value,
                                !state.busy,
                                modifier,
                            ) {
                                provider = value
                            }
                        }
                    OutlinedTextField(
                        value = name,
                        onValueChange = { name = it.take(100) },
                        label = { Text("Nom") },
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
                            GOOGLE_ACCOUNT -> GoogleSignInWarningNotice()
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
                                OutlinedTextField(
                                    value = apiKey,
                                    onValueChange = { apiKey = it.take(8192) },
                                    label = { Text("Clé API Gemini") },
                                    singleLine = true,
                                    visualTransformation = PasswordVisualTransformation(),
                                    keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
                                    enabled = !state.busy,
                                    modifier = Modifier.fillMaxWidth(),
                                )
                        }
                        if (usesKey)
                            Text(
                                "${if (googleCloud) "Les identifiants sont chiffrés" else "La clé est chiffrée"} sur votre installation. Antigravity n’indique pas l’usage restant.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                    } else if (usesKey) {
                        if (providerError.isNotBlank())
                            Text(providerError, color = MaterialTheme.colorScheme.error)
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
                        OutlinedTextField(
                            value = apiKey,
                            onValueChange = { apiKey = it.take(8192) },
                            label = { Text("Clé API") },
                            singleLine = true,
                            visualTransformation = PasswordVisualTransformation(),
                            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
                            enabled = !state.busy && !loadingProviders,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Text(
                            if (modelProvider == "opencode-go")
                                "La clé est chiffrée sur votre installation. L’usage OpenCode Go est vérifié automatiquement."
                            else
                                "La clé est chiffrée sur votre installation. L’usage de ces clés n’est pas consulté ici.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            "L’accès aux modèles est vérifié à l’envoi. L’offre, le solde et les réglages Privacy du fournisseur s’appliquent.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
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
                                        modelProvider = if (usesKey) modelProvider else null,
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
                        else if (usesKey)
                            if (account == null) "Enregistrer la clé API"
                            else "Remplacer la clé API"
                        else "Continuer vers la connexion",
                        icon = if (usesKey) null else CairnIcons.External,
                        container = MaterialTheme.colorScheme.primary,
                        content = MaterialTheme.colorScheme.onPrimary,
                        expand = true,
                        enabled = !state.busy && (!usesKey || keyReady),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        // A Google account sign-in starts only once the owner accepts the risk.
                        if (antigravity && !usesKey) googleWarning = true else submit()
                    }
                    if (googleWarning)
                        GoogleSignInWarningDialog(dismiss = { googleWarning = false }) {
                            googleWarning = false
                            submit()
                        }
                }
                flow.state == "failed" -> {
                    Text(
                        flow.error ?: "La connexion n’a pas abouti.",
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    )
                    var retryWarning by remember { mutableStateOf(false) }
                    fun retry() = vm.perform {
                        api.reconnectCodingAgentAccount(AccountInput(flow.accountId))
                            .requireConnection()
                        changed()
                    }
                    // Trying again starts another Google sign-in: the same warning applies.
                    if (retryWarning)
                        GoogleSignInWarningDialog(dismiss = { retryWarning = false }) {
                            retryWarning = false
                            retry()
                        }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        SignalButton(
                            "Réessayer",
                            container = MaterialTheme.colorScheme.primary,
                            content = MaterialTheme.colorScheme.onPrimary,
                            enabled = !state.busy,
                        ) {
                            if (flow.provider == "antigravity") retryWarning = true else retry()
                        }
                        TextButton(onClick = ::dismiss, enabled = !state.busy) { Text("Fermer") }
                    }
                }
                else -> {
                    val verifying = flow.phase == "verifying" || submitted
                    if (flow.provider == "codex") {
                        Step(
                            if (flow.code != null) StepState.DONE else StepState.CURRENT,
                            "1",
                            if (flow.code != null) "Code prêt" else "Obtention d’un code sécurisé…",
                        )
                        Step(
                            if (verifying) StepState.DONE
                            else if (flow.code != null) StepState.CURRENT else StepState.LATER,
                            "2",
                            "Saisissez ce code sur OpenAI",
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
