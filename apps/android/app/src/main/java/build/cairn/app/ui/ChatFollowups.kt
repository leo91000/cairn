package build.cairn.app.ui

import android.app.DatePickerDialog
import android.app.TimePickerDialog
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import build.cairn.app.data.protectedComment
import build.cairn.contracts.Chat
import build.cairn.contracts.ChatFollowup
import build.cairn.contracts.UpdateChatFollowupInput
import java.time.*
import java.time.format.DateTimeFormatter
import java.util.Locale
import java.util.UUID

internal data class FollowupEditor(val draft: String, val item: ChatFollowup? = null)

private val month = DateTimeFormatter.ofPattern("MMM", Locale.FRENCH)
private val followupTime = DateTimeFormatter.ofPattern("EEE d MMM yyyy · HH:mm", Locale.FRENCH)

@OptIn(ExperimentalMaterial3Api::class)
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
                    Row(
                        Modifier.fillMaxWidth().padding(top = 12.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Surface(
                            shape = MaterialTheme.shapes.medium,
                            color = MaterialTheme.colorScheme.primaryContainer,
                        ) {
                            Column(
                                Modifier.widthIn(min = 46.dp)
                                    .padding(horizontal = 5.dp, vertical = 4.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                            ) {
                                Text(
                                    month.format(date).trimEnd('.').uppercase(Locale.FRENCH),
                                    style = MaterialTheme.typography.labelSmall,
                                )
                                Text(
                                    date.dayOfMonth.toString(),
                                    style = MaterialTheme.typography.titleLarge,
                                    fontWeight = FontWeight.SemiBold,
                                )
                            }
                        }
                        Column(
                            Modifier.weight(1f),
                            verticalArrangement = Arrangement.spacedBy(3.dp),
                        ) {
                            val time = date.format(DateTimeFormatter.ofPattern("HH:mm"))
                            val whenLabel =
                                when (date.toLocalDate()) {
                                    LocalDate.now(zone) -> "Aujourd’hui à $time"
                                    LocalDate.now(zone).plusDays(1) -> "Demain à $time"
                                    else -> followupTime.format(date)
                                }
                            Text(
                                "$label · $whenLabel",
                                style = MaterialTheme.typography.labelLarge,
                                color = MaterialTheme.colorScheme.primary,
                            )
                            Text(entry.text, style = MaterialTheme.typography.bodyMedium)
                        }
                    }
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
                            if (entry.suggestion) {
                                Button(
                                    enabled = !busy,
                                    onClick = {
                                        if (entry.at <= System.currentTimeMillis())
                                            edit(FollowupEditor("", entry))
                                        else action("schedule")
                                    },
                                ) {
                                    Text("Programmer")
                                }
                            } else {
                                FilledTonalButton(enabled = !busy, onClick = { action("send") }) {
                                    Text("Envoyer")
                                }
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
    var body by
        rememberSaveable(requestId) { mutableStateOf(protectedComment(item?.text ?: editor.draft)) }
    fun later(hours: Long) =
        ZonedDateTime.now(zone)
            .plusHours(hours)
            .plusMinutes(1)
            .withSecond(0)
            .withNano(0)
            .toInstant()
            .toEpochMilli()
    var at by rememberSaveable(requestId) { mutableLongStateOf(item?.at ?: later(24)) }
    var selected by
        rememberSaveable(requestId) { mutableLongStateOf(if (item == null) 24L else 0L) }
    val date = Instant.ofEpochMilli(at).atZone(zone)
    val error =
        when {
            at <= System.currentTimeMillis() -> "Choisissez une date à venir."
            body.codePointCount(0, body.length) > 4000 -> "4 000 caractères maximum."
            else -> null
        }
    val saving by rememberUpdatedState(busy)
    val colors = MaterialTheme.colorScheme
    val style = MaterialTheme.typography

    ModalBottomSheet(
        onDismissRequest = { edit(null) },
        sheetState =
            rememberModalBottomSheetState(
                skipPartiallyExpanded = true,
                confirmValueChange = { it != SheetValue.Hidden || !saving },
            ),
        containerColor = colors.surface,
    ) {
        Column(
            Modifier.fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 20.dp)
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    if (item == null) "Nouvelle relance" else "Modifier la relance",
                    modifier = Modifier.weight(1f),
                    style = style.titleLarge,
                )
                ActionIcon("Fermer", CairnIcons.Close, enabled = !busy) { edit(null) }
            }
            Spacer(Modifier.height(12.dp))
            val (input, change) = protectedEditor(body) { body = it }
            OutlinedTextField(
                value = input,
                onValueChange = change,
                modifier = Modifier.fillMaxWidth(),
                enabled = !busy,
                label = { Text("Message") },
                placeholder = { Text("Que vérifier à ce moment-là ?") },
                minLines = 2,
                maxLines = 4,
                shape = MaterialTheme.shapes.large,
                colors =
                    OutlinedTextFieldDefaults.colors(
                        unfocusedBorderColor = colors.outlineVariant,
                        unfocusedContainerColor = colors.surfaceContainer,
                    ),
            )

            Spacer(Modifier.height(20.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Date et heure", Modifier.weight(1f), style = style.titleSmall)
                Text(zone.id, color = colors.onSurfaceVariant, style = style.bodySmall)
            }
            Spacer(Modifier.height(10.dp))
            Row(Modifier.selectableGroup(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for ((hours, label) in
                    listOf(1L to "Dans 1 h", 24L to "Dans 24 h", 168L to "Dans 7 j")) {
                    val active = hours == selected
                    Surface(
                        selected = active,
                        onClick = {
                            at = later(hours)
                            selected = hours
                        },
                        modifier = Modifier.weight(1f),
                        enabled = !busy,
                        shape = MaterialTheme.shapes.medium,
                        color = if (active) colors.primaryContainer else colors.surfaceContainer,
                        contentColor =
                            if (active) colors.onPrimaryContainer else colors.onSurfaceVariant,
                        border = if (active) BorderStroke(1.dp, colors.primary) else null,
                    ) {
                        Box(
                            Modifier.heightIn(min = 44.dp).padding(4.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(label, style = style.labelLarge, fontWeight = FontWeight.SemiBold)
                        }
                    }
                }
            }

            Spacer(Modifier.height(10.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                FollowupPicker(
                    Modifier.weight(1.7f),
                    CairnIcons.Calendar,
                    "Changer la date",
                    date.format(DateTimeFormatter.ofPattern("d MMMM yyyy", Locale.FRENCH)),
                    !busy,
                ) {
                    DatePickerDialog(
                            context,
                            { _, year, monthIndex, day ->
                                selected = 0L
                                at =
                                    LocalDate.of(year, monthIndex + 1, day)
                                        .atTime(date.toLocalTime())
                                        .atZone(zone)
                                        .toInstant()
                                        .toEpochMilli()
                            },
                            date.year,
                            date.monthValue - 1,
                            date.dayOfMonth,
                        )
                        .show()
                }
                FollowupPicker(
                    Modifier.weight(1f),
                    CairnIcons.Clock,
                    "Changer l’heure",
                    date.format(DateTimeFormatter.ofPattern("HH:mm")),
                    !busy,
                ) {
                    TimePickerDialog(
                            context,
                            { _, hour, minute ->
                                selected = 0L
                                at =
                                    date
                                        .toLocalDate()
                                        .atTime(hour, minute)
                                        .atZone(zone)
                                        .toInstant()
                                        .toEpochMilli()
                            },
                            date.hour,
                            date.minute,
                            true,
                        )
                        .show()
                }
            }
            if (error != null) {
                Text(
                    error,
                    Modifier.padding(top = 8.dp),
                    color = colors.error,
                    style = style.bodySmall,
                )
            }

            Spacer(Modifier.height(24.dp))
            Button(
                modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
                enabled = !busy && error == null && body.isNotBlank(),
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
                Text(
                    if (item == null || item.suggestion) "Programmer" else "Enregistrer",
                    style = style.titleMedium,
                )
            }
        }
    }
}

@Composable
private fun FollowupPicker(
    modifier: Modifier,
    icon: ImageVector,
    description: String,
    value: String,
    enabled: Boolean,
    onClick: () -> Unit,
) {
    Surface(
        modifier = modifier,
        enabled = enabled,
        onClick = onClick,
        shape = MaterialTheme.shapes.medium,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
    ) {
        Row(
            Modifier.heightIn(min = 52.dp).padding(horizontal = 12.dp, vertical = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, description, Modifier.size(19.dp), tint = MaterialTheme.colorScheme.primary)
            Text(value, style = MaterialTheme.typography.titleSmall)
        }
    }
}
