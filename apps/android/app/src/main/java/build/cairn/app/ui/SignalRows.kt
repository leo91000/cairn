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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

/*
 * The lists of the workspace: rows laid on the background like the Fil's, under a section title,
 * with a segmented control where one page holds several of them.
 */

internal data class SignalTab<T>(val value: T, val label: String, val count: String? = null)

@Composable
internal fun <T> SignalTabs(
    tabs: List<SignalTab<T>>,
    selected: T,
    modifier: Modifier = Modifier,
    select: (T) -> Unit,
) {
    Row(
        modifier
            .fillMaxWidth()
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
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = FontWeight.SemiBold,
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
    action: @Composable () -> Unit = {},
) {
    Row(
        modifier.fillMaxWidth().padding(top = 16.dp).heightIn(min = 44.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp),
    ) {
        Row(
            Modifier.weight(1f).semantics(mergeDescendants = true) { heading() },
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
        action()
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
    titleColor: Color = MaterialTheme.colorScheme.onSurface,
    subtitleLines: Int = 2,
    trailing: @Composable (() -> Unit)? = null,
    onClick: (() -> Unit)? = null,
) {
    Row(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(14.dp))
            .then(
                if (onClick != null) Modifier.clickable(role = Role.Button, onClick = onClick)
                else Modifier
            )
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
                color = titleColor,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (!subtitle.isNullOrBlank())
                Text(
                    subtitle,
                    Modifier.padding(top = 1.dp),
                    style = MaterialTheme.typography.bodySmall,
                    color = subtitleColor,
                    maxLines = subtitleLines,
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
internal fun RowDivider(start: androidx.compose.ui.unit.Dp = 52.dp) {
    HorizontalDivider(
        Modifier.padding(start = start),
        color = MaterialTheme.colorScheme.outlineVariant,
    )
}

/** A square shortcut: an icon above its name. */
@Composable
internal fun RowScope.SignalTile(
    label: String,
    icon: ImageVector,
    enabled: Boolean = true,
    tint: Color = MaterialTheme.colorScheme.onSurface,
    onClick: () -> Unit,
) {
    val color = if (enabled) tint else tint.copy(alpha = .4f)
    androidx.compose.material3.Surface(
        onClick = onClick,
        enabled = enabled,
        modifier =
            Modifier.weight(1f).fillMaxHeight().semantics(mergeDescendants = true) {
                contentDescription = label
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
            Icon(icon, null, Modifier.size(20.dp), tint = color)
            Text(
                label,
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
