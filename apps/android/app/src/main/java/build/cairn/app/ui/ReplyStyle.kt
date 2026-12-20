@file:OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)

package build.cairn.app.ui

import android.animation.ValueAnimator
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState

/** A soft background and its readable ink, as the web's `--tone-*` tokens. */
@Immutable internal data class ReplyTone(val background: Color, val ink: Color)

/**
 * The playful reply palette shared with the web: five tones, the series colours of charts (seven),
 * explorer layers and avatars (the first five), and the surfaces of the current Cairn theme.
 */
@Immutable
internal data class ReplyPalette(
    val dark: Boolean,
    val sky: ReplyTone,
    val mint: ReplyTone,
    val sun: ReplyTone,
    val peach: ReplyTone,
    val lilac: ReplyTone,
    val series: List<Color>,
    /** Readable text on each series fill, as the web's `--color-on-series-*`. */
    val onSeries: List<Color>,
    /** Links, quiet buttons, rings and the selected segment's text. */
    val accent: Color,
    /**
     * The fill of primary buttons, as the web's `--color-primary`: navy in light mode, a deeper
     * blue than [accent] in dark mode, where the pale brand fill reads as disabled.
     */
    val primary: Color,
    val onPrimary: Color,
    /** The darker bottom edge of a primary "3D" button. */
    val primaryEdge: Color,
    val surface: Color,
    /**
     * A selected segment: white in light mode, the navy accent surface in dark mode, as the web.
     */
    val raised: Color,
    val inset: Color,
    val line: Color,
    val ink: Color,
    val muted: Color,
    /**
     * The warm ring of a selected map pin, trace bar, region, path or list row. A deep amber in
     * light mode keeps 3:1 against the surface, the inset and the map water, as the web.
     */
    val halo: Color,
) {
    /** Maps a view item's `tone` to its colours; `warn` is sun, `info` lilac, `danger` peach. */
    fun tone(name: String?): ReplyTone? =
        when (name) {
            "ok" -> mint
            "warn",
            "sun" -> sun
            "danger" -> peach
            "info" -> lilac
            "sky" -> sky
            else -> null
        }

    /** The colour of an explorer layer or an avatar: the first five series, as on the web. */
    fun seriesColor(index: Int) = series[Math.floorMod(index, ReplySeriesCount)]

    fun onSeriesColor(index: Int) = onSeries[Math.floorMod(index, ReplySeriesCount)]

    /** The colour of a chart series: all seven, since a chart draws at most seven series. */
    fun chartColor(index: Int) = series[Math.floorMod(index, series.size)]

    /** The tinted chip paired with each series colour: sky, peach, mint, lilac, sun. */
    fun seriesTone(index: Int) = listOf(sky, peach, mint, lilac, sun)[Math.floorMod(index, 5)]
}

private val LightTones =
    listOf(
        ReplyTone(Color(0xFFDFEEFC), Color(0xFF1F5A94)),
        ReplyTone(Color(0xFFDFF3E8), Color(0xFF1D6B45)),
        ReplyTone(Color(0xFFFFF1CC), Color(0xFF7A5A12)),
        ReplyTone(Color(0xFFFDE3D8), Color(0xFFA3401F)),
        ReplyTone(Color(0xFFEBE6FB), Color(0xFF5A46A8)),
    )
private val DarkTones =
    listOf(
        ReplyTone(Color(0xFF1D3247), Color(0xFF9CC8F2)),
        ReplyTone(Color(0xFF173A2A), Color(0xFF8FD9B2)),
        ReplyTone(Color(0xFF3D3114), Color(0xFFF5D27A)),
        ReplyTone(Color(0xFF45261B), Color(0xFFF2A88C)),
        ReplyTone(Color(0xFF2C2645), Color(0xFFC3B5F5)),
    )
/** Explorer layers and avatars take the first five series, as the web's `seriesCount`. */
internal const val ReplySeriesCount = 5

/**
 * The series of light mode: darker coral, mint and sun keep 3:1 against the inset and the map's
 * water, as the web's `--color-series-*`, so white text reads on every fill. Teal and rose, the
 * last two, are for charts only, which draw up to seven series.
 */
