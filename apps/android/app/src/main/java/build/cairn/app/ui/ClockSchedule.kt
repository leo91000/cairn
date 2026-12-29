package build.cairn.app.ui

import android.app.DatePickerDialog
import android.app.TimePickerDialog
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.CreateHookRuleInput
import build.cairn.contracts.HookRuleCatalog
import build.cairn.contracts.HookRuleDefinition
import build.cairn.contracts.HookRuleTrigger
import build.cairn.contracts.ReplaceHookRuleInput
import build.cairn.contracts.RuleCondition
import build.cairn.contracts.RuleNode
import build.cairn.contracts.SchedulePreviewInput
import build.cairn.contracts.SnoozeTrigger
import build.cairn.contracts.createHookRule
import build.cairn.contracts.previewSchedule
import build.cairn.contracts.replaceHookRule
import java.time.DayOfWeek
import java.time.Instant
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.ZoneId
import java.time.format.TextStyle
import java.util.Locale
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

@Composable
private fun DateAndTime(
    value: LocalDateTime,
    maximumDate: LocalDate? = null,
    changed: (LocalDateTime) -> Unit,
) {
    val context = LocalContext.current
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        TextButton(
            onClick = {
                val picker =
                    DatePickerDialog(
                        context,
                        { _, year, month, day ->
                            changed(
                                LocalDateTime.of(year, month + 1, day, value.hour, value.minute)
                            )
                        },
                        value.year,
                        value.monthValue - 1,
                        value.dayOfMonth,
                    )
                if (maximumDate != null) {
                    picker.datePicker.maxDate =
                        maxOf(maximumDate, value.toLocalDate())
                            .atStartOfDay(ZoneId.systemDefault())
                            .toInstant()
                            .toEpochMilli()
                    picker.updateDate(value.year, value.monthValue - 1, value.dayOfMonth)
                }
                picker.show()
            }
        ) {
            Text(value.toLocalDate().toString())
        }
        TimeOfDay(value.toLocalTime()) { changed(value.toLocalDate().atTime(it)) }
    }
}

@Composable
private fun TimeOfDay(value: LocalTime, changed: (LocalTime) -> Unit) {
    val context = LocalContext.current
    TextButton(
        onClick = {
            TimePickerDialog(
                    context,
                    { _, hour, minute -> changed(LocalTime.of(hour, minute)) },
                    value.hour,
                    value.minute,
                    true,
                )
                .show()
        }
    ) {
        Text(value.toString())
    }
}

internal enum class ClockMode(val label: String) {
    Once("Une fois"),
    Daily("Chaque jour"),
    Weekly("Chaque semaine"),
    Custom("Cron"),
}

/** A recurrence simple enough to be chosen without writing a cron expression. */
internal data class ClockPreset(
    val mode: ClockMode,
    val time: LocalTime,
    val days: Set<DayOfWeek> = setOf(DayOfWeek.MONDAY),
) {
    fun cron(): String {
        val on =
            if (mode == ClockMode.Weekly) days.sorted().joinToString(",") { "${it.value % 7}" }
            else "*"
        return "${time.minute} ${time.hour} * * $on"
    }
}

/** Reads back what [ClockPreset.cron] writes; null for anything else. */
internal fun clockPreset(cron: String): ClockPreset? {
    val fields = cron.trim().split(Regex("\\s+"))
    if (fields.size != 5 || fields[2] != "*" || fields[3] != "*") return null
    val minute = fields[0].toIntOrNull()?.takeIf { it in 0..59 } ?: return null
    val hour = fields[1].toIntOrNull()?.takeIf { it in 0..23 } ?: return null
    val time = LocalTime.of(hour, minute)
    if (fields[4] == "*") return ClockPreset(ClockMode.Daily, time)
    val days =
        fields[4].split(',').map { day ->
            day.toIntOrNull()?.takeIf { it in 0..7 }?.let { DayOfWeek.of(if (it == 0) 7 else it) }
                ?: return null
        }
    return ClockPreset(ClockMode.Weekly, time, days.toSet())
}

