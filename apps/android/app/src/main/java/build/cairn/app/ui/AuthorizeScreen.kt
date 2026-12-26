package build.cairn.app.ui

import android.os.Build
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewmodel.compose.viewModel
import build.cairn.app.data.*
import kotlinx.coroutines.flow.first
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

private data class ScopePresentation(
    val title: String,
    val description: String,
    val icon: ImageVector,
    val elevated: Boolean,
)

private fun presentScope(scope: String): ScopePresentation =
    when (scope) {
        "read" ->
            ScopePresentation(
                title = "Lire",
                description = "Tâches, profils, skills et résultats",
                icon = CairnIcons.Book,
                elevated = false,
            )
        "run" ->
            ScopePresentation(
                title = "Lancer et arrêter des tâches",
                description = "Avec tous les accès de la machine",
                icon = CairnIcons.Play,
                elevated = true,
            )
        "manage" ->
            ScopePresentation(
                title = "Gérer l’installation",
                description =
                    "Créer, modifier et supprimer ses données, configurer les accès des agents et les intégrations",
                icon = CairnIcons.Tune,
                elevated = true,
            )
        else ->
            ScopePresentation(
                title = scope,
                description = "Permission propre à cet assistant",
                icon = CairnIcons.Shield,
                elevated = false,
            )
    }

private fun isLocalMcpRedirect(uri: String): Boolean {
    val parsed = uri.toHttpUrlOrNull() ?: return false
    return parsed.scheme == "http" && parsed.host in setOf("localhost", "127.0.0.1", "::1")
}

internal data class CompletedMcpConsent(
    val url: String,
    val accountId: String?,
    val preview: ConsentPreview,
    val installationId: String,
    val approved: Boolean,
    val redirect: String,
)

internal class McpConsentState : ViewModel() {
    // Keep the single-use callback in memory through rotation.
    var completed by mutableStateOf<CompletedMcpConsent?>(null)
}

private data class ReviewedMcpConsent(
    val url: String,
    val parameters: Map<String, String>,
    val preview: ConsentPreview,
)