internal val LightSeries =
    listOf(
        Color(0xFF14365A),
        Color(0xFFB4501F),
        Color(0xFF24845A),
        Color(0xFF7A62D6),
        Color(0xFF8A6A0C),
        Color(0xFF0F7A82),
        Color(0xFFB8336F),
    )
internal val DarkSeries =
    listOf(
        Color(0xFF8DB8E8),
        Color(0xFFE8743B),
        Color(0xFF2F9E6A),
        Color(0xFFA593F0),
        Color(0xFFD9A21B),
        Color(0xFF2FB3B5),
        Color(0xFFE86A9E),
    )
internal val LightOnSeries = List(7) { Color.White }
internal val DarkOnSeries =
    listOf(
        Color(0xFF0F0F14),
        Color(0xFF16151D),
        Color(0xFF16151D),
        Color(0xFF16151D),
        Color(0xFF16151D),
        Color(0xFF16151D),
        Color(0xFF16151D),
    )

/** The reply palette of the current theme; the app's dark preference wins over the system. */
@Composable
internal fun replyPalette(): ReplyPalette {
    val scheme = MaterialTheme.colorScheme
    val dark = scheme.surface.luminance() < 0.5f
    return remember(scheme, dark) {
        val tones = if (dark) DarkTones else LightTones
        ReplyPalette(
            dark = dark,
            sky = tones[0],
            mint = tones[1],
            sun = tones[2],
            peach = tones[3],
            lilac = tones[4],
            series = if (dark) DarkSeries else LightSeries,
            onSeries = if (dark) DarkOnSeries else LightOnSeries,
            accent = scheme.primary,
            primary = if (dark) Color(0xFF2F6EC7) else Color(0xFF14365A),
            onPrimary = Color.White,
            primaryEdge = if (dark) Color(0xFF1D4A8A) else Color(0xFF0C2440),
            surface = scheme.surface,
            raised = if (dark) Color(0xFF21354C) else Color.White,
            inset = scheme.surfaceContainer,
            line = scheme.outlineVariant,
            ink = scheme.onSurface,
            muted = scheme.onSurfaceVariant,
            halo = if (dark) Color(0xFFF5B84A) else Color(0xFFA35F00),
        )
    }
}

/**
 * Animations follow the system switch, like `prefers-reduced-motion` on the web. The switch is read
 * again whenever the screen resumes, so a change made in the settings applies on return.
 */
@Composable
internal fun replyMotion(): Boolean {
    val stage by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    return remember(stage) { ValueAnimator.areAnimatorsEnabled() }
}

internal fun <T> replySpec(motion: Boolean, millis: Int = 180) =
    if (motion) tween<T>(millis, easing = FastOutSlowInEasing) else snap()

internal val ReplyFieldShape = RoundedCornerShape(12.dp)
internal val ReplyCardShape = RoundedCornerShape(16.dp)
internal val ReplyShellShape = RoundedCornerShape(20.dp)
internal val ReplyPillShape = RoundedCornerShape(22.dp)

/** Headings: the Manrope heading face, bold. */
@Composable
internal fun replyHeading(size: Int = 16): TextStyle =
    MaterialTheme.typography.titleMedium.copy(
        fontSize = size.sp,
        lineHeight = (size + 6).sp,
        fontWeight = FontWeight.Bold,
    )

/** The soft navy shadow of the block shell and cards; none in dark mode. */
@Composable
internal fun Modifier.replyShadow(shape: Shape, elevation: Dp = 10.dp): Modifier {
    val palette = replyPalette()
    return if (palette.dark) this
    else
        shadow(
            elevation,
            shape,
            clip = false,
            ambientColor = Color(0x1A14365A),
            spotColor = Color(0x4014365A),
        )
}

@Composable
internal fun replyFieldColors(): TextFieldColors {
    val palette = replyPalette()
    return OutlinedTextFieldDefaults.colors(
        focusedContainerColor = palette.inset,
        unfocusedContainerColor = palette.inset,
        disabledContainerColor = palette.inset,
        errorContainerColor = palette.inset,
        unfocusedBorderColor = palette.line,
        focusedBorderColor = palette.accent,
    )
}

