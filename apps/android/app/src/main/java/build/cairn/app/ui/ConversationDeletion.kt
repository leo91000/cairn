package build.cairn.app.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.*
import build.cairn.contracts.ConfirmChatInput
import build.cairn.contracts.deleteChat
import kotlin.math.roundToInt
import kotlinx.coroutines.launch

/** The app-wide snackbar, so screens can show feedback without owning a Scaffold. */
internal val LocalSnackbar = staticCompositionLocalOf<SnackbarHostState?> { null }

/**
 * Conversations hidden while their deletion is pending or done, and the action that deletes one.
 */
internal class ConversationDeletion(val hidden: Set<String>, val delete: (String) -> Unit)

/** Confirms permanent deletion before hiding the row; there is no undo window. */
@Composable
internal fun rememberConversationDeletion(
    vm: CairnViewModel,
    snackbar: SnackbarHostState? = LocalSnackbar.current,
): ConversationDeletion {
    var hidden by remember { mutableStateOf(setOf<String>()) }
    var confirming by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    confirming?.let { id ->
        val state by vm.state.collectAsStateWithLifecycle()
        Confirm(
            "Supprimer définitivement ?",
            "La conversation, ses messages et ses fichiers de travail seront supprimés sans possibilité de récupération. Le travail sera arrêté, les envois annulés et les liens publics révoqués immédiatement.",
            state.busy,
            state.error,
            { confirming = null },
        ) {
            vm.perform {
                api.deleteChat(ConfirmChatInput(chatId = id, confirm = true))
                Analytics.track("conversation_deleted")
                // Only this conversation's saved copy goes; the others remain valid.
                historyCache.forget(historyCache.key(api.cacheScope, api.csrf, savedChatPath(id)))
                discardDeletedChatDraft(id)
                hidden = hidden + id
                confirming = null
                if (snackbar != null)
                    scope.launch {
                        snackbar.currentSnackbarData?.dismiss()
                        snackbar.showSnackbar(
                            "Conversation supprimée",
                            duration = SnackbarDuration.Short,
                        )
                    }
            }
        }
    }
    return ConversationDeletion(hidden) { confirming = it }
}

private const val COMMIT_FRACTION = 0.4f

/**
 * Gmail-style swipe to delete: the row follows the finger over a red backdrop, springs back if
 * released early, and slides out once past the threshold or flung.
 */
@Composable
internal fun SwipeToDeleteRow(
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    /** Without it, only the row's accessibility action deletes. */
    swipes: Boolean = true,
    onDelete: () -> Unit,
    content: @Composable (Modifier) -> Unit,
) {
    val haptics = LocalHapticFeedback.current
    val fling = with(LocalDensity.current) { 900.dp.toPx() }
    val colors = MaterialTheme.colorScheme
    var width by remember { mutableIntStateOf(0) }
    var offset by remember { mutableFloatStateOf(0f) }
    fun armed() = width > 0 && offset <= -width * COMMIT_FRACTION
    val armed = armed()
    LaunchedEffect(armed) {
        if (armed) haptics.performHapticFeedback(HapticFeedbackType.GestureThresholdActivate)
    }
    val backdrop by
        animateColorAsState(
            if (armed) colors.error else colors.errorContainer,
            label = "delete-backdrop",
        )
    val iconScale by
        animateFloatAsState(
            if (armed) 1.25f else 0.85f,
            spring(Spring.DampingRatioMediumBouncy),
            label = "delete-icon",
        )
    Box(
        modifier
            .fillMaxWidth()
            .onSizeChanged { width = it.width }
            .clip(RoundedCornerShape(16.dp))
            .semantics {
                if (enabled)
                    customActions =
                        listOf(
                            CustomAccessibilityAction("Supprimer") {
                                onDelete()
                                true
                            }
                        )
            }
    ) {
        if (offset < 0f)
            Box(
                Modifier.matchParentSize().background(backdrop).padding(end = 28.dp),
                contentAlignment = Alignment.CenterEnd,
            ) {
                Icon(
                    Icons.Default.Delete,
                    null,
                    Modifier.scale(iconScale),
                    tint = if (armed) colors.onError else colors.onErrorContainer,
                )
            }
        content(
            Modifier.offset { IntOffset(offset.roundToInt(), 0) }
                .then(
                    if (offset < 0f) Modifier.background(colors.surfaceContainerHigh) else Modifier
                )
                .draggable(
                    state =
                        rememberDraggableState {
                            offset = (offset + it).coerceIn(-width.toFloat(), 0f)
                        },
                    orientation = Orientation.Horizontal,
                    enabled = enabled && swipes,
                    onDragStopped = { velocity ->
                        val commit = armed() || (velocity < -fling && offset < -width * 0.1f)
                        animate(
                            offset,
                            if (commit) -width.toFloat() else 0f,
                            velocity,
                            if (commit) tween(160)
                            else spring(Spring.DampingRatioMediumBouncy, Spring.StiffnessMedium),
                        ) { value, _ ->
                            offset = value
                        }
                        if (commit) {
                            offset = 0f
                            onDelete()
                        }
                    },
                )
        )
    }
}

/**
 * A swipe only reveals the explicit action; swiping right closes it. Used where removal must stay
 * deliberate.
 */
@Composable
internal fun SwipeToRevealRow(
    enabled: Boolean = true,
    label: String,
    onDelete: () -> Unit,
    content: @Composable (Modifier) -> Unit,
) {
    var revealed by remember { mutableStateOf(false) }
    var drag by remember { mutableFloatStateOf(0f) }
    val distance = with(LocalDensity.current) { 104.dp.roundToPx() }
    val threshold = with(LocalDensity.current) { 32.dp.toPx() }
    Box(Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp))) {
        if (revealed && enabled)
            TextButton(
                onClick = onDelete,
                modifier = Modifier.align(Alignment.CenterEnd).width(104.dp),
            ) {
                Text(label, color = MaterialTheme.colorScheme.error)
            }
        content(
            Modifier.offset { IntOffset(if (revealed && enabled) -distance else 0, 0) }
                .draggable(
                    state = rememberDraggableState { drag += it },
                    orientation = Orientation.Horizontal,
                    enabled = enabled,
                    onDragStarted = { drag = 0f },
                    onDragStopped = {
                        if (drag < -threshold) revealed = true
                        else if (drag > threshold) revealed = false
                    },
                )
        )
    }
}
