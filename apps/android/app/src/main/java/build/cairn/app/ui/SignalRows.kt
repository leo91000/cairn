package build.cairn.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/*
 * The lists of the workspace: rows laid on the background like the Fil's, under a section title,
 * with a segmented control where one page holds several of them.
 */

private const val MIN_TAB_TEXT = 0.5f

internal data class SignalTab<T>(val value: T, val label: String, val count: String? = null)

@Composable
internal fun <T> SignalTabs(
    tabs: List<SignalTab<T>>,
    selected: T,
    modifier: Modifier = Modifier,
    select: (T) -> Unit,
) {
    val style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold)
    BoxWithConstraints(modifier) {
        // The tabs share one line: their names shrink rather than break inside a word.
        val room = maxWidth / tabs.size - 11.dp
        val shrink = (room / widestLine(tabs.map { it.label }, style)).coerceIn(MIN_TAB_TEXT, 1f)
        SignalTabRow(
            tabs,
            selected,
            style.copy(
                fontSize = style.fontSize * shrink,
                lineHeight = style.lineHeight * shrink,
            ),
            select,
        )
    }
}

/** The width of the longest of [texts] on one line. */
@Composable
private fun widestLine(texts: List<String>, style: TextStyle): Dp {
    val measurer = rememberTextMeasurer()
    val widest = texts.maxOf {
        measurer.measure(it, style, softWrap = false, maxLines = 1).size.width
    }
    return with(LocalDensity.current) { widest.toDp() }.coerceAtLeast(1.dp)
}

@Composable
private fun <T> SignalTabRow(
    tabs: List<SignalTab<T>>,
    selected: T,
    style: TextStyle,
    select: (T) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.surfaceContainerHigh, RoundedCornerShape(26.dp))
            .padding(4.dp)
            .height(IntrinsicSize.Min)
            .selectableGroup()
    ) {
        tabs.forEach { tab ->
            val chosen = tab.value == selected
            Box(
                Modifier.weight(1f)
                    .fillMaxHeight()
                    .then(
                        if (chosen) Modifier.shadow(1.dp, RoundedCornerShape(22.dp)) else Modifier
                    )
                    .clip(RoundedCornerShape(22.dp))
                    .background(
                        if (chosen) MaterialTheme.colorScheme.surface else Color.Transparent
                    )
                    .selectable(chosen, role = Role.Tab) { select(tab.value) }
                    .heightIn(min = 48.dp)
                    .padding(horizontal = 4.dp, vertical = 6.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    listOfNotNull(tab.label, tab.count).joinToString(" "),
                    style = style,
                    color =
                        if (chosen) MaterialTheme.colorScheme.onSurface
                        else MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
internal fun SignalSection(
    title: String,
    count: Int? = null,
    modifier: Modifier = Modifier,
    /** What the section offers beside its name. */
    action: String? = null,
    help: String? = null,
    onAction: () -> Unit = {},
) {
    Row(
        modifier.fillMaxWidth().padding(top = 16.dp).heightIn(min = 48.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        Explained(title, help, Modifier.weight(1f)) {
            Row(
                Modifier.weight(1f, fill = false).semantics(mergeDescendants = true) { heading() },
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(7.dp),
            ) {
                Text(title, style = MaterialTheme.typography.titleMedium)
                if (count != null)
                    Text(
                        count.toString(),
                        style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
            }
        }
        if (action != null)
            androidx.compose.material3.TextButton(onClick = onAction) {
                Text(action, fontWeight = FontWeight.SemiBold)
            }
    }
}

/** The tinted square that carries a row's icon. */
@Composable
internal fun RowMark(
    icon: ImageVector,
    tint: Color = MaterialTheme.colorScheme.onSurface,
    background: Color = MaterialTheme.colorScheme.surfaceContainerHigh,
) {
    Box(
        Modifier.size(40.dp).background(background, RoundedCornerShape(12.dp)),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, null, Modifier.size(20.dp), tint = tint)
    }
}

/**
 * One line of a list: a mark, a title, what it holds, and where it leads. [onClick] opens it; a row
 * that toggles or holds its own control passes its interaction in [modifier] or [trailing].
 */
@Composable
internal fun SignalRow(
    title: String,
    subtitle: String? = null,
    modifier: Modifier = Modifier,
    leading: @Composable (() -> Unit)? = null,
    subtitleColor: Color = MaterialTheme.colorScheme.onSurfaceVariant,
    trailing: @Composable (() -> Unit)? = null,
    enabled: Boolean = true,
    onClick: (() -> Unit)? = null,
) {
    Row(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .then(
                if (onClick != null)
                    Modifier.clickable(enabled, role = Role.Button, onClick = onClick)
                else Modifier
            )
            .then(if (enabled) Modifier else Modifier.alpha(0.5f))
            .then(modifier)
            .heightIn(min = 60.dp)
            .padding(vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        leading?.invoke()
        Column(Modifier.weight(1f)) {
            Text(
                title,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (!subtitle.isNullOrBlank())
                Text(
                    subtitle,
                    Modifier.padding(top = 1.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = subtitleColor,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
        }
        if (trailing != null) trailing()
        else if (onClick != null)
            Icon(
                CairnIcons.Right,
                null,
                Modifier.size(18.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
    }
}

/** The line between two rows, clear of their marks. */
@Composable
internal fun RowDivider(start: Dp = 52.dp) {
    HorizontalDivider(
        Modifier.padding(start = start),
        color = MaterialTheme.colorScheme.outlineVariant,
    )
}

internal class SignalTile(
    val label: String,
    val icon: ImageVector,
    val enabled: Boolean,
    val danger: Boolean,
    val onClick: () -> Unit,
)

internal fun MutableList<SignalTile>.addTile(
    label: String,
    icon: ImageVector,
    enabled: Boolean = true,
    danger: Boolean = false,
    onClick: () -> Unit,
) {
    add(SignalTile(label, icon, enabled, danger, onClick))
}

/** Square shortcuts side by side, two by two when their names need the width. */
@Composable
internal fun SignalTiles(tiles: List<SignalTile>) {
    if (tiles.isEmpty()) return
    val style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.SemiBold)
    BoxWithConstraints {
        val room = (maxWidth - 8.dp * (tiles.size - 1)) / tiles.size - 5.dp
        val columns = if (widestLine(tiles.map { it.label }, style) > room) 2 else tiles.size
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            tiles.chunked(columns).forEach { row ->
                Row(
                    Modifier.fillMaxWidth().height(IntrinsicSize.Min),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    row.forEach { SignalTileButton(it) }
                }
            }
        }
    }
}

@Composable
private fun RowScope.SignalTileButton(tile: SignalTile) {
    val tint =
        if (tile.danger) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface
    val color = if (tile.enabled) tint else tint.copy(alpha = .4f)
    androidx.compose.material3.Surface(
        onClick = tile.onClick,
        enabled = tile.enabled,
        modifier =
            Modifier.weight(1f).fillMaxHeight().semantics(mergeDescendants = true) {
                contentDescription = tile.label
            },
        shape = RoundedCornerShape(18.dp),
        color = MaterialTheme.colorScheme.surface,
        border =
            androidx.compose.foundation.BorderStroke(
                1.dp,
                MaterialTheme.colorScheme.outlineVariant,
            ),
    ) {
        Column(
            Modifier.heightIn(min = 68.dp).padding(horizontal = 2.dp, vertical = 10.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterVertically),
        ) {
            Icon(tile.icon, null, Modifier.size(20.dp), tint = color)
            Text(
                tile.label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = color,
                textAlign = TextAlign.Center,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}