/** An emoji drawn before a label; the label alone stays the accessible name. */
@Composable
internal fun ReplyIcon(icon: String, modifier: Modifier = Modifier, style: TextStyle? = null) {
    Text(icon, modifier.clearAndSetSemantics {}, style = style ?: LocalTextStyle.current)
}

/** The tilted gradient badge of a block or the workspace header. */
@Composable
internal fun ReplyBadge(icon: String, size: Dp = 34.dp) {
    Box(
        Modifier.size(size)
            .rotate(-6f)
            .background(
                Brush.linearGradient(listOf(Color(0xFFFFD57A), Color(0xFFFF9F7A))),
                RoundedCornerShape(12.dp),
            )
            .clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        Text(icon, fontSize = (size.value * 0.5f).sp)
    }
}

/** A small rounded status, chip or badge in a tone. */
@Composable
internal fun ReplyPill(
    text: String,
    tone: ReplyTone,
    modifier: Modifier = Modifier,
    icon: String? = null,
    style: TextStyle = MaterialTheme.typography.labelMedium,
) {
    Row(
        modifier
            .background(tone.background, CircleShape)
            .padding(horizontal = 10.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (!icon.isNullOrEmpty()) ReplyIcon(icon, style = style.copy(color = tone.ink))
        Text(text, color = tone.ink, style = style.copy(fontWeight = FontWeight.SemiBold))
    }
}

/** A rounded tinted message with an icon, such as a warning or a notice. */
@Composable
internal fun ReplyCallout(
    text: String,
    tone: ReplyTone,
    modifier: Modifier = Modifier,
    icon: String? = null,
    trailing: @Composable RowScope.() -> Unit = {},
) {
    Row(
        modifier
            .fillMaxWidth()
            .background(tone.background, ReplyFieldShape)
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (!icon.isNullOrEmpty())
            ReplyIcon(icon, style = LocalTextStyle.current.copy(color = tone.ink))
        Text(
            text,
            Modifier.weight(1f),
            color = tone.ink,
            style = MaterialTheme.typography.bodyMedium.copy(fontWeight = FontWeight.SemiBold),
        )
        trailing()
    }
}

/**
 * A rounded inner card: 1 dp line, inset background and 12 dp padding. A [dashed] line marks a card
 * set apart, such as the workspace's saved view, as the web's `border-dashed`.
 */
@Composable
internal fun ReplyCard(
    modifier: Modifier = Modifier,
    background: Color? = null,
    border: Color? = null,
    spacing: Dp = 8.dp,
    dashed: Boolean = false,
    content: @Composable ColumnScope.() -> Unit,
) {
    val palette = replyPalette()
    val line = border ?: palette.line
    Column(
        modifier
            .fillMaxWidth()
            .clip(ReplyCardShape)
            .background(background ?: palette.inset)
            .then(
                if (dashed)
                    Modifier.drawBehind {
                        val width = 1.dp.toPx()
                        val radius = 16.dp.toPx() - width / 2
                        drawRoundRect(
                            line,
                            topLeft = Offset(width / 2, width / 2),
                            size = Size(size.width - width, size.height - width),
                            cornerRadius = CornerRadius(radius),
                            style =
                                Stroke(
                                    width,
                                    pathEffect =
                                        PathEffect.dashPathEffect(
                                            floatArrayOf(4.dp.toPx(), 3.dp.toPx())
                                        ),
                                ),
                        )
                    }
                else Modifier.border(1.dp, line, ReplyCardShape)
            )
            .padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(spacing),
        content = content,
    )
}

internal enum class ReplyButtonStyle {
    Primary,
    Secondary,
    Quiet,
    Danger,
    Chip,
}

/**
 * A pill button. Primary buttons are "3D": a darker bottom edge that shrinks while pressed. The
 * touch target stays 48 dp and the text alone names the button.
 */
@Composable
internal fun ReplyButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    style: ReplyButtonStyle = ReplyButtonStyle.Secondary,
    icon: String? = null,
    trailing: String? = null,
    enabled: Boolean = true,
    tone: ReplyTone? = null,
) {
    val palette = replyPalette()
    val chip = tone ?: palette.sky
    val interactions = remember { MutableInteractionSource() }
    val pressed by interactions.collectIsPressedAsState()
    val motion = replyMotion()
    val primary = style == ReplyButtonStyle.Primary && enabled
    val depth = if (primary) 3.dp else 0.dp
    val press by
        animateDpAsState(
            if (primary && pressed && motion) 2.dp else 0.dp,
            replySpec(motion, 150),
            "press",
        )
    val background =
        when (style) {
            ReplyButtonStyle.Primary -> palette.primary
            ReplyButtonStyle.Secondary -> palette.surface
            ReplyButtonStyle.Chip -> chip.background
            else -> Color.Transparent
        }
    val ink =
        when (style) {
            ReplyButtonStyle.Primary -> palette.onPrimary
            ReplyButtonStyle.Secondary -> palette.ink
            ReplyButtonStyle.Quiet -> palette.accent
            ReplyButtonStyle.Danger -> palette.peach.ink
            ReplyButtonStyle.Chip -> chip.ink
        }
    val textStyle = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold)
    val edge = palette.primaryEdge
    Box(
        modifier
            .minimumInteractiveComponentSize()
            .clip(ReplyPillShape)
            .clickable(
                interactionSource = interactions,
                indication = ripple(),
                enabled = enabled,
                role = Role.Button,
                onClick = onClick,
            )
            .graphicsLayer { alpha = if (enabled) 1f else 0.45f },
        contentAlignment = Alignment.Center,
    ) {
        Row(
            Modifier.padding(top = press, bottom = depth - press)
                .drawBehind {
                    if (depth > 0.dp)
                        drawRoundRect(
                            edge,
                            topLeft = Offset(0f, (depth - press).toPx()),
                            size = size,
                            cornerRadius = CornerRadius(22.dp.toPx().coerceAtMost(size.height / 2)),
                        )
                }
                .heightIn(min = if (style == ReplyButtonStyle.Chip) 32.dp else 40.dp)
                .background(background, ReplyPillShape)
                .then(
                    if (style == ReplyButtonStyle.Secondary)
                        Modifier.border(1.dp, palette.line, ReplyPillShape)
                    else Modifier
                )
                .padding(
                    horizontal = if (style == ReplyButtonStyle.Chip) 12.dp else 16.dp,
                    vertical = 6.dp,
                ),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (!icon.isNullOrEmpty()) ReplyIcon(icon, style = textStyle.copy(color = ink))
            if (text.isNotEmpty()) Text(text, color = ink, style = textStyle)
            if (!trailing.isNullOrEmpty()) ReplyIcon(trailing, style = textStyle.copy(color = ink))
        }
    }
}

