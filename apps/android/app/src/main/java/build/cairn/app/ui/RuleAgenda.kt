package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.HookRuleCatalog
import java.time.*
import java.time.format.DateTimeFormatter
import java.time.temporal.TemporalAdjusters
import java.util.Locale
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull

private val calendarDay = DateTimeFormatter.ofPattern("EEE", Locale.FRENCH)
private val calendarMonth = DateTimeFormatter.ofPattern("MMMM yyyy", Locale.FRENCH)
private val calendarDate = DateTimeFormatter.ofPattern("EEEE d MMMM yyyy", Locale.FRENCH)
private val agendaDate = DateTimeFormatter.ofPattern("EEEE d MMMM", Locale.FRENCH)
private val calendarTime = DateTimeFormatter.ofPattern("HH:mm", Locale.FRENCH)
private val shortMonth = DateTimeFormatter.ofPattern("MMM", Locale.FRENCH)

private fun JsonObject.nextRun() = text("nextRun").toLongOrNull()

private fun recurrence(rule: JsonObject, zone: ZoneId): String {
    val trigger = rule.obj("trigger")
    val cron = trigger.text("cron")
    if (cron.isEmpty()) return "Une seule fois"

    val label = describeCron(cron)
    if (label.startsWith("Cron ·")) return "Récurrente"
    val timezone = trigger.text("timezone")
    return if (timezone.isBlank() || timezone == zone.id) label.substringBefore(" · ")
    else "$label ($timezone)"
}

internal enum class RuleTab(val label: String) {
    Week("Semaine"),
    All("Toutes"),
}

/** Whether the rule is stopped by anything else than its own switch. */
internal fun ruleNeedsCare(rule: JsonObject) =
    rule.list("blocks").any { it.text("kind") != "disabled" }

/** « Aujourd’hui », « Demain », or the day and its date. */
internal fun agendaDay(day: LocalDate, today: LocalDate): String =
    when (day) {
        today -> "Aujourd’hui"
        today.plusDays(1) -> "Demain"
        else ->
            (if (day.year == today.year) agendaDate else calendarDate)
                .format(day)
                .replaceFirstChar {
                    it.uppercase()
                }
    }

