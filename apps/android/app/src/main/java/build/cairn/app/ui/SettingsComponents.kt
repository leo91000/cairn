@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package build.cairn.app.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

/** Position of an item inside a segmented Material 3 Expressive settings group. */
internal enum class SettingsRowPosition {
    SINGLE,
    FIRST,
    MIDDLE,
    LAST,
}

/** Semantic accent tone for settings icon badges and status pills. */
internal enum class SettingsTone {
    PRIMARY,
    SUCCESS,
    WARNING,
    ATTENTION,
    ANSWER,
    NEUTRAL,
}

internal fun settingsRowShape(position: SettingsRowPosition): Shape {
    val outer = 22.dp
    val inner = 6.dp
    return when (position) {
        SettingsRowPosition.SINGLE -> RoundedCornerShape(outer)
        SettingsRowPosition.FIRST ->
            RoundedCornerShape(
                topStart = outer,
                topEnd = outer,
                bottomStart = inner,
                bottomEnd = inner,
            )
        SettingsRowPosition.MIDDLE -> RoundedCornerShape(inner)
        SettingsRowPosition.LAST ->
            RoundedCornerShape(
                topStart = inner,
                topEnd = inner,
                bottomStart = outer,
                bottomEnd = outer,
            )
    }
}

@Composable
internal fun settingsToneContainer(tone: SettingsTone): Color =
    when (tone) {
        SettingsTone.PRIMARY -> MaterialTheme.colorScheme.primaryContainer
        SettingsTone.SUCCESS -> signal.successSoft
        SettingsTone.WARNING -> signal.warningSoft
        SettingsTone.ATTENTION -> signal.attentionSoft
        SettingsTone.ANSWER -> signal.answerSoft
        SettingsTone.NEUTRAL -> MaterialTheme.colorScheme.surfaceVariant
    }

@Composable
internal fun settingsToneContent(tone: SettingsTone): Color =
    when (tone) {
        SettingsTone.PRIMARY -> MaterialTheme.colorScheme.onPrimaryContainer
        SettingsTone.SUCCESS -> signal.success
        SettingsTone.WARNING -> signal.warning
        SettingsTone.ATTENTION -> signal.attention
        SettingsTone.ANSWER -> signal.answer
        SettingsTone.NEUTRAL -> MaterialTheme.colorScheme.onSurface
    }

/** Material 3 Expressive settings section with primary-tinted label and segmented rows. */
@Composable
internal fun SettingsSection(
    title: String,
    modifier: Modifier = Modifier,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(modifier.fillMaxWidth()) {
        Text(
            title,
            modifier =
                Modifier.padding(start = 12.dp, end = 12.dp, bottom = 8.dp).semantics { heading() },
            style = MaterialTheme.typography.labelLarge,
            fontWeight = FontWeight.Bold,
            color = MaterialTheme.colorScheme.primary,
        )
        Column(verticalArrangement = Arrangement.spacedBy(2.5.dp), content = content)
    }
}

/** Tonal 40 dp squircle icon container for settings rows. */
@Composable
internal fun SettingsIconBadge(
    icon: ImageVector,
    tone: SettingsTone,
    modifier: Modifier = Modifier,
) {
    Box(
        modifier
            .size(40.dp)
            .clip(RoundedCornerShape(14.dp))
            .background(settingsToneContainer(tone)),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, null, Modifier.size(20.dp), tint = settingsToneContent(tone))
    }
}