/** A round icon button, named by [description] since it shows only a symbol. */
@Composable
internal fun ReplyRoundButton(
    icon: String,
    description: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    primary: Boolean = false,
    enabled: Boolean = true,
) {
    val palette = replyPalette()
    Box(
        modifier
            .minimumInteractiveComponentSize()
            .clip(CircleShape)
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .graphicsLayer { alpha = if (enabled) 1f else 0.45f }
            .semantics { contentDescription = description },
        contentAlignment = Alignment.Center,
    ) {
        Box(
            Modifier.size(44.dp)
                .clip(CircleShape)
                .background(if (primary) palette.primary else palette.surface)
                .border(1.dp, if (primary) palette.primaryEdge else palette.line, CircleShape),
            contentAlignment = Alignment.Center,
        ) {
            ReplyIcon(
                icon,
                style =
                    MaterialTheme.typography.titleMedium.copy(
                        color = if (primary) palette.onPrimary else palette.ink
                    ),
            )
        }
    }
}

/**
 * A selectable pill: a segment when [segmented], otherwise a tinted chip. A segment is a radio
 * button among single-choice options, or a tab when [tab] switches what is shown below it (the
 * workspace tabs, a tabs node). [toggle] makes it an on/off checkbox; a [filter] toggle shows or
 * hides a layer or series, and when off it reads struck through and muted, as on the web, besides
 * its unchecked state.
 */
