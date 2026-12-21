package build.cairn.app.ui

import android.app.Application
import android.graphics.Color
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36])
class EmberThemeTest {
    @get:Rule val compose = createComposeRule()

    @Test
    @Config(qualifiers = "night-mdpi")
    fun lightOverrideOnDarkPhone() = checkTile("light", Color.rgb(9, 20, 38))

    @Test
    @Config(qualifiers = "notnight-mdpi")
    fun darkOverrideOnLightPhone() = checkTile("dark", Color.rgb(244, 242, 236))

    private fun checkTile(appTheme: String, splash: Int) {
        val app = ApplicationProvider.getApplicationContext<Application>()
        assertEquals(splash, app.getColor(R.color.cairn_brand))

        val preference = mutableStateOf(appTheme)
        compose.setContent {
            CairnTheme(preference.value) {
                Box(Modifier.testTag("tile")) { CairnLogo() }
            }
        }

        // Sample the background between the border and the stones.
        fun checkBackground(dark: Boolean) {
            val tile = compose.onNodeWithTag("tile").captureToImage().asAndroidBitmap()
            val pixel = tile.getPixel(tile.width / 8, tile.height / 2)
            if (dark) {
                assertTrue(Color.red(pixel) < 60 && Color.blue(pixel) > Color.red(pixel))
            } else {
                assertEquals(Color.rgb(244, 242, 236), pixel)
            }
        }

        checkBackground(appTheme == "dark")
        compose.runOnIdle { preference.value = "system" }
        checkBackground(appTheme == "light")
    }
}
