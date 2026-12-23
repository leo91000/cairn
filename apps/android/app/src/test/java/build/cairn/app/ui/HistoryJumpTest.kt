package build.cairn.app.ui

import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-mdpi")
class HistoryJumpTest {
    @get:Rule val compose = createComposeRule()

    @Test
    fun aPageArrivingDuringTheJumpDoesNotChangeItsRow() {
        var rows by mutableStateOf((100..299).toList())
        val list = LazyListState(150)
        lateinit var scope: CoroutineScope
        compose.setContent {
            scope = rememberCoroutineScope()
            LazyColumn(Modifier.height(400.dp), list) {
                items(rows, key = { it }) { Text("Message $it", Modifier.height(40.dp)) }
            }
        }
        compose.waitForIdle()
        compose.mainClock.autoAdvance = false
        compose.runOnUiThread {
            scope.launch { list.animateScrollToRow { rows.indexOf(120) } }
        }
        compose.mainClock.advanceTimeBy(80)
        compose.runOnUiThread { assertTrue("The jump has not started", list.isScrollInProgress) }
        compose.runOnUiThread { rows = (50..299).toList() }
        compose.mainClock.advanceTimeBy(3000)
        compose.mainClock.autoAdvance = true
        compose.runOnIdle {
            assertEquals(120, list.layoutInfo.visibleItemsInfo.first { it.offset >= 0 }.key)
        }
    }
}