/** The rules by coming day, or all of them by state. */
@Composable
internal fun RuleAgenda(
    tab: RuleTab,
    rules: List<JsonObject>,
    catalog: HookRuleCatalog?,
    agentName: (String) -> String,
    /** The rule open beside the list. */
    selected: String,
    busy: Boolean,
    open: (String) -> Unit,
    toggle: (JsonObject) -> Unit,
    create: (() -> Unit)?,
    modifier: Modifier = Modifier,
    list: LazyListState = rememberLazyListState(),
    padding: PaddingValues = PaddingValues(),
    chats: List<Chat> = emptyList(),
    openConversation: (String) -> Unit = {},
    /** What comes above the rules. */
    top: LazyListScope.() -> Unit = {},
) {
    val zone = ZoneId.systemDefault()
    val (active, blocked) = rules.partition { it.list("blocks").isEmpty() }
    val (broken, stopped) = blocked.partition(::ruleNeedsCare)
    val (clocks, events) = active.partition { it.obj("trigger").text("type") == "clock" }
    val messages = chats.flatMap { chat ->
        chat.scheduledTimes.orEmpty().mapIndexed { index, at ->
            Triple("chat:${chat.id}:$index", chat, Instant.ofEpochMilli(at).atZone(zone))
        }
    }
    val upcoming =
        remember(clocks, zone) {
            clocks
                .mapNotNull { rule ->
                    rule.nextRun()?.let { rule to Instant.ofEpochMilli(it).atZone(zone) }
                }
                .sortedBy { it.second }
        }
    val dates =
        (upcoming.map { it.second.toLocalDate() } + messages.map { it.third.toLocalDate() })
            .toSortedSet()
    var week by rememberSaveable { mutableStateOf<LocalDate?>(null) }
    var day by rememberSaveable { mutableStateOf<LocalDate?>(null) }
    fun resetDates() {
        week = null
        day = null
    }
    LaunchedEffect(dates) {
        if (dates.isEmpty() || (day != null && day !in dates)) resetDates()
    }
    val monday =
        week ?: dates.firstOrNull()?.with(TemporalAdjusters.previousOrSame(DayOfWeek.MONDAY))
    fun shown(date: ZonedDateTime): Boolean {
        val local = date.toLocalDate()
        return when {
            day != null -> local == day
            week != null -> local.with(TemporalAdjusters.previousOrSame(DayOfWeek.MONDAY)) == week
            else -> true
        }
    }
    val visible = upcoming.filter { shown(it.second) }
    val scheduled = messages.filter { shown(it.third) }.sortedBy { it.third }
    val today = LocalDate.now(zone)

    LazyColumn(modifier.testTag("rules"), state = list, contentPadding = padding) {
        top()
        // The first section of the page offers to create a rule.
        var offer = create
        fun section(title: String, entries: List<JsonObject>) {
            if (entries.isEmpty()) return
            val offered = offer
            offer = null
            item(key = "section:$title") {
                SignalSection(
                    title,
                    entries.size,
                    RuleInset,
                    action = "Créer".takeIf { offered != null },
                    onAction = { offered?.invoke() },
                )
            }
            itemsIndexed(entries, key = { _, rule -> rule.text("id") }) { index, rule ->
                val id = rule.text("id")
                RuleRow(
                    rule,
                    catalog,
                    agentName,
                    zone,
                    selected == id,
                    busy,
                    index < entries.lastIndex,
                    { open(id) },
                    { toggle(rule) },
                )
            }
        }
        section("À corriger", broken)
        if (tab == RuleTab.All) {
            section("Actives", active)
            section("Arrêtées", stopped)
            return@LazyColumn
        }
        // An empty week has no section to carry the offer.
        if (offer != null && visible.isEmpty() && scheduled.isEmpty() && week != null) {
            offer = null
            item(key = "create") {
                TextButton(onClick = { create?.invoke() }, Modifier.padding(horizontal = 8.dp)) {
                    Text("Créer")
                }
            }
        }
        if (monday != null && dates.isNotEmpty()) {
            item(key = "week") {
                WeekStrip(
                    monday,
                    today,
                    dates,
                    day,
                    week != null,
                    ::resetDates,
                    move = {
                        week = monday.plusWeeks(it)
                        day = null
                    },
                    select = { day = if (day == it) null else it },
                )
            }
            if (scheduled.isNotEmpty()) {
                val offered = offer
                offer = null
                item(key = "messages") {
                    SignalSection(
                        "Messages programmés",
                        scheduled.size,
                        RuleInset,
                        action = "Créer".takeIf { offered != null },
                        onAction = { offered?.invoke() },
                    )
                }
                itemsIndexed(scheduled, key = { _, entry -> entry.first }) { index, (_, chat, time)
                    ->
                    RuleRowFrame(false, index < scheduled.lastIndex, 64.dp) {
                        SignalRow(
                            chat.title.ifBlank { chat.agentName },
                            agendaDay(time.toLocalDate(), today) +
                                if (chat.paused) " · En pause" else "",
                            leading = {
                                Text(calendarTime.format(time), Modifier.widthIn(min = 52.dp))
                            },
                            onClick = { openConversation(chat.id) },
                        )
                    }
                }
            }
            if (visible.isEmpty() && scheduled.isEmpty())
                item(key = "week:empty") {
                    Note(
                        "Aucune prochaine exécution cette semaine.",
                        Modifier.padding(horizontal = 20.dp, vertical = 12.dp),
                    )
                }
            visible
                .groupBy { it.second.toLocalDate() }
                .forEach { (date, entries) ->
                    val offered = offer
                    offer = null
                    item(key = "day:$date") {
                        SignalSection(
                            agendaDay(date, today),
                            null,
                            RuleInset,
                            action = "Créer".takeIf { offered != null },
                            onAction = { offered?.invoke() },
                        )
                    }
                    itemsIndexed(entries, key = { _, entry -> entry.first.text("id") }) {
                        index,
                        (rule, time) ->
                        val id = rule.text("id")
                        ScheduledRow(
                            rule,
                            time,
                            agentName,
                            zone,
                            selected == id,
                            index < entries.lastIndex,
                        ) {
                            open(id)
                        }
                    }
                }
        }
        section("Sans prochaine exécution", clocks.filter { it.nextRun() == null })
        section("À chaque événement", events)
        // Nothing else says that these rules exist.
        if (active.isEmpty()) section("Arrêtées", stopped)
    }
}

