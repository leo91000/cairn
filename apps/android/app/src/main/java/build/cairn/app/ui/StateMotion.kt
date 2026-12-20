package build.cairn.app.ui

import android.provider.Settings
import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext

/*
 * Motion that announces a change of state seen live: a step finishing, a plan completing, a
 * subagent reporting back. Compose animations already follow the system animator duration scale
 * on a device; at scale 0 these specs also snap explicitly, so the change stays instant on any
 * frame clock. A state shown when a view first composes rests: nothing replays.
 */

/** Whether the system animator duration scale turns animations off. */
@Composable
internal fun animationsOff(): Boolean {
    val resolver = LocalContext.current.contentResolver
    return remember(resolver) {
        Settings.Global.getFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f) == 0f
    }
}

/** [spec], or an instant change when animations are off. */
@Composable
internal fun <T> stateSpec(spec: AnimationSpec<T>): AnimationSpec<T> =
    if (animationsOff() || !LocalLiveMoments.current()) snap() else spec

/** Content settling into its new state: the web's `--duration-slow` and `--ease-settle`. */
internal fun <T> settleSpec(delayMillis: Int = 0): AnimationSpec<T> =
    tween(ARRIVAL_MS, delayMillis, ArrivalEasing)

/** A colour or fill changing with its state: the web's `--duration-base`. */
internal fun <T> stateChangeSpec(): AnimationSpec<T> =
    tween(STATE_CHANGE_MS, easing = ArrivalEasing)

/** A small mark popping into its new state, as the web's `--ease-spring` overshoots. */
internal fun <T> popSpec(): AnimationSpec<T> =
    spring(dampingRatio = 0.5f, stiffness = Spring.StiffnessMediumLow)

internal const val STATE_CHANGE_MS = 260

/** A delay before a check is drawn into a circle that pops: the web's `--duration-instant`. */
internal const val MARK_DELAY_MS = 90

private class LastState<T>(var value: T)

/**
 * The state that [state] changed from while shown, kept until it changes again, or null for the
 * state first shown, which rests.
 */
@Composable
internal fun <T : Any> liveChangeFrom(state: T): T? {
    val last = remember { LastState(state) }
    val live = LocalLiveMoments.current
    return remember(state) {
        last.value.takeIf { it != state && live() }.also { last.value = state }
    }
}