/** Calm status pill with AA contrast on its tonal container. */
@Composable
internal fun SettingsStatusPill(
    label: String,
    tone: SettingsTone,
    modifier: Modifier = Modifier,
    dot: Boolean = false,
) {
    val contentColor = settingsToneContent(tone)
    Row(
        modifier
            .clip(CircleShape)
            .background(settingsToneContainer(tone))
            .padding(horizontal = 9.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        if (dot) {
            Box(Modifier.size(6.dp).background(contentColor, CircleShape))
        }
        Text(
            label,
            style = MaterialTheme.typography.labelMedium,
            fontWeight = FontWeight.SemiBold,
            color = contentColor,
            maxLines = 1,
        )
    }
}

/** Segmented Material 3 Expressive settings row with optional footer and trailing control. */
@Composable
internal fun SettingsRow(
    title: String,
    icon: ImageVector,
    tone: SettingsTone,
    position: SettingsRowPosition,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    subtitleColor: Color = MaterialTheme.colorScheme.onSurfaceVariant,
    showChevron: Boolean = true,
    trailing: (@Composable RowScope.() -> Unit)? = null,
    indentFooter: Boolean = false,
    footer: (@Composable ColumnScope.() -> Unit)? = null,
    onClick: (() -> Unit)? = null,
) {
    val shape = settingsRowShape(position)
    val rowContent: @Composable () -> Unit = {
        Column(
            Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 13.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                Modifier.fillMaxWidth().heightIn(min = 38.dp),
                horizontalArrangement = Arrangement.spacedBy(14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SettingsIconBadge(icon, tone)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        title,
                        style = MaterialTheme.typography.titleMedium,
                        color = MaterialTheme.colorScheme.onSurface,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (!subtitle.isNullOrBlank()) {
                        Text(
                            subtitle,
                            style = MaterialTheme.typography.bodySmall,
                            color = subtitleColor,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                if (trailing != null || showChevron) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        trailing?.invoke(this)
                        if (showChevron) {
                            Icon(
                                CairnIcons.Right,
                                null,
                                Modifier.size(18.dp),
                                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
            if (footer != null) {
                Column(
                    if (indentFooter) Modifier.padding(start = 54.dp) else Modifier.fillMaxWidth(),
                    content = footer,
                )
            }
        }
    }

    if (onClick != null) {
        Surface(
            onClick = onClick,
            modifier = modifier.fillMaxWidth(),
            shape = shape,
            color = MaterialTheme.colorScheme.surface,
        ) {
            rowContent()
        }
    } else {
        Surface(
            modifier = modifier.fillMaxWidth(),
            shape = shape,
            color = MaterialTheme.colorScheme.surface,
        ) {
            rowContent()
        }
    }
}

internal fun themeLabel(preference: String): String =
    when (preference) {
        "light" -> "Clair"
        "dark" -> "Sombre"
        else -> "Système"
    }

/** Native Material 3 modal sheet for switching Light / Dark / System theme in place. */
@Composable
internal fun AppearanceBottomSheet(
    currentTheme: String,
    onSelect: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = MaterialTheme.colorScheme.surface,
    ) {
        Column(
            Modifier.fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .navigationBarsPadding()
                .padding(horizontal = 20.dp)
                .padding(bottom = 24.dp)
                .testTag("appearance-sheet"),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text(
                "Apparence",
                style = MaterialTheme.typography.titleLarge,
                modifier = Modifier.semantics { heading() },
            )
            Text(
                "Choisissez le thème de Cairn sur cet appareil.",
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Spacer(Modifier.height(10.dp))
            Row(
                Modifier.fillMaxWidth().selectableGroup(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                listOf("system" to "Système", "light" to "Clair", "dark" to "Sombre").forEach {
                    (key, label) ->
                    val selected = currentTheme == key
                    ThemePreviewOption(
                        key = key,
                        label = label,
                        selected = selected,
                        modifier = Modifier.weight(1f),
                        onClick = { onSelect(key) },
                    )
                }
            }
        }
    }
}

@Composable
private fun ThemePreviewOption(
    key: String,
    label: String,
    selected: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val container =
        if (selected) MaterialTheme.colorScheme.primaryContainer
        else MaterialTheme.colorScheme.surfaceVariant
    val border =
        if (selected) BorderStroke(2.dp, MaterialTheme.colorScheme.primary)
        else BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant)
    Surface(
        modifier =
            modifier
                .clip(RoundedCornerShape(20.dp))
                .selectable(selected = selected, role = Role.RadioButton, onClick = onClick)
                .testTag("theme-option-$key"),
        shape = RoundedCornerShape(20.dp),
        color = container,
        border = border,
    ) {
        Column(
            Modifier.padding(horizontal = 8.dp, vertical = 12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            ThemeMiniPhone(key)
            Text(
                label,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = if (selected) FontWeight.Bold else FontWeight.SemiBold,
                color =
                    if (selected) MaterialTheme.colorScheme.onPrimaryContainer
                    else MaterialTheme.colorScheme.onSurface,
            )
        }
    }
}

@Composable
private fun ThemeMiniPhone(mode: String) {
    val lightBg = CairnLightColors.background
    val lightCard = CairnLightColors.surface
    val lightAccent = CairnLightColors.primary
    val darkBg = CairnDarkColors.background
    val darkCard = CairnDarkColors.surfaceVariant
    val darkAccent = CairnDarkColors.primary
    val strokeColor = MaterialTheme.colorScheme.outlineVariant
    Box(
        Modifier.size(width = 66.dp, height = 84.dp)
            .clip(RoundedCornerShape(12.dp))
            .border(1.dp, strokeColor, RoundedCornerShape(12.dp))
    ) {
        if (mode == "system") {
            Canvas(Modifier.fillMaxSize()) {
                drawRect(color = lightBg)
                val darkHalf =
                    Path().apply {
                        moveTo(size.width, 0f)
                        lineTo(size.width, size.height)
                        lineTo(0f, size.height)
                        close()
                    }
                drawPath(darkHalf, color = darkBg)
                drawRoundRect(
                    color = lightAccent,
                    topLeft = Offset(size.width * 0.12f, size.height * 0.14f),
                    size = androidx.compose.ui.geometry.Size(size.width * 0.45f, 6.dp.toPx()),
                    cornerRadius = androidx.compose.ui.geometry.CornerRadius(4.dp.toPx()),
                )
            }
        } else {
            val bg = if (mode == "light") lightBg else darkBg
            val card = if (mode == "light") lightCard else darkCard
            val accent = if (mode == "light") lightAccent else darkAccent
            Column(
                Modifier.fillMaxSize().background(bg).padding(7.dp),
                verticalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                Box(Modifier.fillMaxWidth(0.55f).height(6.dp).clip(CircleShape).background(accent))
                Box(
                    Modifier.fillMaxWidth()
                        .height(22.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .background(card)
                )
                Box(
                    Modifier.fillMaxWidth()
                        .height(14.dp)
                        .clip(RoundedCornerShape(6.dp))
                        .background(card)
                )
            }
        }
    }
}