/** The days of the week a schedule runs on; at least one stays chosen. */
@Composable
private fun ClockDays(days: Set<DayOfWeek>, changed: (Set<DayOfWeek>) -> Unit) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        for (day in DayOfWeek.entries) {
            val chosen = day in days
            val name = day.getDisplayName(TextStyle.FULL, Locale.FRENCH)
            Surface(
                checked = chosen,
                onCheckedChange = {
                    val next = if (chosen) days - day else days + day
                    if (next.isNotEmpty()) changed(next)
                },
                modifier =
                    Modifier.weight(1f).heightIn(min = 48.dp).semantics {
                        contentDescription = name
                    },
                shape = CircleShape,
                color =
                    if (chosen) MaterialTheme.colorScheme.primary
                    else MaterialTheme.colorScheme.surfaceContainerHigh,
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Text(name.take(1).uppercase(), Modifier.clearAndSetSemantics {})
                }
            }
        }
    }
}

@Composable
internal fun ClockScheduleFields(
    initial: HookRuleTrigger.C,
    changed: (HookRuleTrigger.C) -> Unit,
) {
    var recurring by rememberSaveable { mutableStateOf(initial.cron != null) }
    var cron by rememberSaveable { mutableStateOf(initial.cron ?: "0 9 * * *") }
    var timezone by rememberSaveable { mutableStateOf(initial.timezone) }
    val savedAt by rememberSaveable { mutableStateOf(initial.at) }
    val savedZone by rememberSaveable { mutableStateOf(initial.timezone.trim()) }
    val savedMinute =
        remember(savedAt, savedZone) {
            savedAt?.let {
                Instant.ofEpochMilli(it)
                    .atZone(clockDisplayZone(savedZone))
                    .toLocalDateTime()
                    .withSecond(0)
                    .withNano(0)
            }
        }
    var date by rememberSaveable {
        val zone = clockDisplayZone(timezone.trim())
        val value = initial.at?.let { Instant.ofEpochMilli(it).atZone(zone).toLocalDateTime() }
        mutableStateOf((value ?: LocalDate.now(zone).plusDays(1).atTime(9, 0)).toString())
    }
    val local = LocalDateTime.parse(date)
    fun update() {
        val zone = timezone.trim()
        val selected = LocalDateTime.parse(date).withSecond(0).withNano(0)
        val instant =
            when {
                recurring -> null
                selected == savedMinute && zone == savedZone -> savedAt
                else ->
                    clockDisplayZone(zone).rules.getValidOffsets(selected).firstOrNull()?.let {
                        selected.toInstant(it).toEpochMilli()
                    }
            }
        val draft = runCatching {
            HookRuleTrigger.C(
                at = instant,
                cron = cron.trim().takeIf { recurring },
                timezone = timezone.trim(),
            )
        }
            .getOrElse { HookRuleTrigger.C(timezone = timezone.trim()) }
        changed(draft)
    }
    var mode by rememberSaveable {
        mutableStateOf(
            if (initial.cron == null) ClockMode.Once
            else clockPreset(cron)?.mode ?: ClockMode.Custom
        )
    }
    // The days stay known while another frequency is tried.
    var days by remember {
        mutableStateOf(
            clockPreset(cron)?.takeIf { it.mode == ClockMode.Weekly }?.days
                ?: setOf(DayOfWeek.MONDAY)
        )
    }
    val preset =
        (clockPreset(cron) ?: ClockPreset(ClockMode.Daily, LocalTime.of(9, 0))).copy(days = days)
    fun apply(next: ClockPreset) {
        days = next.days
        cron = next.cron()
        update()
    }
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        for (choice in ClockMode.entries) SignalChip(choice.label, mode == choice) {
            mode = choice
            recurring = choice != ClockMode.Once
            if (choice == ClockMode.Daily || choice == ClockMode.Weekly)
                apply(preset.copy(mode = choice))
            else update()
        }
    }
    if (mode == ClockMode.Weekly) ClockDays(preset.days) { apply(preset.copy(days = it)) }
    when (mode) {
        ClockMode.Custom ->
            OutlinedTextField(
                cron,
                {
                    cron = it
                    update()
                },
                Modifier.fillMaxWidth(),
                label = { Text("Cron (cinq champs)") },
                singleLine = true,
            )
        ClockMode.Once -> {
            if (clockDisplayZone(timezone.trim()).id != timezone.trim())
                Text("Date et heure en UTC")
            DateAndTime(local, maximumDate = LocalDate.of(9999, 12, 31)) {
                date = it.toString()
                update()
            }
        }
        else -> TimeOfDay(preset.time) { apply(preset.copy(time = it)) }
    }
    OutlinedTextField(
        timezone,
        {
            timezone = it
            update()
        },
        Modifier.fillMaxWidth(),
        label = { Text("Fuseau horaire (IANA)") },
        singleLine = true,
    )
}