@Composable
internal fun ReplyChoice(
    text: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    segmented: Boolean = false,
    tab: Boolean = false,
    toggle: Boolean = false,
    filter: Boolean = false,
    tone: ReplyTone? = null,
    icon: String? = null,
    leading: (@Composable () -> Unit)? = null,
    content: (@Composable ColumnScope.() -> Unit)? = null,
) {
    val palette = replyPalette()
    val chosen = tone ?: palette.sky
    val motion = replyMotion()
    val lift by animateFloatAsState(if (selected) 1f else 0f, replySpec(motion), label = "choice")
    val shape =
        when {
            segmented -> RoundedCornerShape(10.dp)
            content != null -> ReplyCardShape
            else -> ReplyPillShape
        }
    val background =
        when {
            segmented -> palette.raised.copy(alpha = lift)
            selected -> chosen.background
            else -> palette.surface
        }
    val hidden = filter && !selected
    val ink =
        when {
            segmented && selected -> palette.accent
            segmented || hidden -> palette.muted
            selected -> chosen.ink
            else -> palette.ink
        }
    val border =
        when {
            segmented -> Color.Transparent
            selected -> chosen.ink.copy(alpha = 0.35f)
            else -> palette.line
        }
    val interaction =
        if (toggle) Modifier.toggleable(selected, enabled, Role.Checkbox) { onClick() }
        else
            Modifier.selectable(
                selected,
                enabled,
                when {
                    tab -> Role.Tab
                    segmented -> Role.RadioButton
                    else -> null
                },
                onClick = onClick,
            )
    val textStyle = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold)
    Box(
        modifier
            .minimumInteractiveComponentSize()
            .graphicsLayer { alpha = if (enabled) 1f else 0.45f }
            .then(
                if (segmented && selected && !palette.dark)
                    Modifier.shadow(3.dp, shape, ambientColor = Color(0x2014365A))
                else Modifier
            )
            .clip(shape)
            .background(background)
            .border(1.dp, border, shape)
            .then(interaction)
            .heightIn(min = 36.dp)
            .padding(horizontal = 12.dp, vertical = 6.dp),
        contentAlignment = Alignment.CenterStart,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            if (!icon.isNullOrEmpty()) ReplyIcon(icon, style = textStyle.copy(color = ink))
            leading?.invoke()
            Column {
                Text(
                    text,
                    color = ink,
                    style =
                        if (hidden) textStyle.copy(textDecoration = TextDecoration.LineThrough)
                        else textStyle,
                )
                content?.invoke(this)
            }
        }
    }
}

/** The inset container of a segmented control: tabs, steps, modes and zoom levels. */
@Composable
internal fun ReplySegmented(
    modifier: Modifier = Modifier,
    content: @Composable FlowRowScope.() -> Unit,
) {
    val palette = replyPalette()
    FlowRow(
        modifier
            .background(palette.inset, RoundedCornerShape(14.dp))
            .border(1.dp, palette.line, RoundedCornerShape(14.dp))
            .padding(4.dp)
            .selectableGroup(),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalArrangement = Arrangement.spacedBy(2.dp),
        content = content,
    )
}

/** A soft rounded card that opens like `<details>`, with a rotating chevron. */
@Composable
internal fun ReplyDisclosure(
    title: String,
    open: Boolean,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
    icon: String? = null,
    enabled: Boolean = true,
    content: @Composable ColumnScope.() -> Unit = {},
) {
    val palette = replyPalette()
    val turn by
        animateFloatAsState(if (open) 90f else 0f, replySpec(replyMotion()), label = "chevron")
    Column(
        modifier
            .fillMaxWidth()
            .clip(ReplyCardShape)
            .background(palette.inset)
            .border(1.dp, palette.line, ReplyCardShape)
    ) {
        Row(
            Modifier.fillMaxWidth()
                .heightIn(min = 48.dp)
                .clickable(enabled = enabled, role = Role.Button, onClick = onToggle)
                .graphicsLayer { alpha = if (enabled) 1f else 0.45f }
                .semantics { stateDescription = if (open) "Ouvert" else "Fermé" }
                .padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            ReplyIcon(
                "›",
                Modifier.rotate(turn),
                MaterialTheme.typography.titleMedium.copy(color = palette.muted),
            )
            if (!icon.isNullOrEmpty()) ReplyIcon(icon)
            Text(
                title,
                Modifier.weight(1f),
                color = palette.ink,
                style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.SemiBold),
            )
        }
        if (open)
            Column(
                Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, bottom = 12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                content = content,
            )
    }
}

