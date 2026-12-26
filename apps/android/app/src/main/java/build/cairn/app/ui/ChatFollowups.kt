package build.cairn.app.ui

import android.app.DatePickerDialog
import android.app.TimePickerDialog
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import build.cairn.contracts.Chat
import build.cairn.contracts.ChatFollowup
import build.cairn.contracts.UpdateChatFollowupInput
import java.time.*
import java.time.format.DateTimeFormatter
import java.util.Locale
import java.util.UUID

internal data class FollowupEditor(val draft: String, val item: ChatFollowup? = null)

private val followupTime = DateTimeFormatter.ofPattern("EEE d MMM yyyy · HH:mm", Locale.FRENCH)

@Composable
internal fun ChatFollowups(
    chat: Chat,
    readOnly: Boolean,
    busy: Boolean,
    editor: FollowupEditor?,
    edit: (FollowupEditor?) -> Unit,
    update: (UpdateChatFollowupInput) -> Unit,
) {
    val items = chat.followups.orEmpty()
    val zone = ZoneId.systemDefault()
    var expanded by rememberSaveable(chat.id) { mutableStateOf(false) }
    if (items.isNotEmpty()) {
        Surface(
            Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
            color = MaterialTheme.colorScheme.surfaceContainer,
            shape = MaterialTheme.shapes.large,
        ) {
            Column(
                Modifier.heightIn(max = 200.dp)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 14.dp)
            ) {
                for (entry in items.take(if (expanded) items.size else 1)) {
                    val label =
                        when {
                            entry.suggestion -> "Suggestion"
                            chat.paused -> "En pause"
                            else -> "Programmé"
                        }
                    val date = Instant.ofEpochMilli(entry.at).atZone(zone)
                    Text(
                        "$label · ${followupTime.format(date)}",
                        Modifier.padding(top = 12.dp),
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.primary,
                    )
                    Text(entry.text, style = MaterialTheme.typography.bodyMedium)
                    if (!readOnly) {
                        fun action(name: String) {
                            update(
                                UpdateChatFollowupInput(
                                    action = name,
                                    chatId = chat.id,
                                    id = entry.id,
                                    revision = entry.revision,
                                    at = entry.at.takeIf { name == "schedule" },
                                    text = entry.text.takeIf { name == "schedule" },
                                )
                            )
                        }
                        Row(
                            Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            TextButton(
                                enabled = !busy,
                                onClick = {
                                    if (!entry.suggestion) action("send")
                                    else if (entry.at <= System.currentTimeMillis())
                                        edit(FollowupEditor("", entry))
                                    else action("schedule")
                                },
                            ) {
                                Text(if (entry.suggestion) "Programmer" else "Envoyer")
                            }
                            TextButton(
                                enabled = !busy,
                                onClick = { edit(FollowupEditor("", entry)) },
                            ) {
                                Text("Modifier")
                            }
                            TextButton(enabled = !busy, onClick = { action("cancel") }) {
                                Text(if (entry.suggestion) "Ignorer" else "Annuler")
                            }
                        }
                    }
                    if (items.size > 1 && entry == items.first()) {
                        TextButton(onClick = { expanded = !expanded }) {
                            Text(if (expanded) "Réduire" else "Tout voir (${items.size})")
                        }
                    }
                }
            }
        }
    }

    if (editor == null || readOnly) return
    val context = LocalContext.current
    val item = editor.item
    val requestId = rememberSaveable(item?.id) { item?.id ?: UUID.randomUUID().toString() }
    var body by rememberSaveable(requestId) { mutableStateOf(item?.text ?: editor.draft) }
    fun later(hours: Long) =
        ZonedDateTime.now(zone)
            .plusHours(hours)
            .plusMinutes(1)
            .withSecond(0)
            .withNano(0)
            .toInstant()
            .toEpochMilli()
    var at by rememberSaveable(requestId) { mutableLongStateOf(item?.at ?: later(24)) }
    val date = Instant.ofEpochMilli(at).atZone(zone)
    val valid =
        at > System.currentTimeMillis() &&
            body.isNotBlank() &&
            body.codePointCount(0, body.length) <= 4000

    AlertDialog(
        onDismissRequest = { if (!busy) edit(null) },
        title = { Text("Programmer un message") },
        text = {
            Column(
                Modifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedTextField(
                    body,
                    { body = it },
                    enabled = !busy,
                    label = { Text("Message") },
                    maxLines = 5,
                )
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    for ((hours, label) in listOf(1L to "1 h", 24L to "24 h", 168L to "7 j")) {
                        OutlinedButton(
                            onClick = { at = later(hours) },
                            enabled = !busy,
                            contentPadding = PaddingValues(horizontal = 8.dp),
                        ) {
                            Text(label)
                        }
                    }
                }
                TextButton(
                    enabled = !busy,
                    onClick = {
                        DatePickerDialog(
                                context,
                                { _, y, m, d ->
                                    TimePickerDialog(
                                            context,
                                            { _, h, minute ->
                                                at =
                                                    ZonedDateTime.of(
                                                            y,
                                                            m + 1,
                                                            d,
                                                            h,
                                                            minute,
                                                            0,
                                                            0,
                                                            zone,
                                                        )
                                                        .toInstant()
                                                        .toEpochMilli()
                                            },
                                            date.hour,
                                            date.minute,
                                            true,
                                        )
                                        .show()
                                },
                                date.year,
                                date.monthValue - 1,
                                date.dayOfMonth,
                            )
                            .show()
                    },
                ) {
                    Text(followupTime.format(date) + " · " + zone.id)
                }
                Text(
                    when {
                        at <= System.currentTimeMillis() -> "Choisissez une date à venir."
                        body.codePointCount(0, body.length) > 4000 -> "4 000 caractères maximum."
                        else ->
                            "Cairn enverra ce message une fois dans cette conversation. Vous pouvez continuer à discuter."
                    }
                )
            }
        },
        confirmButton = {
            Button(
                enabled = valid && !busy,
                onClick = {
                    update(
                        UpdateChatFollowupInput(
                            action = "schedule",
                            chatId = chat.id,
                            id = requestId,
                            revision = item?.revision,
                            at = at,
                            text = body,
                        )
                    )
                },
            ) {
                Text("Programmer")
            }
        },
        dismissButton = {
            TextButton(enabled = !busy, onClick = { edit(null) }) { Text("Fermer") }
        },
    )
}