@Composable
internal fun ClockPreview(cron: String, timezone: String, api: CairnApi) {
    var previews by remember(cron, timezone, api) { mutableStateOf<List<String>>(emptyList()) }
    var error by remember(cron, timezone, api) { mutableStateOf("") }
    var attempt by remember(cron, timezone, api) { mutableIntStateOf(0) }
    LaunchedEffect(cron, timezone, api, attempt) {
        if (cron.isBlank() || timezone.isBlank()) return@LaunchedEffect
        // Wait for a pause in the typing.
        delay(500)
        error = ""
        try {
            val result =
                api.previewSchedule(
                    SchedulePreviewInput(cron = cron.trim(), timezone = timezone.trim(), count = 5)
                )
            previews = result.occurrences.map(clockTimeFormatter(result.timezone))
        } catch (failure: Exception) {
            if (failure is CancellationException) throw failure
            error = failure.message.orEmpty().ifBlank { "Impossible de calculer les dates." }
        }
    }
    if (previews.isNotEmpty()) {
        SignalSection("Prochaines dates")
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            for (time in previews) Text(time, style = MaterialTheme.typography.bodyMedium)
        }
    }
    if (error.isNotEmpty()) {
        Text(error, color = MaterialTheme.colorScheme.error)
        TextButton(onClick = { attempt++ }) { Text("Recalculer les dates") }
    }
}