@Composable
internal fun AuthorizeScreen(
    vm: CairnViewModel,
    state: Workspace,
    sharedUrl: String = "",
    consentState: McpConsentState = viewModel(),
    close: (() -> Unit)? = null,
    pendingShare: Boolean = false,
) {
    val credentials = accountCredentials()
    val context = LocalContext.current
    var url by rememberSaveable(sharedUrl) { mutableStateOf(sharedUrl) }
    var review by remember { mutableStateOf<ReviewedMcpConsent?>(null) }
    var selectedInstallationId by rememberSaveable {
        mutableStateOf(state.installation?.id.orEmpty())
    }
    var confirmationRequired by remember { mutableStateOf(false) }
    var confirming by remember { mutableStateOf(false) }
    var proofExpired by remember { mutableStateOf(false) }
    var editingUrl by remember { mutableStateOf(false) }
    // Everything asked for is given unless the person takes some of it back, for this link only.
    var refused by rememberSaveable { mutableStateOf<List<String>>(emptyList()) }
    var refusedFor by rememberSaveable { mutableStateOf("") }
    fun granted(preview: ConsentPreview) = preview.scopes.filter { it !in refused }
    fun decided() =
        consentState.completed?.takeIf {
            it.url == url && it.accountId == state.session.account?.id
        }
    val completed = decided()

    fun loadPreview(targetUrl: String) {
        vm.perform {
            val (parsed, loaded) = previewMcpConsent(targetUrl)
            // A right asked for twice is one choice.
            val asked = loaded.copy(scopes = loaded.scopes.distinct())
            review = ReviewedMcpConsent(targetUrl, parsed, asked)
            url = targetUrl
            editingUrl = false
            if (refusedFor != targetUrl) refused = emptyList()
            refusedFor = targetUrl
            consentState.completed = null
            confirmationRequired = loaded.confirmationRequired
            confirming = false
            val choices = loaded.installations
            if (choices.none { it.id == selectedInstallationId }) {
                selectedInstallationId =
                    choices.firstOrNull { it.id == state.installation?.id }?.id
                        ?: choices.firstOrNull()?.id.orEmpty()
            }
        }
    }

    LaunchedEffect(sharedUrl) {
        if (sharedUrl.isNotBlank() && completed == null) {
            vm.state.first { !it.busy }
            // A decision still being recorded when the screen rotated keeps its return link.
            if (decided() == null) loadPreview(url)
        }
    }

    suspend fun CairnViewModel.record(
        reviewed: ReviewedMcpConsent,
        approved: Boolean,
        installationId: String,
    ) {
        val given = if (approved) granted(reviewed.preview) else reviewed.preview.scopes
        // The consent reads the request again: fewer rights are a request for only these.
        val parameters =
            if (given.size == reviewed.preview.scopes.size) reviewed.parameters
            else reviewed.parameters + ("scope" to given.joinToString(" "))
        val result =
            try {
                recordMcpConsent(parameters, approved, installationId)
            } catch (error: ApiException) {
                if (!approved || !identityProofMissing(error)) throw error
                // The proof aged out since the preview: ask for it instead of failing.
                proofExpired = true
                confirmationRequired = true
                confirming = true
                return
            }
        consentState.completed =
            CompletedMcpConsent(
                reviewed.url,
                state.session.account?.id,
                reviewed.preview.copy(scopes = given),
                installationId,
                approved,
                result.redirect,
            )
    }

    fun decide(approved: Boolean, installationId: String) {
        val reviewed = review ?: return
        if (approved && confirmationRequired) {
            vm.clearMessage()
            proofExpired = false
            confirming = true
        } else vm.perform { record(reviewed, approved, installationId) }
    }

    val details = completed?.preview ?: review?.preview
    val installations = details?.installations.orEmpty()
    val chosen =
        installations.firstOrNull { it.id == (completed?.installationId ?: selectedInstallationId) }
            ?: installations.firstOrNull().takeIf { completed == null }
    val deciding = details != null && completed == null && !editingUrl
    val feedback =
        @Composable {
            if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            // The sheet shows its own failures.
            if (!confirming) state.error?.let { ErrorNotice(it, vm::clearMessage) }
        }
    AuthPage(
        header = {
            if (close != null)
                RoundAction("Fermer", CairnIcons.Close, enabled = !state.busy, onClick = close)
            Spacer(Modifier.weight(1f))
            state.session.account?.email?.let { AccountChip(it) }
        },
        bottom = {
            when {
                completed != null -> {
                    MainAction("Retourner à l’assistant", CairnIcons.External) {
                        runCatching { browse(context, completed.redirect) }
                            .onFailure {
                                vm.notify(
                                    "Impossible d’ouvrir le navigateur. Vérifiez qu’un navigateur est activé, puis réessayez."
                                )
                            }
                    }
                    if (pendingShare)
                        SideAction("Examiner la nouvelle demande", Modifier.fillMaxWidth()) {
                            // Hide the decided request until the new one loads.
                            review = null
                            consentState.completed = null
                        }
                    if (completed.approved) SmallPrint("Révocable à tout moment dans Réglages.")
                }
                deciding -> {
                    feedback()
                    // After what they decide on, never docked over it: reaching them goes past
                    // the destination and every permission, however long a client makes them.
                    val refuse =
                        @Composable { modifier: Modifier ->
                            SideAction(
                                "Refuser",
                                modifier.heightIn(min = 52.dp),
                                enabled = !state.busy,
                            ) {
                                decide(false, chosen?.id.orEmpty())
                            }
                        }
                    val given = granted(checkNotNull(details)).size
                    val approve =
                        @Composable {
                            MainAction(
                                when (given) {
                                    0,
                                    details.scopes.size -> "Autoriser"
                                    1 -> "Autoriser 1 droit"
                                    else -> "Autoriser $given droits"
                                },
                                CairnIcons.Key.takeIf { confirmationRequired },
                                enabled = !state.busy && chosen != null && given > 0,
                            ) {
                                decide(true, chosen?.id.orEmpty())
                            }
                        }
                    if (LocalDensity.current.fontScale > 1.3f) {
                        approve()
                        refuse(Modifier.fillMaxWidth())
                    } else
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            refuse(Modifier.weight(1f))
                            Box(Modifier.weight(1f)) { approve() }
                        }
                    TextButton(
                        onClick = { editingUrl = true },
                        enabled = !state.busy,
                        modifier = Modifier.align(Alignment.CenterHorizontally),
                    ) {
                        Text("Changer de lien")
                    }
                    SmallPrint("Révocable à tout moment dans Réglages.")
                }
            }
        },
    ) {
        if (!deciding)
            Column(
                Modifier.padding(vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                feedback()
            }
        when {
            details == null || editingUrl ->
                LinkStep(
                    url,
                    { url = it },
                    state.busy,
                    review = { loadPreview(url) },
                    cancel =
                        if (details == null) null
                        else {
                            {
                                url = checkNotNull(review).url
                                editingUrl = false
                            }
                        },
                )
            completed != null -> Decision(completed, chosen?.name)
            else ->
                Request(
                    details,
                    chosen,
                    granted(details),
                    state.busy,
                    allow = { scope, allowed ->
                        refused = if (allowed) refused - scope else refused + scope
                    },
                    choose = { selectedInstallationId = it },
                )
        }
    }
    val reviewed = review
    if (confirming && deciding && reviewed != null && chosen != null)
        ConfirmIdentitySheet(
            vm,
            state,
            passkey = Build.VERSION.SDK_INT >= 28,
            credentials,
            text =
                (if (proofExpired) "Votre confirmation a expiré. " else "") +
                    "Confirmez votre identité pour accorder cet accès.",
            details = {
                // Apart from each other: a client names itself, and could write a sentence.
                Fact("Assistant", assistantName(reviewed.preview.client))
                Fact("Installation", chosen.name)
                Fact("Il pourra", permissions(granted(reviewed.preview)))
                Fact(
                    "Réponse envoyée à",
                    recipient(reviewed.preview.client.redirect_uri),
                )
            },
            close = { confirming = false },
        ) {
            // The proof stands, but closing the sheet meanwhile gave the approval up.
            confirmationRequired = false
            if (!confirming) return@ConfirmIdentitySheet
            confirming = false
            record(reviewed, approved = true, chosen.id)
        }
}

