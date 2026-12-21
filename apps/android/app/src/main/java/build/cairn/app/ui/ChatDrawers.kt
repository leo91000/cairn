package build.cairn.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import kotlin.math.abs
import kotlinx.coroutines.launch

internal class NavigationPull {
    var distance by mutableFloatStateOf(0f)
    // null while the finger is down. Only a completed pull is a saved navigation action.
    var settleOpen by mutableStateOf<Boolean?>(null)
}

@Composable
internal fun Modifier.conversationNavigation(
    onPull: (NavigationPull) -> Unit,
    open: () -> Unit,
    historyBounds: () -> IntRange,
): Modifier {
    val bounds by rememberUpdatedState(historyBounds)
    val startPull by rememberUpdatedState(onPull)
    val openDrawer by rememberUpdatedState(open)
    val edge = with(LocalDensity.current) { 32.dp.toPx() }
    val half = with(LocalDensity.current) { 95.dp.toPx() }
    // Let Android own the entire right edge. Only reserve the middle of the left edge.
    return this.systemGestureExclusion {
            Rect(0f, it.size.height / 2f - half, edge, it.size.height / 2f + half)
        }
        .pointerInput(edge) {
            awaitEachGesture {
                val start =
                    awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                if (start.position.y.toInt() !in bounds() || start.position.x > 96.dp.toPx())
                    return@awaitEachGesture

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
            )
            Surface(
                modifier =
                    Modifier.align(
                            if (left) AbsoluteAlignment.CenterLeft
                            else AbsoluteAlignment.CenterRight
                        )
                        .fillMaxHeight()
                        .widthIn(max = 410.dp)
                        .fillMaxWidth(.87f)
                        .onSizeChanged { width = it.width }
                        .graphicsLayer { translationX = direction * size.width * offset() }
                        .testTag(
                            if (left) "conversation-list-drawer" else "conversation-tools-drawer"
                        )
                        .semantics { paneTitle = title }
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
                        },
                color = colors.surface,
                shape =
                    if (left) RoundedCornerShape(topEnd = 28.dp, bottomEnd = 28.dp)
                    else RoundedCornerShape(topStart = 28.dp, bottomStart = 28.dp),
            ) {
                Column(
                    Modifier.fillMaxSize()
                        .background(
                            Brush.verticalGradient(
                                listOf(
                                    colors.primary.copy(alpha = if (left) .03f else .10f),
                                    colors.surface,
                                ),
                                endY = with(LocalDensity.current) { 320.dp.toPx() },
                            )
                        )
                        .imePadding()
                ) {
                    content(dismiss)
                }
            }
        }
    }
}

@Composable
internal fun RowScope.DrawerDestination(label: String, icon: ImageVector, action: () -> Unit) {
    TextButton(
        onClick = action,
        modifier = Modifier.weight(1f),
        contentPadding = PaddingValues(4.dp),
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Icon(icon, null, Modifier.size(20.dp))
            Text(label, style = MaterialTheme.typography.labelMedium)
        }
    }
}

// Keep destinations handy on a tall screen. With a landscape keyboard, the footer
// scrolls with the results so it can never take the whole space below the header.
@Composable
internal fun DrawerList(
    tag: String,
    footer: (@Composable () -> Unit)?,
    modifier: Modifier = Modifier,
    state: LazyListState = rememberLazyListState(),
    contentPadding: PaddingValues = PaddingValues(0.dp),
    verticalArrangement: Arrangement.Vertical = Arrangement.Top,
    content: LazyListScope.() -> Unit,
) {
    BoxWithConstraints(modifier.fillMaxSize()) {
        val compact = maxHeight < 320.dp
        Column {
            LazyColumn(
                Modifier.fillMaxWidth().weight(1f).testTag(tag),
                state = state,
                contentPadding = contentPadding,
                verticalArrangement = verticalArrangement,
            ) {
                content()
                if (compact && footer != null) item { footer() }
            }
            if (!compact && footer != null) {
                Column(Modifier.heightIn(max = 170.dp).verticalScroll(rememberScrollState())) {
                    footer()
                }
            }
        }
    }
}