@Composable
internal fun ScheduleAgentPage(
    vm: CairnViewModel,
    state: Workspace,
    catalog: HookRuleCatalog,
    preferredAgent: String,
    dismiss: () -> Unit,
    created: (JsonObject) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var name by rememberSaveable { mutableStateOf("") }
    var agent by rememberSaveable {
        mutableStateOf(
            catalog.agents.firstOrNull { it.agentId == preferredAgent }?.agentId
                ?: catalog.agents.first().agentId
        )
    }
    var project by rememberSaveable { mutableStateOf("") }
    var brief by rememberSaveable { mutableStateOf("") }
    var triggerJson by rememberSaveable {
        mutableStateOf(
            wireJson.encodeToString(
                HookRuleTrigger.C(cron = "0 9 * * *", timezone = ZoneId.systemDefault().id)
            )
        )
    }
    val trigger = wireJson.decodeFromString<HookRuleTrigger.C>(triggerJson)
    var error by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    val creationId by rememberSaveable { mutableStateOf(UUID.randomUUID().toString()) }
    // The catalog may have lost the agent since this page was saved.
    LaunchedEffect(agent, catalog) {
        if (catalog.agents.none { it.agentId == agent }) agent = catalog.agents.first().agentId
    }
    val allowedProjects = state.agents.find { it.id == agent }?.access?.projects
    val projects = state.projects.filter { allowedProjects == null || it.id in allowedProjects }
    LaunchedEffect(agent, projects) {
        if (projects.none { it.id == project }) project = ""
    }
    val ready =
        catalog.agents.any { it.agentId == agent } &&
            name.isNotBlank() &&
            brief.isNotBlank() &&
            (trigger.cron?.isNotBlank() == true || (trigger.at ?: 0) > System.currentTimeMillis())
    BackHandler { if (!busy) dismiss() }
    Column(Modifier.fillMaxSize().testTag("rule-schedule").imePadding()) {
        SignalPageHeader(
            "Nouvelle règle",
            "Selon un horaire",
            back = { if (!busy) dismiss() },
        )
        RuleBody {
            OutlinedTextField(
                name,
                { name = it },
                Modifier.fillMaxWidth(),
                label = { Text("Nom") },
                singleLine = true,
            )
            Surface(
                shape = RoundedCornerShape(24.dp),
                color = MaterialTheme.colorScheme.surface,
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
            ) {
                Column(
                    Modifier.fillMaxWidth().padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Explained(
                        "Horaire",
                        "Un lancement est ignoré tant que la conversation précédente travaille encore.",
                    ) {
                        Text("Horaire", style = MaterialTheme.typography.titleSmall)
                    }
                    ClockScheduleFields(trigger) { triggerJson = wireJson.encodeToString(it) }
                }
            }
            Column {
                val agents = catalog.agents.map { it.agentId to it.name }
                val agentName = agents.firstOrNull { it.first == agent }?.second.orEmpty()
                PickRow("Agent", agentName, agents, { AgentAvatar(agentName, agent, 40.dp) }) {
                    agent = it
                }
                RowDivider()
                val places = listOf("" to "Espace de l’agent") + projects.map { it.id to it.name }
                PickRow(
                    "Projet",
                    places.firstOrNull { it.first == project }?.second.orEmpty(),
                    places,
                    { RowMark(CairnIcons.Folder) },
                ) {
                    project = it
                }
            }
            OutlinedTextField(
                brief,
                { brief = it },
                Modifier.fillMaxWidth(),
                label = { Text("Brief") },
                minLines = 3,
            )
            trigger.cron?.let { ClockPreview(it, trigger.timezone, vm.api) }
            if (error.isNotBlank()) Text(error, color = MaterialTheme.colorScheme.error)
            Button(
                enabled = ready && !busy,
                modifier = Modifier.fillMaxWidth().heightIn(min = 52.dp),
                onClick = {
                    scope.launch {
                        busy = true
                        error = ""
                        try {
                            val action =
                                ruleObject(
                                    "type" to JsonPrimitive("action"),
                                    "id" to JsonPrimitive("start_agent"),
                                    "action" to
                                        ruleObject(
                                            "type" to JsonPrimitive("startAgent"),
                                            "agentId" to JsonPrimitive(agent),
                                            "projectId" to
                                                project
                                                    .takeIf { it.isNotEmpty() }
                                                    ?.let(::JsonPrimitive),
                                            "prompt" to
                                                ruleObject(
                                                    "type" to JsonPrimitive("literal"),
                                                    "value" to JsonPrimitive(brief.trim()),
                                                ),
                                        ),
                                )
                            val definition =
                                HookRuleDefinition(
                                    executionAgentId = agent,
                                    limits = catalog.limits.defaultLimits,
                                    name = name.trim(),
                                    steps =
                                        listOf(
                                            RuleNode.A(
                                                RuleCondition.C(
                                                    ruleObject(
                                                        "type" to
                                                            JsonPrimitive("ruleConversationWorking")
                                                    )
                                                ),
                                                "avoid_overlap",
                                                then = listOf(action),
                                            )
                                        ),
                                    trigger = trigger,
                                )
                            var saved =
                                vm.api.createHookRule(CreateHookRuleInput(creationId, definition))
                            val storedDefinition =
                                wireJson.encodeToJsonElement(saved.definition).jsonObject
                            val desiredDefinition =
                                wireJson.encodeToJsonElement(definition).jsonObject
                            if (!sameRuleDefinition(storedDefinition, desiredDefinition)) {
                                check(saved.version == 1L) {
                                    "Cette programmation a été modifiée ailleurs. Ouvrez-la depuis les Règles."
                                }
                                saved =
                                    vm.api.replaceHookRule(
                                        ReplaceHookRuleInput(
                                            definition = definition,
                                            revision = saved.revision,
                                            ruleId = saved.id,
                                        )
                                    )
                            }
                            Analytics.track(
                                "rule_created",
                                mapOf("is_schedule" to true, "from_template" to false),
                            )
                            created(wireJson.encodeToJsonElement(saved).jsonObject)
                        } catch (e: Exception) {
                            if (e is CancellationException) throw e
                            error =
                                e.message?.takeIf { it.isNotBlank() }
                                    ?: "Impossible de confirmer la création. Réessayez."
                        } finally {
                            busy = false
                        }
                    }
                },
            ) {
                Text("Créer la règle")
            }
        }
    }
}

