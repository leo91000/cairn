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
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlin.math.abs
import kotlinx.coroutines.launch

/** Reserve only the middle of each edge, leaving the rest for Android's Back gesture. */
@Composable
internal fun Modifier.conversationEdges(
    openLeft: () -> Unit,
    openRight: () -> Unit,
    historyBounds: () -> IntRange,
): Modifier {
    val bounds by rememberUpdatedState(historyBounds)
    val left by rememberUpdatedState(openLeft)
    val right by rememberUpdatedState(openRight)
    val edge = with(LocalDensity.current) { 32.dp.toPx() }
    val half = with(LocalDensity.current) { 95.dp.toPx() }
    return this.systemGestureExclusion {
            Rect(0f, it.size.height / 2f - half, edge, it.size.height / 2f + half)
        }
        .systemGestureExclusion {
            Rect(
                it.size.width - edge,
                it.size.height / 2f - half,
                it.size.width.toFloat(),
                it.size.height / 2f + half,
            )
        }
        .pointerInput(edge) {
            awaitEachGesture {
                val start =
                    awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                if (start.position.y.toInt() !in bounds()) return@awaitEachGesture
                val direction =
                    when {
                        start.position.x <= edge -> 1
                        start.position.x >= size.width - edge -> -1
                        else -> return@awaitEachGesture
                    }
                var tracking = false
                while (true) {
                    val event = awaitPointerEvent(PointerEventPass.Initial)
                    val move = event.changes.singleOrNull() ?: break
                    if (move.id != start.id || move.isConsumed) break
                    val delta = move.position - start.position
                    val distance = direction * delta.x
                    if (!tracking && delta.getDistance() > viewConfiguration.touchSlop) {
                        if (distance <= abs(delta.y) * 1.3f) break
                        tracking = true
                    }
                    if (tracking) move.consume()
                    if (!move.pressed) {
                        if (tracking && distance >= 58.dp.toPx()) {
                            if (direction == 1) left() else right()
                        }
                        break
                    }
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
        LaunchedEffect(Unit) { if (!closing) slide.animateTo(0f, tween(310)) }
        val direction = if (left) -1 else 1
        val colors = MaterialTheme.colorScheme
        Box(Modifier.fillMaxSize()) {
            Box(
                Modifier.matchParentSize().clickable(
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
                        .graphicsLayer { translationX = direction * size.width * slide.value }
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
