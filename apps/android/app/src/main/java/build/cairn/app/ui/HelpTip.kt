package build.cairn.app.ui

import android.os.SystemClock
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TooltipAnchorPosition
import androidx.compose.material3.TooltipDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import kotlin.math.abs

/** How far apart a press and the closing it causes may be reported, in either order. */
private const val SAME_PRESS_MS = 400L

/** How screen readers and tests name the "i" of [about]. */
internal fun helpLabel(about: String) = "À propos : $about"

/**
 * The longer explanation of a setting, behind a small "i" that a press opens and a press elsewhere
 * closes. What a person must know before acting (losses, costs, access) stays written on the page.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun HelpTip(about: String, text: String, modifier: Modifier = Modifier) {
    var open by remember { mutableStateOf(false) }
    // A press on the "i" of an open explanation closes it first, as any press outside does.
    // Its release must not open it again, however long the press lasts.
    var closedAt by remember { mutableStateOf<Long?>(null) }
    var pressedAt by remember { mutableStateOf<Long?>(null) }
    val closedByPress = {
        val pressed = pressedAt
        val closed = closedAt
        pressed != null && closed != null && abs(pressed - closed) < SAME_PRESS_MS
    }

    BackHandler(open) { open = false }

    Box(modifier) {
        IconButton(
            onClick = {
                open = !open && !closedByPress()
                pressedAt = null
                closedAt = null
            },
            Modifier.pointerInput(Unit) {
                awaitEachGesture {
                    awaitFirstDown(false, PointerEventPass.Initial)
                    pressedAt = SystemClock.uptimeMillis()
                }
            },
        ) {
            Icon(
                CairnIcons.Info,
                helpLabel(about),
                Modifier.size(18.dp),
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }

        // Not a TooltipBox: those hide one another, and a sheet's handle shows its own when
        // focused.
        // Not focusable: a field being written keeps its focus and its keyboard.
        if (open)
            Popup(
                TooltipDefaults.rememberTooltipPositionProvider(TooltipAnchorPosition.Below),
                onDismissRequest = {
                    closedAt = SystemClock.uptimeMillis()
                    open = false
                },
            ) {
                Surface(
                    Modifier.semantics { liveRegion = LiveRegionMode.Assertive },
                    shape = MaterialTheme.shapes.medium,
                    color = MaterialTheme.colorScheme.surfaceContainerHigh,
                    shadowElevation = 3.dp,
                ) {
                    Text(
                        text,
                        Modifier.widthIn(max = 320.dp)
                            .heightIn(max = 320.dp)
                            .verticalScroll(rememberScrollState())
                            .padding(horizontal = 16.dp, vertical = 12.dp),
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
            }
    }
}

/** [content], then the "i" that explains it when there is a [help]. */
@Composable
internal fun Explained(
    about: String,
    help: String?,
    modifier: Modifier = Modifier,
    content: @Composable RowScope.() -> Unit,
) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically) {
        content()
        if (help != null) HelpTip(about, help)
    }
}
