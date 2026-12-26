package build.cairn.app.ui

import android.content.Intent
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnViewModel
import build.cairn.contracts.ChatInput
import build.cairn.contracts.ChatShare
import build.cairn.contracts.SetChatShareInput
import build.cairn.contracts.getChatShare
import build.cairn.contracts.revokeChatShare
import build.cairn.contracts.setChatShare
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

/** How long a new link works, in hours; null leaves the number to the person. */
private val durations =
    listOf(1 to "1 heure", 24 to "1 jour", 168 to "7 jours", 720 to "30 jours", null to "Autre")

private val LinkDate = DateTimeFormatter.ofPattern("d MMMM yyyy 'à' HH:mm", Locale.FRENCH)

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun ConversationSharing(vm: CairnViewModel, chatId: String, close: () -> Unit) {
    var current by remember(chatId) { mutableStateOf<ChatShare?>(null) }
    var duration by remember(chatId) { mutableStateOf<Int?>(24) }
    var other by remember(chatId) { mutableStateOf("48") }
    val hours = (duration ?: other.trim().toIntOrNull())?.takeIf { it in 1..720 }
    var busy by remember { mutableStateOf(true) }
    var error by remember { mutableStateOf<String?>(null) }
    var revoked by remember(chatId) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    suspend fun update(change: suspend () -> ChatShare) {
        busy = true
        error = null
        revoked = false
        try {
            current = change()
        } catch (cause: CancellationException) {
            throw cause
        } catch (cause: Exception) {
            // The change may have been made all the same.
            if (current != null)
                current =
                    try {
                        vm.api.getChatShare(ChatInput(chatId))
                    } catch (again: CancellationException) {
                        throw again
                    } catch (_: Exception) {
                        null
                    }
            error = cause.message ?: "Impossible de modifier le partage."
        } finally {
            busy = false
        }
    }
    suspend fun read() = update { vm.api.getChatShare(ChatInput(chatId)) }
    suspend fun create(expires: Int) = update {
        vm.api.setChatShare(SetChatShareInput(chatId, expires)).also {
            Analytics.track("conversation_share_link_created", mapOf("expires_hours" to expires))
        }
    }
    suspend fun revoke() = update {
        vm.api.revokeChatShare(ChatInput(chatId)).also {
            Analytics.track("conversation_share_link_revoked")
            revoked = true
        }
    }
    LaunchedEffect(chatId) { read() }
    ModalBottomSheet(
        onDismissRequest = close,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surface,
    ) {
        val quiet = MaterialTheme.colorScheme.onSurfaceVariant
        val link = current?.publicUrl
        Column(
            Modifier.fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Text("Partager la conversation", style = MaterialTheme.typography.headlineSmall)
            Text(
                buildAnnotatedString {
                    append(
                        "Toute personne ayant le lien peut lire cette conversation et ses fichiers publiés, "
                    )
                    withStyle(
                        SpanStyle(
                            color = MaterialTheme.colorScheme.onSurface,
                            fontWeight = FontWeight.SemiBold,
                        )
                    ) {
                        append("y compris les prochains")
                    }
                    append(
                        ", sans se connecter. Les moteurs de recherche sont priés de ne pas la référencer."
                    )
                },
                style = MaterialTheme.typography.bodyMedium,
                color = quiet,
            )
            if (link != null)
                Column(
                    Modifier.fillMaxWidth()
                        .background(
                            MaterialTheme.colorScheme.surfaceContainerLow,
                            RoundedCornerShape(16.dp),
                        )
                        .border(
                            1.dp,
                            MaterialTheme.colorScheme.outlineVariant,
                            RoundedCornerShape(16.dp),
                        )
                        .padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    SelectionContainer { Text(link, style = MaterialTheme.typography.bodyMedium) }
                    current?.expiresAt?.let {
                        Text(
                            "Valable jusqu’au ${LinkDate.format(Instant.ofEpochMilli(it).atZone(ZoneId.systemDefault()))}",
                            Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                            style = MaterialTheme.typography.bodySmall,
                            color = quiet,
                        )
                    }
                    Button(
                        onClick = {
                            context.startActivity(
                                Intent.createChooser(
                                    Intent(Intent.ACTION_SEND).apply {
                                        type = "text/plain"
                                        putExtra(Intent.EXTRA_TEXT, link)
                                    },
                                    "Partager le lien",
                                )
                            )
                        },
                        enabled = !busy,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("Partager le lien")
                    }
                    TextButton(
                        onClick = { scope.launch { revoke() } },
                        enabled = !busy,
                        colors =
                            ButtonDefaults.textButtonColors(
                                contentColor = MaterialTheme.colorScheme.error
                            ),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("Révoquer le lien")
                    }
                }
            if (revoked)
                Text(
                    "Le lien ne fonctionne plus.",
                    Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    style = MaterialTheme.typography.bodyMedium,
                )
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    if (link == null) "Expire après" else "Nouveau lien, qui expire après",
                    style = MaterialTheme.typography.titleSmall,
                )
                FlowRow(
                    Modifier.selectableGroup(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    durations.forEach { (value, label) ->
                        FilterChip(
                            selected = duration == value,
                            onClick = { duration = value },
                            label = { Text(label) },
                            modifier = Modifier.semantics { role = Role.RadioButton },
                        )
                    }
                }
                if (duration == null)
                    OutlinedTextField(
                        value = other,
                        onValueChange = { other = it },
                        label = { Text("Nombre d’heures") },
                        supportingText = { Text("De 1 à 720 heures, soit 30 jours") },
                        isError = hours == null,
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        modifier = Modifier.fillMaxWidth().testTag("share-hours"),
                    )
            }
            if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
            error?.let {
                Text(
                    it,
                    Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                    color = MaterialTheme.colorScheme.error,
                )
            }
            val ready = !busy && hours != null
            val submit: () -> Unit = { hours?.let { scope.launch { create(it) } } }
            // One button throughout, so that a screen reader stays on it.
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                val first = current != null && link == null
                Button(
                    onClick = { if (current == null) scope.launch { read() } else submit() },
                    enabled = if (current == null) !busy else ready,
                    colors =
                        if (first) ButtonDefaults.buttonColors()
                        else ButtonDefaults.outlinedButtonColors(),
                    border =
                        if (first) null else ButtonDefaults.outlinedButtonBorder(enabled = true),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        when {
                            current == null -> if (error == null) "Chargement…" else "Réessayer"
                            link == null -> "Créer le lien"
                            else -> "Remplacer le lien"
                        }
                    )
                }
                if (link != null)
                    Text(
                        "Le lien actuel cesse de fonctionner. Les copies déjà téléchargées restent.",
                        style = MaterialTheme.typography.bodySmall,
                        color = quiet,
                    )
            }
        }
    }
}
