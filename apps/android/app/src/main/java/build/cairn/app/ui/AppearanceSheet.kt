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
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp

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
                Modifier.fillMaxWidth().height(IntrinsicSize.Max).selectableGroup(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                listOf("system" to "Système", "light" to "Clair", "dark" to "Sombre").forEach {
                    (key, label) ->
                    val selected = currentTheme == key
                    ThemePreviewOption(
                        key = key,
                        label = label,
                        selected = selected,
                        modifier = Modifier.weight(1f).fillMaxHeight(),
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
                textAlign = TextAlign.Center,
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
