package build.cairn.app.ui

import android.os.ParcelFileDescriptor
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Text
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/** Only real touches reach the window of an open explanation, which closes on any press outside. */
@RunWith(AndroidJUnit4::class)
class HelpTipDeviceTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()
    private val tip = "Une explication plus longue."
    private var x = 0
    private var y = 0

    private fun press(milliseconds: Int) {
        InstrumentationRegistry.getInstrumentation()
            .uiAutomation
            .executeShellCommand("input swipe $x $y $x $y $milliseconds")
            .use { ParcelFileDescriptor.AutoCloseInputStream(it).readBytes() }
        compose.waitForIdle()
    }

    @Test
    fun anotherPressClosesItHoweverLongItLasts() {
        compose.setContent {
            CairnTheme("light") {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    HelpTip(
                        "Réglage",
                        tip,
                        Modifier.onGloballyPositioned {
                            val center = it.boundsInWindow().center
                            x = center.x.toInt()
                            y = center.y.toInt()
                        },
                    )
                    Text("Réglage", Modifier.align(Alignment.TopCenter))
                }
            }
        }
        compose.waitForIdle()

        for (duration in listOf(60, 900)) {
            press(60)
            compose
                .onNodeWithText(tip)
                .assertExists("not opened by a press at $x,$y before $duration ms")
            press(duration)
            compose.onNodeWithText(tip).assertDoesNotExist()
        }
    }
}