@Composable
private fun AccountChip(email: String) {
    Surface(
        Modifier.heightIn(min = 48.dp).semantics(mergeDescendants = true) {},
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surface,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    ) {
        Row(
            Modifier.padding(start = 10.dp, end = 16.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(9.dp),
        ) {
            AccountInitial(email, 28.dp)
            Text(
                email,
                Modifier.weight(1f, fill = false).widthIn(max = 240.dp),
                style = MaterialTheme.typography.bodyMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun SmallPrint(text: String) {
    Text(
        text,
        Modifier.fillMaxWidth(),
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        textAlign = TextAlign.Center,
    )
}

/** Where a request comes from when no page was shared to the app. */
@Composable
private fun LinkStep(
    url: String,
    change: (String) -> Unit,
    busy: Boolean,
    review: () -> Unit,
    cancel: (() -> Unit)?,
) {
    AuthTitle(
        "Autoriser un assistant",
        "Partagez ou collez le lien d’autorisation.",
        Modifier.padding(top = 24.dp, bottom = 20.dp),
    )
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Field(
            "Lien d’autorisation",
            url,
            change,
            enabled = !busy,
            keyboardOptions = InputKeyboards.Uri,
            help =
                "Partagez une page d’autorisation Cairn vers cette application depuis votre navigateur, ou collez son lien ici.",
        )
        MainAction("Examiner la demande", enabled = url.isNotBlank() && !busy, onClick = review)
        if (cancel != null)
            SideAction("Annuler", Modifier.fillMaxWidth(), enabled = !busy, onClick = cancel)
    }
}

/** What the assistant asks for, where the answer goes, and on which installation. */
@Composable
private fun Request(
    details: ConsentPreview,
    chosen: Installation?,
    granted: List<String>,
    busy: Boolean,
    allow: (String, Boolean) -> Unit,
    choose: (String) -> Unit,
) {
    val client = details.client
    Row(
        Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 18.dp).clearAndSetSemantics {},
        horizontalArrangement = Arrangement.spacedBy(14.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // Client names are self-declared: an initial, never a brand mark.
        Mark(MaterialTheme.colorScheme.surfaceContainerHigh, outlined = false) {
            Text(
                initial(assistantName(client)),
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.Bold,
            )
        }
        Icon(
            CairnIcons.Right,
            null,
            Modifier.size(22.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Mark(MaterialTheme.colorScheme.surface, outlined = true) { CairnStones(3, 42.dp) }
    }
    AuthTitle(
        "Laisser « ${assistantName(client)} » accéder à ${chosen?.name ?: "Cairn"} ?",
        "Nom déclaré par l’assistant, non vérifié par Cairn.",
    )

    Surface(
        Modifier.fillMaxWidth().padding(top = 18.dp),
        shape = RoundedCornerShape(22.dp),
        color = signal.warningSoft,
    ) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(
                "Continuez seulement si vous reconnaissez cette destination.",
                style = MaterialTheme.typography.titleSmall,
                color = signal.warning,
            )
            client.client_domain?.let { Origin("Domaine de l’assistant", it) }
            if (client.redirect_uri.isNotBlank())
                Origin(destination(client.redirect_uri), client.redirect_uri)
        }
    }

    SignalSection("Il pourra")
    details.scopes.forEachIndexed { index, scope ->
        val info = presentScope(scope)
        val allowed = scope in granted
        // A single right is the whole question: refusing answers it.
        val choice = details.scopes.size > 1
        if (index > 0) RowDivider()
        Row(
            Modifier.fillMaxWidth()
                .then(
                    if (choice)
                        Modifier.toggleable(allowed, enabled = !busy, role = Role.Switch) {
                            allow(scope, it)
                        }
                    else Modifier.semantics(mergeDescendants = true) {}
                )
                .heightIn(min = 60.dp)
                .padding(vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            RowMark(info.icon)
            // Never cut short, whatever the text size: this is what is being granted.
            Column(Modifier.weight(1f)) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    itemVerticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        info.title,
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                    )
                    if (info.elevated) ElevatedPill()
                }
                Text(
                    info.description,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            if (choice) Switch(allowed, null, enabled = !busy)
            else Icon(CairnIcons.Check, null, Modifier.size(19.dp), tint = signal.success)
        }
    }

    InstallationChoice(details.installations, chosen, busy, choose)
}

@Composable
private fun Mark(color: Color, outlined: Boolean, content: @Composable () -> Unit) {
    Surface(
        Modifier.size(62.dp),
        shape = RoundedCornerShape(19.dp),
        color = color,
        border =
            if (outlined) BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant) else null,
    ) {
        Box(contentAlignment = Alignment.Center) { content() }
    }
}

@Composable
private fun ElevatedPill() {
    Text(
        "Élevé",
        Modifier.background(signal.warningSoft, CircleShape)
            .padding(horizontal = 9.dp, vertical = 4.dp)
            .semantics { contentDescription = "Accès élevé" },
        style = MaterialTheme.typography.labelMedium,
        fontWeight = FontWeight.SemiBold,
        color = signal.warning,
    )
}

@Composable
private fun InstallationChoice(
    installations: List<Installation>,
    chosen: Installation?,
    busy: Boolean,
    choose: (String) -> Unit,
) {
    if (chosen == null) {
        Text(
            "Ajoutez une installation dont vous êtes propriétaire pour accorder un accès.",
            Modifier.padding(top = 14.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        return
    }
    var menu by remember { mutableStateOf(false) }
    Surface(
        Modifier.fillMaxWidth().padding(top = 14.dp),
        shape = RoundedCornerShape(22.dp),
        color = MaterialTheme.colorScheme.surface,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    ) {
        Box(Modifier.padding(horizontal = 14.dp, vertical = 4.dp)) {
            SignalRow(
                chosen.name,
                "${presence(chosen).replaceFirstChar(Char::uppercase)} · installation concernée",
                leading = { RowMark(CairnIcons.Home) },
                trailing = {
                    if (installations.size > 1)
                        Box {
                            SignalButton(
                                "Changer",
                                Modifier.semantics {
                                    contentDescription = "Changer d’installation"
                                },
                                container = MaterialTheme.colorScheme.surfaceContainerHigh,
                                content = MaterialTheme.colorScheme.onSurface,
                                enabled = !busy,
                            ) {
                                menu = true
                            }
                            DropdownMenu(menu, { menu = false }) {
                                installations.forEach { item ->
                                    DropdownMenuItem(
                                        text = {
                                            Column {
                                                Text(item.name)
                                                Text(
                                                    presence(item),
                                                    style = MaterialTheme.typography.labelSmall,
                                                    color =
                                                        MaterialTheme.colorScheme.onSurfaceVariant,
                                                )
                                            }
                                        },
                                        trailingIcon = {
                                            if (item.id == chosen.id)
                                                Icon(CairnIcons.Check, "Sélectionnée")
                                        },
                                        onClick = {
                                            choose(item.id)
                                            menu = false
                                        },
                                    )
                                }
                            }
                        }
                },
            )
        }
    }
}

private fun presence(installation: Installation) =
    if (installation.online) "en ligne" else "hors ligne"

private fun destination(uri: String) =
    "Destination · ${if (isLocalMcpRedirect(uri)) "application locale" else "HTTPS"}"

private fun permissions(scopes: List<String>) =
    scopes.joinToString("\n") {
        val scope = presentScope(it)
        if (scope.elevated) "${scope.title} (accès élevé)" else scope.title
    }

/**
 * The name a client gave itself, unable to close our quotes or to reorder the text around it.
 * Bidirectional controls go; a name written from right to left is isolated.
 */
internal fun assistantName(client: OAuthClient): String {
    val name =
        client.client_name
            .filterNot {
                it == '\u061C' ||
                    it in '\u200E'..'\u200F' ||
                    it in '\u202A'..'\u202E' ||
                    it in '\u2066'..'\u2069'
            }
            .replace(Regex("[«»]"), "\"")
    val rightToLeft = name.any {
        Character.getDirectionality(it) in
            listOf(
                Character.DIRECTIONALITY_RIGHT_TO_LEFT,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC,
            )
    }
    return if (rightToLeft) "\u2068$name\u2069" else name
}

/** Who gets the answer: never shortened, since a familiar start can hide another site. */
private fun recipient(uri: String): String {
    val address = uri.toHttpUrlOrNull()
    val host =
        when {
            address == null -> uri
            address.port == HttpUrl.defaultPort(address.scheme) -> address.host
            else -> "${address.host}:${address.port}"
        }
    return if (isLocalMcpRedirect(uri)) "une application locale ($host)" else host
}

/** An address in full: judging it is what protects the account. */
@Composable
private fun Origin(label: String, value: String) {
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(label, style = MaterialTheme.typography.labelMedium)
        SelectionContainer {
            Text(
                value,
                style = MaterialTheme.typography.bodyMedium,
                fontFamily = FontFamily.Monospace,
            )
        }
    }
}

@Composable
private fun Decision(completed: CompletedMcpConsent, installation: String?) {
    val client = completed.preview.client
    val approved = completed.approved
    Column(
        Modifier.fillMaxWidth().padding(top = 32.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Box(
            Modifier.size(72.dp)
                .background(
                    if (approved) signal.success.copy(alpha = 0.14f)
                    else MaterialTheme.colorScheme.surfaceContainerHigh,
                    RoundedCornerShape(24.dp),
                ),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                if (approved) CairnIcons.Check else CairnIcons.Close,
                null,
                Modifier.size(34.dp),
                tint = if (approved) signal.success else MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        AuthTitle(
            if (approved) "Accès autorisé" else "Accès refusé",
            "La décision est enregistrée. Retournez à l’assistant pour terminer la connexion.",
        )
    }
    Column(Modifier.padding(top = 20.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
        Fact("Assistant", assistantName(client))
        installation?.let { Fact("Installation", it) }
        Fact(
            if (approved) "Il peut" else "Il demandait",
            completed.preview.scopes.joinToString("\n") { presentScope(it).title },
        )
        if (client.redirect_uri.isNotBlank())
            Origin(destination(client.redirect_uri), client.redirect_uri)
    }
}

@Composable
private fun Fact(label: String, value: String) {
    Column(
        Modifier.fillMaxWidth().semantics(mergeDescendants = true) {},
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(
            label,
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(value, style = MaterialTheme.typography.bodyLarge)
    }
}