private val RuleInset = Modifier.widthIn(max = 760.dp).padding(start = 20.dp, end = 8.dp)

/** The agent a rule puts to work, or the one it acts as. */
private fun ruleAgent(rule: JsonObject): String =
    (rule.list("startedAgentIds").firstOrNull() as? JsonPrimitive)?.contentOrNull
        ?: rule.text("executionAgentId")

@Composable
private fun RuleRowFrame(
    selected: Boolean,
    divider: Boolean,
    inset: Dp,
    content: @Composable () -> Unit,
) {
    Column(Modifier.widthIn(max = 760.dp).fillMaxWidth().padding(horizontal = 12.dp)) {
        Box(
            Modifier.fillMaxWidth()
                .background(
                    if (selected) MaterialTheme.colorScheme.secondaryContainer
                    else Color.Transparent,
                    RoundedCornerShape(14.dp),
                )
                .padding(horizontal = 8.dp)
        ) {
            content()
        }
        if (divider) Box(Modifier.padding(horizontal = 8.dp)) { RowDivider(inset) }
    }
}

@Composable
private fun ScheduledRow(
    rule: JsonObject,
    time: ZonedDateTime,
    agentName: (String) -> String,
    zone: ZoneId,
    selected: Boolean,
    divider: Boolean,
    open: () -> Unit,
) {
    val agent = ruleAgent(rule)
    val overlap = rule.obj("repeatedOverlap") != null
    RuleRowFrame(selected, divider, 64.dp) {
        SignalRow(
            rule.text("name"),
            listOfNotNull(
                    "Chevauchements répétés".takeIf { overlap },
                    recurrence(rule, zone),
                    agentName(agent),
                )
                .joinToString(" · "),
            leading = {
                Text(
                    calendarTime.format(time),
                    Modifier.widthIn(min = 52.dp),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                )
            },
            subtitleColor =
                if (overlap) MaterialTheme.colorScheme.error
                else MaterialTheme.colorScheme.onSurfaceVariant,
            trailing = { AgentAvatar(agentName(agent), agent, 36.dp) },
            onClick = open,
        )
    }
}

@Composable
private fun RuleRow(
    rule: JsonObject,
    catalog: HookRuleCatalog?,
    agentName: (String) -> String,
    zone: ZoneId,
    selected: Boolean,
    busy: Boolean,
    divider: Boolean,
    open: () -> Unit,
    toggle: () -> Unit,
) {
    val agent = ruleAgent(rule)
    val overlap = rule.obj("repeatedOverlap") != null
    RuleRowFrame(selected, divider, 52.dp) {
        SignalRow(
            rule.text("name"),
            listOfNotNull(
                    "Chevauchements répétés".takeIf { overlap },
                    ruleSummary(rule, catalog, zone),
                )
                .joinToString(" · "),
            leading = { AgentAvatar(agentName(agent), agent, 40.dp) },
            subtitleColor =
                if (overlap || ruleNeedsCare(rule)) MaterialTheme.colorScheme.error
                else MaterialTheme.colorScheme.onSurfaceVariant,
            trailing =
                if (canToggleRule(rule)) {
                    {
                        Switch(
                            checked = rule.list("blocks").isEmpty(),
                            onCheckedChange = { toggle() },
                            enabled = !busy,
                            modifier =
                                Modifier.semantics {
                                    contentDescription = "Activer ${rule.text("name")}"
                                },
                        )
                    }
                } else null,
            onClick = open,
        )
    }
}

