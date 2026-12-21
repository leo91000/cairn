package build.cairn.app.ui

import androidx.compose.material3.ColorScheme
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertTrue
import org.junit.Test

class SignalContrastTest {
    @Test
    fun lightSettingsAndFilTextMeetsAa() {
        assertSettingsAndFilContrast(CairnLightColors, LightSignal)
        assertContrast("Connexions warning on white", LightSignal.attention, Color.White)
    }

    @Test
    fun darkSettingsAndFilTextMeetsAa() {
        assertSettingsAndFilContrast(CairnDarkColors, DarkSignal)
    }

    private fun assertSettingsAndFilContrast(scheme: ColorScheme, signal: CairnSignal) {
        assertContrast("Connexions warning", signal.attention, scheme.surface)
        assertContrast("Connexions attention pill", signal.attention, signal.attentionSoft)
        assertContrast("Connexions quota status", scheme.onSurface, scheme.surfaceVariant)
        assertContrast("Connexions quota high", signal.success, scheme.surfaceVariant)
        assertContrast("Neutral settings pill", scheme.onSurface, scheme.surfaceVariant)
        assertContrast("Plugins ready", signal.success, scheme.surface)
        assertContrast("Plugins ready pill", signal.success, signal.successSoft)
        assertContrast("Plugins warning", signal.warning, scheme.surface)
        assertContrast("Plugins warning pill", signal.warning, signal.warningSoft)
        assertContrast("Activity pill", signal.answer, signal.answerSoft)
        assertContrast("Réglages section label", scheme.primary, scheme.background)
        assertContrast("Réglages summary", scheme.onSurfaceVariant, scheme.surface)
        assertContrast("Réglages search placeholder", scheme.onSurfaceVariant, scheme.surface)
        assertContrast("Fil failed status", signal.attention, scheme.background)
        assertContrast("Fil review status", signal.warning, scheme.background)
        assertContrast("Delegated task marker", signal.answer, scheme.surface)
        assertContrast("Delegated conversation link", signal.answer, scheme.surfaceVariant)
        assertContrast("Fil answer status", signal.answer, scheme.background)
        assertContrast("Fil error", scheme.error, scheme.background)
        assertContrast("Fil secondary text", scheme.onSurfaceVariant, scheme.background)
        assertContrast("Fil wait time", scheme.primary, scheme.background)
        assertContrast("Fil preview", scheme.onSurfaceVariant, scheme.surfaceContainerLow)
    }

    private fun assertContrast(label: String, foreground: Color, background: Color) {
        val foregroundLuminance = foreground.luminance()
        val backgroundLuminance = background.luminance()
        val ratio =
            (maxOf(foregroundLuminance, backgroundLuminance) + 0.05f) /
                (minOf(foregroundLuminance, backgroundLuminance) + 0.05f)
        assertTrue("$label has a contrast ratio of $ratio:1", ratio >= 4.5f)
    }
}
