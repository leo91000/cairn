package build.cairn.app.ui

import android.graphics.Bitmap
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertWidthIsEqualTo
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class PageBackdropDeviceTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun unusableSnapshotsLeaveThePagePlainAndTheNextSnapshotStillDisplays() {
        // Recreate a failed hardware capture without depending on GPU timing. Compose's
        // Android wrapper declares the bitmap non-null, so its public API cannot build this case.
        val missing = ImageBitmap(1, 1)
        val backing = missing.javaClass.declaredFields.single { it.type == Bitmap::class.java }
        backing.isAccessible = true
        backing.set(missing, null)

        var picture by mutableStateOf<ImageBitmap?>(missing)
        compose.setContent {
            CompositionLocalProvider(LocalPageBackdrop provides picture) {
                BlurredPage(visible = true)
            }
        }

        val backdrop = compose.onNodeWithTag("page-backdrop")
        backdrop.assertDoesNotExist()
        compose.runOnIdle { picture = ImageBitmap(1, 1).also { it.asAndroidBitmap().recycle() } }
        backdrop.assertDoesNotExist()
        compose.runOnIdle { picture = ImageBitmap(1, 1) }
        backdrop.assertIsDisplayed()
        compose.runOnIdle { picture = null }
        backdrop.assertDoesNotExist()
    }

    @Test
    fun resizingAfterTheSnapshotIsRecycledDoesNotDrawItAgain() {
        val picture = ImageBitmap(40, 40)
        var size by mutableStateOf(40.dp)
        compose.setContent {
            CompositionLocalProvider(LocalPageBackdrop provides picture) {
                Box(Modifier.size(size).testTag("page")) { BlurredPage(visible = true) }
            }
        }
        compose.onNodeWithTag("page-backdrop").assertIsDisplayed()

        compose.runOnIdle {
            picture.asAndroidBitmap().recycle()
            size = 60.dp
        }
        compose.onNodeWithTag("page").assertWidthIsEqualTo(60.dp)
    }
}