/** Initials of a bubble author, or a robot for an agent, as on the web (reply-look.ts avatar). */
internal fun replyInitials(who: String): String {
    if (who.startsWith("agent:", ignoreCase = true)) return "🤖"
    val last = who.split(':', '·').map { it.trim() }.lastOrNull { it.isNotEmpty() } ?: who
    val points = last.codePoints().limit(2).toArray()
    return String(points, 0, points.size).uppercase().ifEmpty { "?" }
}

/** A stable series colour per author: the web's unsigned 32-bit hash over code points. */
internal fun replyAuthorIndex(who: String): Int {
    var hash = 0L
    who.codePoints().forEach { hash = (hash * 31 + it) and 0xFFFFFFFFL }
    return (hash % ReplySeriesCount).toInt()
}

@Composable
internal fun ReplyAvatar(who: String) {
    val palette = replyPalette()
    Box(
        Modifier.size(32.dp)
            .background(palette.seriesColor(replyAuthorIndex(who)), CircleShape)
            .clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        Text(
            replyInitials(who),
            color = palette.onSeriesColor(replyAuthorIndex(who)),
            style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.ExtraBold),
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
/** A slider with a gradient track and a white thumb ringed in the accent colour. */
@Composable
internal fun ReplySlider(
    value: Float,
    onValueChange: (Float) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    valueRange: ClosedFloatingPointRange<Float> = 0f..1f,
    steps: Int = 0,
    onValueChangeFinished: (() -> Unit)? = null,
) {
    val palette = replyPalette()
    val span = (valueRange.endInclusive - valueRange.start).takeIf { it > 0f } ?: 1f
    Slider(
        value = value,
        onValueChange = onValueChange,
        modifier = modifier.graphicsLayer { alpha = if (enabled) 1f else 0.45f },
        enabled = enabled,
        valueRange = valueRange,
        steps = steps,
        onValueChangeFinished = onValueChangeFinished,
        thumb = {
            Box(
                Modifier.size(22.dp)
                    .then(
                        if (palette.dark) Modifier
                        else Modifier.shadow(3.dp, CircleShape, ambientColor = Color(0x4014365A))
                    )
                    .background(Color.White, CircleShape)
                    .border(BorderStroke(3.dp, palette.accent), CircleShape)
            )
        },
        track = { slider ->
            val fraction = ((slider.value - valueRange.start) / span).coerceIn(0f, 1f)
            Box(
                Modifier.fillMaxWidth()
                    .height(8.dp)
                    .background(palette.inset, CircleShape)
                    .border(1.dp, palette.line, CircleShape)
            ) {
                Box(
                    Modifier.fillMaxWidth(fraction)
                        .fillMaxHeight()
                        .background(
                            Brush.horizontalGradient(listOf(palette.accent, palette.lilac.ink)),
                            CircleShape,
                        )
                )
            }
        },
    )
}

/**
 * A 10 dp rounded progress track with a gradient fill. Like a `LinearProgressIndicator`, it tells
 * accessibility services [value] within 0 to [max].
 */
@Composable
internal fun ReplyProgress(value: Float, max: Float, modifier: Modifier = Modifier) {
    val palette = replyPalette()
    val end = max.takeIf { it > 0f && it.isFinite() } ?: 1f
    val current = if (value.isFinite()) value.coerceIn(0f, end) else 0f
    val shown by
        animateFloatAsState(
            current / end,
            replySpec(replyMotion(), 220),
            label = "progress",
        )
    Box(
        modifier
            .fillMaxWidth()
            .height(10.dp)
            .background(palette.inset, CircleShape)
            .border(1.dp, palette.line, CircleShape)
            .clearAndSetSemantics { progressBarRangeInfo = ProgressBarRangeInfo(current, 0f..end) }
    ) {
        if (shown > 0f)
            Box(
                Modifier.fillMaxWidth(shown)
                    .fillMaxHeight()
                    .background(
                        Brush.horizontalGradient(listOf(palette.accent, palette.lilac.ink)),
                        CircleShape,
                    )
            )
    }
}
