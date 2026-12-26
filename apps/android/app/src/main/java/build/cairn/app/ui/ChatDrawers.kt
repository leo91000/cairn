package build.cairn.app.ui

import android.os.Build
import android.view.WindowManager.LayoutParams.FLAG_BLUR_BEHIND
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.dismiss as dismissAction
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.launch

private const val BLUR_STEPS = 6

internal class NavigationPull {
    var distance by mutableFloatStateOf(0f)
    // null while the finger is down. Only a completed pull is a saved navigation action.
    var settleOpen by mutableStateOf<Boolean?>(null)
}

/**
 * Whether the finger went down on a running page, which keeps the drags that start there, except
 * from the left edge.
 */
internal class PageTouch {
    var held = false
}

internal val LocalPageTouch = staticCompositionLocalOf { PageTouch() }

/**
 * Keeps the drags of a running page for it. An embedded view only receives a move once the whole
 * conversation has seen it, too late to claim it from [conversationNavigation].
 */
@Composable
internal fun Modifier.keepsItsDrags(): Modifier {
    val touch = LocalPageTouch.current
    return pointerInput(touch) {
        awaitEachGesture {
            awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            touch.held = true
            try {
                do {
                    val event = awaitPointerEvent(PointerEventPass.Final)
                } while (event.changes.any { it.pressed })
            } finally {
                touch.held = false
            }
        }
    }
}

/** A swipe to the right, from almost anywhere in the history, pulls the conversations in. */
@Composable
internal fun Modifier.conversationNavigation(
    onPull: (NavigationPull) -> Unit,
    open: () -> Unit,
    historyBounds: () -> IntRange,
): Modifier {
    val bounds by rememberUpdatedState(historyBounds)
    val startPull by rememberUpdatedState(onPull)
    val openDrawer by rememberUpdatedState(open)
    val page = LocalPageTouch.current
    val edge = with(LocalDensity.current) { 32.dp.toPx() }
    val half = with(LocalDensity.current) { 95.dp.toPx() }
    // Let Android own the entire right edge. Only reserve the middle of the left edge.
    return this.systemGestureExclusion {
            Rect(0f, it.size.height / 2f - half, edge, it.size.height / 2f + half)
        }
        .pointerInput(edge, page) {
            awaitEachGesture {
                val start =
                    awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                if (start.position.y.toInt() !in bounds()) return@awaitEachGesture
                // Dragging a mouse selects text.
                if (start.type == PointerType.Mouse) return@awaitEachGesture

                // Outside the original edge, let horizontal children such as tables claim
                // the drag first. Once claimed, the drawer owns the rest of the gesture.
                val atEdge = start.position.x <= edge
                var pull: NavigationPull? = null
                try {
                    while (true) {
                        val initial = awaitPointerEvent(PointerEventPass.Initial)
                        val event =
                            if (atEdge || pull != null) initial
                            else awaitPointerEvent(PointerEventPass.Main)
                        val move = event.changes.singleOrNull() ?: break
                        if (move.id != start.id || move.isConsumed) break
                        if (page.held && !atEdge && pull == null) break

                        val delta = move.position - start.position
                        if (pull == null) {
                            if (!move.pressed) break
                            if (delta.getDistance() <= viewConfiguration.touchSlop) continue
                            if (delta.x <= abs(delta.y) * 1.3f) break
                            if (delta.x <= viewConfiguration.touchSlop) continue
                            pull = NavigationPull().also(startPull)
                        }

                        move.consume()
                        pull.distance = delta.x.coerceAtLeast(0f)
                        if (!move.pressed) {
                            val commit = pull.distance >= 58.dp.toPx()
                            pull.settleOpen = commit
                            if (commit) openDrawer()
                            break
                        }
                    }
                } finally {
                    if (pull?.settleOpen == null) pull?.settleOpen = false
                }
            }
        }
}