/** A row naming the current choice, which opens the others. */
@Composable
internal fun PickRow(
    label: String,
    value: String,
    options: List<Pair<String, String>>,
    leading: @Composable () -> Unit,
    choose: (String) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        SignalRow(value, label, leading = leading) { open = true }
        DropdownMenu(open, { open = false }) {
            for ((id, name) in options) DropdownMenuItem(
                text = { Text(name) },
                onClick = {
                    open = false
                    choose(id)
                },
            )
        }
    }
}

internal fun SnoozeTrigger?.description() =
    when (this) {
        SnoozeTrigger.attention -> "Prochaine intervention"
        SnoozeTrigger.quota -> "Retour du quota"
        null -> "Nouvelle activité"
    }

@Composable
internal fun SnoozeConversationDialog(
    title: String,
    dismiss: () -> Unit,
    quota: Boolean,
    snooze: (Long, SnoozeTrigger?) -> Unit,
) {
    var trigger by remember { mutableStateOf<SnoozeTrigger?>(null) }
    val quotaEnded = trigger == SnoozeTrigger.quota && !quota
    val zone = ZoneId.systemDefault()
    var date by remember {
        mutableStateOf(Instant.ofEpochMilli(tomorrowMorning()).atZone(zone).toLocalDateTime())
    }
    val until =
        zone.rules.getValidOffsets(date).firstOrNull()?.let { date.toInstant(it).toEpochMilli() }
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text("Reporter la conversation") },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState())) {
                Text(title)
                Choice(
                    label = "Me rappeler à la prochaine occurrence",
                    selected = trigger?.name.orEmpty(),
                    choices =
                        listOf(null, SnoozeTrigger.attention, SnoozeTrigger.quota)
                            .filter { quota || it != SnoozeTrigger.quota }
                            .map {
                                it?.name.orEmpty() to it.description()
                            },
                ) {
                    trigger = if (it.isEmpty()) null else SnoozeTrigger.valueOf(it)
                }
                if (quotaEnded)
                    Text(
                        "L’attente de quota est terminée. Choisissez un autre rappel.",
                        color = MaterialTheme.colorScheme.error,
                    )
                Text("Au plus tard dans 30 jours", style = MaterialTheme.typography.labelLarge)
                DateAndTime(date, LocalDate.now(zone).plusDays(30)) { date = it }
            }
        },
        confirmButton = {
            Button(
                enabled =
                    !quotaEnded &&
                        until != null &&
                        until > System.currentTimeMillis() &&
                        until <= System.currentTimeMillis() + 30L * 86400000,
                onClick = { if (until != null) snooze(until, trigger) },
            ) {
                Text("Reporter")
            }
        },
        dismissButton = { TextButton(onClick = dismiss) { Text("Annuler") } },
    )
}
