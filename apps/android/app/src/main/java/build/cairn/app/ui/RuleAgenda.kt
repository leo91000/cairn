package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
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

private val calendarDay = DateTimeFormatter.ofPattern("EEE", Locale.FRENCH)
private val calendarMonth = DateTimeFormatter.ofPattern("MMMM yyyy", Locale.FRENCH)
private val calendarDate = DateTimeFormatter.ofPattern("EEEE d MMMM yyyy", Locale.FRENCH)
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

@Composable
internal fun RuleAgenda(
    modifier: Modifier,
    rules: List<JsonObject>,
    catalog: HookRuleCatalog?,
    selected: String,
    busy: Boolean,
    open: (String) -> Unit,
    toggle: (JsonObject) -> Unit,
    empty: @Composable () -> Unit,
) {
    val zone = ZoneId.systemDefault()
    val (active, stopped) = rules.partition { it.list("blocks").isEmpty() }
    val (clocks, events) = active.partition { it.obj("trigger").text("type") == "clock" }
    val upcoming =
        remember(clocks, zone) {
            clocks
                .mapNotNull { rule ->
                    rule.nextRun()?.let { rule to Instant.ofEpochMilli(it).atZone(zone) }
                }
                .sortedBy { it.second }
        }
    val dates = upcoming.map { it.second.toLocalDate() }.toSet()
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
    val visible = upcoming.filter { (_, date) ->
        val local = date.toLocalDate()
        when {
            day != null -> local == day
            week != null -> local.with(TemporalAdjusters.previousOrSame(DayOfWeek.MONDAY)) == week
            else -> true
        }
    }

    LazyColumn(
        modifier,
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = 24.dp),
    ) {
        if (rules.isEmpty()) item { empty() }
        if (monday != null && upcoming.isNotEmpty()) {
            item {
                WeekStrip(
                    monday,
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
                AgendaHeading("À venir", visible.size, zone.id)
                if (visible.isEmpty())
                    Text("Aucune prochaine exécution cette semaine.", Modifier.padding(12.dp))
            }
            items(visible, key = { it.first.text("id") }) { (rule, time) ->
                val id = rule.text("id")
                Row(
                    Modifier.fillMaxWidth().height(IntrinsicSize.Min),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(
                        Modifier.width(40.dp).clearAndSetSemantics {
                            contentDescription = calendarDate.format(time)
                        },
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Text(calendarDay.format(time), style = MaterialTheme.typography.labelSmall)
                        Text(
                            time.dayOfMonth.toString(),
                            style = MaterialTheme.typography.titleLarge,
                            fontWeight = FontWeight.Bold,
                        )
                        Text(shortMonth.format(time), style = MaterialTheme.typography.labelSmall)
                    }
                    Box(
                        Modifier.width(20.dp).fillMaxHeight(),
                        contentAlignment = Alignment.Center,
                    ) {
                        Box(
                            Modifier.width(1.dp)
                                .fillMaxHeight()
                                .background(MaterialTheme.colorScheme.outlineVariant)
                        )
                        Box(
                            Modifier.size(8.dp)
                                .background(MaterialTheme.colorScheme.primary, CircleShape)
                        )
                    }
                    Surface(
                        onClick = { open(id) },
                        modifier = Modifier.weight(1f).padding(vertical = 5.dp),
                        shape = RoundedCornerShape(16.dp),
                        color =
                            if (selected == id) MaterialTheme.colorScheme.secondaryContainer
                            else MaterialTheme.colorScheme.surfaceContainerLow,
                    ) {
                        Row(
                            Modifier.padding(14.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            RuleText(rule, recurrence(rule, zone), Modifier.weight(1f))
                            Text(
                                calendarTime.format(time),
                                style = MaterialTheme.typography.titleSmall,
                                color = MaterialTheme.colorScheme.primary,
                            )
                        }
                    }
                }
            }
        }
        listOf(
                "Sans prochaine exécution" to clocks.filter { it.nextRun() == null },
                "Sur événement" to events,
                "Arrêtées" to stopped,
            )
            .forEach { (title, entries) ->
                if (entries.isNotEmpty()) {
                    item { AgendaHeading(title, entries.size) }
                    itemsIndexed(entries, key = { _, rule -> rule.text("id") }) { index, rule ->
                        val id = rule.text("id")
                        val top = if (index == 0) 18.dp else 0.dp
                        val bottom = if (index == entries.lastIndex) 18.dp else 0.dp
                        Surface(
                            shape = RoundedCornerShape(top, top, bottom, bottom),
                            color =
                                if (selected == id) MaterialTheme.colorScheme.secondaryContainer
                                else MaterialTheme.colorScheme.surfaceContainerLow,
                        ) {
                            Column {
                                if (index != 0)
                                    HorizontalDivider(Modifier.padding(start = 56.dp, end = 14.dp))
                                EventRow(rule, catalog, zone, busy, { open(id) }, { toggle(rule) })
                            }
                        }
                    }
                }
            }
    }
}

@Composable
private fun AgendaHeading(title: String, count: Int, zone: String? = null) {
    Row(
        Modifier.fillMaxWidth().padding(start = 3.dp, top = 18.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(title, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
        Surface(
            shape = RoundedCornerShape(6.dp),
            color = MaterialTheme.colorScheme.surfaceContainerHigh,
        ) {
            Text(
                count.toString(),
                Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                style = MaterialTheme.typography.labelSmall,
            )
        }
        if (zone != null) {
            Spacer(Modifier.weight(1f))
            Text(
                zone,
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun RuleText(
    rule: JsonObject,
    subtitle: String,
    modifier: Modifier,
    warning: Boolean = false,
) {
    Column(modifier, verticalArrangement = Arrangement.spacedBy(3.dp)) {
        Text(
            rule.text("name"),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
        )
        if (rule.obj("repeatedOverlap") != null)
            Text(
                "Chevauchements répétés",
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.error,
            )
        Text(
            subtitle,
            style = MaterialTheme.typography.bodySmall,
            color =
                if (warning) MaterialTheme.colorScheme.error
                else MaterialTheme.colorScheme.onSurfaceVariant,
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

@Composable
private fun EventRow(
    rule: JsonObject,
    catalog: HookRuleCatalog?,
    zone: ZoneId,
    busy: Boolean,
    open: () -> Unit,
    toggle: () -> Unit,
) {
    val blocks = rule.list("blocks")
    Row(
        Modifier.fillMaxWidth()
            .clickable(onClick = open)
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Surface(
            shape = RoundedCornerShape(12.dp),
            color = MaterialTheme.colorScheme.secondaryContainer,
        ) {
            Icon(
                ruleIcon(rule),
                null,
                Modifier.padding(9.dp).size(18.dp),
            )
        }
        RuleText(
            rule,
            ruleSummary(rule, catalog, zone),
            Modifier.weight(1f),
            blocks.isNotEmpty() && blocks.first().text("kind") != "disabled",
        )
        if (canToggleRule(rule))
            Switch(
                checked = blocks.isEmpty(),
                onCheckedChange = { toggle() },
                enabled = !busy,
                modifier =
                    Modifier.semantics { contentDescription = "Activer ${rule.text("name")}" },
            )
        else Icon(CairnIcons.Right, null, Modifier.size(18.dp))
    }
}

@Composable
private fun WeekStrip(
    monday: LocalDate,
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
    Surface(
        shape = RoundedCornerShape(20.dp),
        color = MaterialTheme.colorScheme.secondaryContainer,
        modifier = Modifier.fillMaxWidth().padding(top = 12.dp),
    ) {
        Column(Modifier.padding(start = 10.dp, end = 10.dp, bottom = 12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    title.replaceFirstChar { it.uppercase() },
                    Modifier.weight(1f).padding(start = 6.dp),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Bold,
                )
                IconButton(onClick = { move(-1) }) { Icon(CairnIcons.Left, "Semaine précédente") }
                IconButton(onClick = { move(1) }) { Icon(CairnIcons.Right, "Semaine suivante") }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                repeat(7) { index ->
                    val date = monday.plusDays(index.toLong())
                    val hasRun = date in dates
                    val selectedDate = day == date
                    val colors = MaterialTheme.colorScheme
                    val ink =
                        when {
                            selectedDate -> colors.onPrimary
                            hasRun -> colors.onSurface
                            else -> colors.onSecondaryContainer
                        }
                    Column(
                        Modifier.weight(1f)
                            .clip(RoundedCornerShape(12.dp))
                            .background(
                                when {
                                    selectedDate -> colors.primary
                                    hasRun -> colors.surface
                                    else -> androidx.compose.ui.graphics.Color.Transparent
                                }
                            )
                            .clickable(enabled = hasRun) { select(date) }
                            .semantics {
                                contentDescription = calendarDate.format(date)
                                selected = selectedDate
                            }
                            .padding(vertical = 7.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(3.dp),
                    ) {
                        Text(
                            calendarDay.format(date).removeSuffix("."),
                            style = MaterialTheme.typography.labelSmall,
                            color = ink,
                        )
                        Text(
                            date.dayOfMonth.toString(),
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.Bold,
                            color = ink,
                        )
                        Box(
                            Modifier.size(5.dp)
                                .background(
                                    if (hasRun) ink
                                    else androidx.compose.ui.graphics.Color.Transparent,
                                    CircleShape,
                                )
                        )
                    }
                }
            }
            if (filtered || day != null)
                TextButton(
                    onClick = reset,
                    modifier = Modifier.align(Alignment.CenterHorizontally),
                ) {
                    Text("Toutes les dates")
                }
        }
    }
}