/** A modal window keeps the reader and its draft in place and out of the focus order. */
@Composable
internal fun ChatDrawer(
    left: Boolean,
    title: String,
    close: () -> Unit,
    pull: NavigationPull? = null,
    /** What went wrong with an action: the page shows it behind this window. */
    error: String? = null,
    clearError: () -> Unit = {},
    content: @Composable ColumnScope.(dismiss: (() -> Unit) -> Unit) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val slide = remember { Animatable(1f) }
    val currentClose by rememberUpdatedState(close)
    var closing by remember { mutableStateOf(false) }
    val dismiss: (() -> Unit) -> Unit = { then ->
        if (!closing) {
            closing = true
            scope.launch {
                slide.animateTo(1f, tween(220))
                currentClose()
                then()
            }
        }
    }
    val dismissNow by rememberUpdatedState(dismiss)
    Dialog(
        onDismissRequest = { dismiss {} },
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        var width by remember { mutableIntStateOf(0) }
        var following by remember { mutableStateOf(pull != null) }
        fun offset(): Float =
            if (following && pull != null && width > 0)
                (1f - pull.distance / width).coerceIn(0f, 1f)
            else slide.value

        LaunchedEffect(pull?.settleOpen, width > 0) {
            if (width == 0 || closing) return@LaunchedEffect
            if (pull != null) {
                val commit = pull.settleOpen ?: return@LaunchedEffect
                slide.snapTo(offset())
                following = false
                if (!commit) {
                    dismissNow {}
                    return@LaunchedEffect
                }
            }
            slide.animateTo(0f, tween(if (pull == null) 310 else 200))
        }

        // A window's default dim appears all at once, even on a barely started pull.
        val window = (LocalView.current.parent as? DialogWindowProvider)?.window
        LaunchedEffect(window) { window?.setDimAmount(0f) }
        // The conversation blurs behind the panel as it comes in. Each step updates the window, so
        // a few of them follow the finger.
        val blur = with(LocalDensity.current) { 16.dp.roundToPx() }
        if (window != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S)
            LaunchedEffect(window) {
                snapshotFlow { if (width == 0) 0 else ((1f - offset()) * BLUR_STEPS).roundToInt() }
                    .distinctUntilChanged()
                    .collect { step ->
                        if (step == 0) window.clearFlags(FLAG_BLUR_BEHIND)
                        else window.addFlags(FLAG_BLUR_BEHIND)
                        window.attributes =
                            window.attributes.apply { blurBehindRadius = blur * step / BLUR_STEPS }
                    }
            }
        val direction = if (left) -1 else 1
        val colors = MaterialTheme.colorScheme
        Box(Modifier.fillMaxSize()) {
            Box(
                Modifier.matchParentSize()
                    .graphicsLayer { alpha = 1f - offset() }
                    .background(Color.Black.copy(alpha = .32f))
                    .clickable(
                        interactionSource = null,
                        indication = null,
                        onClickLabel = "Fermer",
                    ) {
                        dismiss {}
                    }
                    .semantics { contentDescription = "Revenir à la conversation" }
            )
            Surface(
                modifier =
                    Modifier.align(
                            if (left) AbsoluteAlignment.CenterLeft
                            else AbsoluteAlignment.CenterRight
                        )
                        .fillMaxHeight()
                        .widthIn(max = 420.dp)
                        .fillMaxWidth(.92f)
                        .onSizeChanged { width = it.width }
                        .graphicsLayer { translationX = direction * size.width * offset() }
                        .testTag(
                            if (left) "conversation-list-drawer" else "conversation-tools-drawer"
                        )
                        .semantics {
                            paneTitle = title
                            dismissAction("Fermer") {
                                dismissNow {}
                                true
                            }
                        }
                        .pointerInput(direction) {
                            var distance = 0f
                            detectHorizontalDragGestures(
                                onDragStart = { distance = 0f },
                                onDragCancel = {
                                    scope.launch { if (!closing) slide.animateTo(0f, tween(180)) }
                                },
                                onDragEnd = {
                                    if (distance > size.width * .25f) dismissNow {}
                                    else
                                        scope.launch {
                                            if (!closing) slide.animateTo(0f, tween(180))
                                        }
                                },
                            ) { _, dx ->
                                distance =
                                    (distance + direction * dx).coerceIn(0f, size.width.toFloat())
                                val offset = distance / size.width
                                scope.launch { if (!closing) slide.snapTo(offset) }
                            }
                        }
                        .padding(8.dp),
                color = colors.background,
                shape = RoundedCornerShape(28.dp),
                border = BorderStroke(1.dp, colors.outlineVariant),
                shadowElevation = 8.dp,
            ) {
                Column(Modifier.fillMaxSize().imePadding()) {
                    Column(Modifier.padding(horizontal = 14.dp)) {
                        ConnectionFeedbackNotice()
                        error?.let { ErrorNotice(it, clearError) }
                    }
                    content(dismiss)
                }
            }
        }
    }
}
