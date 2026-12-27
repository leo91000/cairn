package build.cairn.app.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import build.cairn.app.data.*
import build.cairn.contracts.AuditEntry
import build.cairn.contracts.GetInstallationSettingsInput
import build.cairn.contracts.InstallationSettings
import build.cairn.contracts.ListAuditInput
import build.cairn.contracts.getInstallationSettings
import build.cairn.contracts.listAudit
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put

private const val RECENT_ACTIONS = 3

/** Assistant OAuth connection, personal tokens and the latest actions. Owner only. */
@Composable
internal fun AccessSettingsScreen(
    vm: CairnViewModel,
    state: Workspace,
    back: () -> Unit,
    navigate: (String) -> Unit,
) {
    var settings by remember { mutableStateOf<InstallationSettings?>(null) }
    var grants by remember { mutableStateOf<List<Grant>?>(null) }
    var audit by remember { mutableStateOf<List<AuditEntry>>(emptyList()) }
    var creating by rememberSaveable { mutableStateOf(false) }
    var revoke by rememberSaveable { mutableStateOf<String?>(null) }

    suspend fun load() {
        settings = vm.api.getInstallationSettings(GetInstallationSettingsInput())
        grants = vm.api.get("/tokens")
        audit = vm.api.listAudit(ListAuditInput()).entries
    }
    Poll("settings-access", 30_000) {
        try {
            load()
        } catch (e: Exception) {
            vm.report(e)
        }
    }

    SignalPage("Assistants et jetons", back) {
        val info = settings
        if (info == null) LinearProgressIndicator(Modifier.fillMaxWidth())
        else
            Panel {
                Explained(
                    "Connecter un assistant",
                    "Ajoutez cette adresse comme serveur MCP dans votre assistant, puis choisissez l’authentification OAuth.",
                ) {
                    Text(
                        "Connecter un assistant",
                        Modifier.weight(1f, fill = false),
                        style = MaterialTheme.typography.titleMedium,
                    )
                }
                val mcpUrl = state.origin.trimEnd('/') + "/mcp"
                Code(mcpUrl)
                CopyButton("Copier l’adresse MCP", mcpUrl)
                Text(
                    "Protocole : ${info.protocol}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        SignalRow(
            "Autoriser un assistant",
            "Approuver une demande de connexion OAuth",
            leading = { RowMark(CairnIcons.Shield) },
        ) {
            navigate("authorize")
        }

        SignalSection(
            "Clients et jetons d’accès",
            grants?.size,
            action = "Créer un jeton",
            onAction = {
                vm.clearMessage()
                creating = true
            },
        )
        if (grants?.isEmpty() == true) Note("Aucun accès accordé.")
        grants.orEmpty().forEachIndexed { index, grant ->
            if (index > 0) RowDivider()
            GrantRow(grant, !state.busy) {
                vm.clearMessage()
                revoke = grant.id
            }
        }

        if (audit.isEmpty()) return@SignalPage
        SignalSection(
            "Dernières actions",
            action = "Tout voir",
            onAction = { navigate("settings/audit") },
        )
        audit.take(RECENT_ACTIONS).forEachIndexed { index, entry ->
            if (index > 0) RowDivider(0.dp)
            AuditRow(entry, date(entry.createdAt))
        }
    }

    if (creating) TokenEditor(vm, state, close = { creating = false }) { load() }
    revoke?.let { id ->
        Confirm(
            "Révoquer cet accès ?",
            "Ce client ne pourra plus utiliser ce jeton pour accéder à votre espace.",
            state.busy,
            state.error,
            { revoke = null },
        ) {
            vm.perform {
                api.request("DELETE", "/tokens/${segment(id)}")
                load()
                revoke = null
            }
        }
    }
}

@Composable
private fun GrantRow(grant: Grant, enabled: Boolean, revoke: () -> Unit) {
    val personal = grant.clientId == "personal"
    SignalRow(
        grant.label,
        (listOf(if (personal) "Personnel" else "OAuth") + grant.scopes).joinToString(" · "),
        leading = { RowMark(if (personal) CairnIcons.Key else CairnIcons.Spark) },
        trailing = {
            TextButton(
                onClick = revoke,
                enabled = enabled,
                modifier = Modifier.semantics { contentDescription = "Révoquer ${grant.label}" },
            ) {
                Text("Révoquer")
            }
        },
    )
}

/** The latest actions on the installation, by day, as many as the server lists. Owner only. */
@Composable
internal fun AuditScreen(vm: CairnViewModel, back: () -> Unit) {
    var audit by remember { mutableStateOf<List<AuditEntry>?>(null) }
    Poll("settings-audit", 30_000) {
        try {
            audit = vm.api.listAudit(ListAuditInput()).entries
        } catch (e: Exception) {
            vm.report(e)
        }
    }
    val zone = ZoneId.systemDefault()
    val days =
        audit.orEmpty().groupBy { Instant.ofEpochMilli(it.createdAt).atZone(zone).toLocalDate() }
    Column(Modifier.fillMaxSize()) {
        SignalPageHeader("Journal d’audit", back = back)
        if (audit == null) LinearProgressIndicator(Modifier.fillMaxWidth())
        LazyColumn(
            Modifier.weight(1f).fillMaxWidth().testTag("audit"),
            contentPadding = PaddingValues(start = 20.dp, end = 20.dp, bottom = 32.dp),
        ) {
            if (audit?.isEmpty() == true) item { Note("Aucun événement.") }
            days.forEach { (day, entries) ->
                item(key = "day:$day") { SignalSection(auditDay(day)) }
                itemsIndexed(entries, key = { _, entry -> entry.id }) { index, entry ->
                    Column(Modifier.widthIn(max = 760.dp)) {
                        if (index > 0) RowDivider(0.dp)
                        AuditRow(
                            entry,
                            AuditTime.format(Instant.ofEpochMilli(entry.createdAt).atZone(zone)),
                        )
                    }
                }
            }
        }
    }
}

private val AuditTime = DateTimeFormatter.ofPattern("HH:mm", Locale.FRENCH)
private val AuditDay = DateTimeFormatter.ofPattern("EEEE d MMMM yyyy", Locale.FRENCH)

internal fun auditDay(day: LocalDate, today: LocalDate = LocalDate.now()): String =
    when (day) {
        today -> "Aujourd’hui"
        today.minusDays(1) -> "Hier"
        else -> AuditDay.format(day).replaceFirstChar { it.titlecase(Locale.FRENCH) }
    }

/** A press shows the whole detail, which may be long. */
@Composable
private fun AuditRow(entry: AuditEntry, stamp: String) {
    var open by rememberSaveable(entry.id) { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .clickable(
                onClickLabel = if (open) "Réduire le détail" else "Afficher tout le détail"
            ) {
                open = !open
            }
            .heightIn(min = 56.dp)
            .padding(vertical = 9.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(entry.action, style = MaterialTheme.typography.titleSmall)
            if (open && entry.detail.isNotBlank()) Code(entry.detail)
            else if (entry.detail.isNotBlank())
                Text(
                    entry.detail,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
        }
        Text(
            stamp,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun TokenEditor(
    vm: CairnViewModel,
    state: Workspace,
    close: () -> Unit,
    refresh: suspend () -> Unit,
) {
    var label by rememberSaveable { mutableStateOf("") }
    var scopes by rememberSaveable { mutableStateOf(listOf("read")) }
    // Displayed once, never stored in SavedState, files, or a ViewModel.
    var token by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = { if (!state.busy) close() },
        properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
        title = { Text(if (token.isEmpty()) "Créer un jeton" else "Votre nouveau jeton") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (token.isEmpty()) {
                    Field("Nom du client", label, { label = it })
                    listOf(
                            "read" to "Lire",
                            "run" to "Lancer et arrêter des tâches",
                            "manage" to "Gérer les ressources",
                        )
                        .forEach { (scope, title) ->
                            Toggle(title, scope in scopes) { checked ->
                                scopes = if (checked) scopes + scope else scopes - scope
                            }
                        }
                } else {
                    Text("Copiez ce jeton maintenant. Il ne sera plus affiché après fermeture.")
                    Code(token)
                    CopyButton("Copier le jeton", token, sensitive = true)
                }
                ConnectionFeedbackNotice()
                state.error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            }
        },
        confirmButton = {
            if (token.isEmpty())
                TextButton(
                    onClick = {
                        vm.perform {
                            token =
                                api.send<TokenResult>(
                                        "POST",
                                        "/tokens",
                                        buildJsonObject {
                                            put("label", label)
                                            put("scopes", wireJson.encodeToJsonElement(scopes))
                                        },
                                    )
                                    .token
                            refresh()
                        }
                    },
                    enabled =
                        label.isNotBlank() &&
                            label.length <= 100 &&
                            scopes.isNotEmpty() &&
                            !state.busy,
                ) {
                    Text("Créer")
                }
            else TextButton(onClick = close) { Text("Terminé") }
        },
        dismissButton = {
            if (token.isEmpty())
                TextButton(onClick = close, enabled = !state.busy) { Text("Annuler") }
        },
    )
}