/** What starts the rule, or what stopped it. */
internal fun ruleSummary(
    rule: JsonObject,
    catalog: HookRuleCatalog?,
    zone: ZoneId = ZoneId.systemDefault(),
): String {
    val stopped = rule.list("blocks").firstOrNull()
    val trigger = rule.obj("trigger")
    return when {
        stopped != null -> ruleBlockTitles[stopped.text("kind")] ?: "Arrêtée"
        trigger.text("type") == "clock" -> recurrence(rule, zone)
        else -> describeTrigger(trigger, catalog).let { "${it.first} · ${it.second}" }
    }
}

internal fun ruleIcon(rule: JsonObject) =
    when {
        rule.list("blocks").isNotEmpty() -> CairnIcons.CirclePause
        rule.obj("trigger").text("type") == "clock" -> CairnIcons.Clock
        else -> CairnIcons.Bolt
    }

/** Whether a switch alone starts or stops the rule for this account. */
internal fun canToggleRule(rule: JsonObject): Boolean {
    val blocks = rule.list("blocks")
    return if (blocks.isEmpty()) rule.allowed("disable")
    else blocks.size == 1 && blocks.first().text("kind") == "disabled" && rule.allowed("enable")
}

/** Stops an active rule, or starts one that was disabled. */
internal suspend fun toggleRule(vm: CairnViewModel, rule: JsonObject): JsonObject {
    val id = rule.text("id")
    val enabled = rule.list("blocks").isNotEmpty()
    val saved: JsonObject =
        vm.api.send(
            "POST",
            "/hook-rules/${segment(id)}/enabled",
            ruleObject("ruleId" to JsonPrimitive(id), "enabled" to JsonPrimitive(enabled)),
        )
    Analytics.track("rule_toggled", mapOf("enabled" to enabled))
    return saved
}

/** A week of the agenda: a dot under each day with a next run. */
@Composable
private fun WeekStrip(
    monday: LocalDate,
    today: LocalDate,
    dates: Set<LocalDate>,
    day: LocalDate?,
    filtered: Boolean,
    reset: () -> Unit,
    move: (Long) -> Unit,
    select: (LocalDate) -> Unit,
) {
    val sunday = monday.plusDays(6)
    val title =
        if (sunday.month == monday.month) calendarMonth.format(monday)
        else "${shortMonth.format(monday)} – ${calendarMonth.format(sunday)}"
    Column(Modifier.widthIn(max = 760.dp).padding(start = 12.dp, end = 12.dp, top = 8.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                title.replaceFirstChar { it.uppercase() },
                Modifier.weight(1f).padding(start = 8.dp),
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
            )
            if (filtered || day != null) TextButton(onClick = reset) { Text("Toutes les dates") }
            IconButton(onClick = { move(-1) }) { Icon(CairnIcons.Left, "Semaine précédente") }
            IconButton(onClick = { move(1) }) { Icon(CairnIcons.Right, "Semaine suivante") }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            repeat(7) { index ->
                val date = monday.plusDays(index.toLong())
                WeekDay(date, date == today, date in dates, day == date, Modifier.weight(1f)) {
                    select(date)
                }
            }
        }
    }
}

@Composable
private fun WeekDay(
    date: LocalDate,
    today: Boolean,
    hasRun: Boolean,
    chosen: Boolean,
    modifier: Modifier,
    select: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val ink =
        when {
            chosen -> colors.onPrimary
            hasRun -> colors.onSurface
            else -> colors.onSurfaceVariant
        }
    Column(
        modifier
            .clip(RoundedCornerShape(18.dp))
            .background(
                when {
                    chosen -> colors.primary
                    today -> colors.surfaceContainerHigh
                    else -> Color.Transparent
                }
            )
            .selectable(chosen, enabled = hasRun, role = Role.Button, onClick = select)
            .semantics {
                contentDescription =
                    calendarDate.format(date) + if (hasRun) "" else ", rien de prévu"
            }
            .padding(vertical = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Text(
            calendarDay.format(date),
            style = MaterialTheme.typography.labelSmall,
            color = ink,
            maxLines = 1,
        )
        Text(
            date.dayOfMonth.toString(),
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.Bold,
            color = ink,
        )
        Box(Modifier.size(5.dp).background(if (hasRun) ink else Color.Transparent, CircleShape))
    }
}
