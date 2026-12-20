package build.cairn.app.ui

import android.provider.Settings
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.ChatWakeup
import java.io.File
import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], qualifiers = "w412dp-h915dp-xhdpi")
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class WaitGroupViewsTest {
    @get:Rule val compose = createComposeRule()

    private val now = System.currentTimeMillis()
    private val failedTask = "7f3a91c2-2222-4333-8444-555555555555"
    private val nextTask = "c41e08d5-2222-4333-8444-555555555555"

    private fun task(id: String) = buildJsonObject {
        put("type", "task_finished")
        put("chatId", id)
    }

    private val checks = buildJsonObject {
        put("type", "github_pr_checks")
        put("pluginId", "github")
        put("projectId", "project")
        put("prNumber", 377)
        put("headSha", "d5ca07fc")
    }

    private fun finished(id: String, status: String) = buildJsonObject {
        put("state", "completed")
        put("type", "task_finished")
        put("chatId", id)
        put("status", status)
    }

    private fun group(mode: String, vararg conditions: JsonObject) = buildJsonObject {
        put("type", "group")
        put("mode", mode)
        put("conditions", JsonArray(conditions.toList()))
    }

    private fun wakeup(condition: JsonObject, vararg members: JsonObject) =
        wakeupFixture(
            "wait-${condition.hashCode()}",
            "message",
            "Fusionner une fois la doc construite, la migration testée et la CI passée.",
            1800,
            now - 7 * 60_000,
            now + 23 * 60_000,
            condition = condition,
            members = JsonArray(members.toList()),
        )

    private val pending =
        wakeup(
            group("all", task(failedTask), checks, task(nextTask)),
            buildJsonObject { put("observation", finished(failedTask, "failed")) },
            buildJsonObject {
                putJsonObject("display") {
                    put("title", "Waiting for required checks on PR #377")
                    put("short", "PR #377 checks")
                    putJsonArray("details") { add("d5ca07f") }
                }
                put("nextCheckAt", now + 18_000)
            },
            JsonObject(emptyMap()),
        )

    private val anyResult = buildJsonObject {
        put("state", "completed")
        put("type", "group")
        put("mode", "any")
        putJsonArray("members") {
            addJsonObject {
                put("condition", task(failedTask))
                put("result", JsonNull)
            }
            addJsonObject {
                put("condition", task(nextTask))
                put("result", finished(nextTask, "succeeded"))
            }
        }
    }

    @Composable
    private fun Fixture(theme: String, opened: MutableList<String>) {
        CairnTheme(theme) {
            Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    CompositionLocalProvider(
                        LocalLiveWait provides
                            LiveWait(pending, paused = false, openChat = { opened += it })
                    ) {
                        WaitCard(ActivityWait(pending))
                    }
                    CompositionLocalProvider(LocalLiveWait provides LiveWait(null, false)) {
                        val any = wakeup(group("any", task(failedTask), task(nextTask)))
                        WaitCard(
                            ActivityWait(
                                any,
                                anyResult,
                                observed = true,
                                resumedAt = now - 60_000,
                            )
                        )
                    }
                }
            }
        }
    }

    @Test
    fun `a group lists each condition and folds once the conversation moved on`() {
        val opened = mutableListOf<String>()
        var theme by mutableStateOf("light")
        compose.setContent { Fixture(theme, opened) }

        compose.onNodeWithText("La tâche a échoué", substring = true).assertIsDisplayed()
        compose.onAllNodesWithTag("wait-member").assertCountEquals(0)
        compose.onNodeWithTag("wait-summary").performClick()
        compose.onNodeWithText("1/3").assertIsDisplayed()
        compose.onNodeWithText("La tâche a échoué").assertIsDisplayed()
        compose.onNodeWithText("PR #377 checks").assertIsDisplayed()
        compose.onNodeWithText("Attente de sa fin").assertIsDisplayed()
        compose.onAllNodesWithText("Contrôle dans", substring = true).assertCountEquals(1)
        shot("wait-group-light")

        // A delegated task it waits for opens from its row.
        compose.onAllNodesWithTag("wait-member")[0].performClick()
        assertEquals(listOf(failedTask), opened)

        // The `any` wait resumed: its outcome names the first result and its list is folded.
        compose.onNodeWithText("Premier résultat · La tâche est terminée").assertIsDisplayed()
        compose.onAllNodesWithTag("wait-member").assertCountEquals(3)
        compose.onNodeWithText("1/2").performClick()
        compose.onAllNodesWithTag("wait-member").assertCountEquals(5)
        compose.onNodeWithText("Inutile : un autre résultat est arrivé avant").assertIsDisplayed()

        theme = "dark"
        compose.waitForIdle()
        shot("wait-group-dark")
    }

    @Test
    fun `a delegated task row opens its conversation and displays its failure`() {
        val chatId = "a11ce123-2222-4333-8444-555555555555"
        val delegated = buildJsonObject {
            put("type", "task_finished")
            put("chatId", chatId)
        }
        val failed = buildJsonObject {
            put("state", "completed")
            put("type", "task_finished")
            put("status", "failed")
            put("error", "Review failed")
        }
        val waiting =
            wakeup(
                group("all", delegated, task(nextTask)),
                buildJsonObject { put("observation", failed) },
                JsonObject(emptyMap()),
            )
        val opened = mutableListOf<String>()
        compose.setContent {
            CairnTheme("light") {
                Surface {
                    CompositionLocalProvider(
                        LocalLiveWait provides LiveWait(waiting, false, openChat = { opened += it })
                    ) {
                        WaitCard(ActivityWait(waiting))
                    }
                }
            }
        }
        compose.onNodeWithTag("wait-summary").performClick()
        compose.onAllNodesWithText("Tâche déléguée")[0].assertIsDisplayed()
        compose.onNodeWithText("a11ce123").assertIsDisplayed()
        compose.onNodeWithText("La tâche a échoué · Review failed").assertIsDisplayed()
        compose.onAllNodesWithTag("wait-member")[0].performClick()
        assertEquals(listOf(chatId), opened)
    }

    @Test
    fun `large groups page through every condition and open delegated tasks beyond the first page`() {
        val conditions = (0 until 23).map { task("chat-$it") }
        val waiting = wakeup(group("any", *conditions.toTypedArray()))
        val result = buildJsonObject {
            put("state", "completed")
            put("type", "group")
            put("mode", "any")
            putJsonArray("members") {
                conditions.forEachIndexed { index, condition ->
                    addJsonObject {
                        put("condition", condition)
                        put(
                            "result",
                            if (index == 22) finished("chat-22", "succeeded") else JsonNull,
                        )
                    }
                }
            }
        }
        val opened = mutableListOf<String>()
        compose.setContent {
            CairnTheme("light") {
                Surface {
                    Column(Modifier.verticalScroll(rememberScrollState())) {
                        CompositionLocalProvider(
                            LocalLiveWait provides
                                LiveWait(waiting, false, openChat = { opened += it })
                        ) {
                            WaitCard(ActivityWait(waiting, result, observed = true))
                        }
                    }
                }
            }
        }
        compose.onNodeWithText("1/23").assertExists()
        compose.onAllNodesWithTag("wait-member").assertCountEquals(10)
        compose.onNodeWithText("1–10 sur 23").assertExists()
        compose.onNodeWithText("Précédent").assertIsNotEnabled()
        compose.onNodeWithText("Suivant").performScrollTo().performClick()
        compose.onNodeWithText("11–20 sur 23").assertExists()
        compose.onAllNodesWithTag("wait-member")[0].performScrollTo().performClick()
        assertEquals(listOf("chat-10"), opened)
        compose.onNodeWithText("Suivant").performScrollTo().performClick()
        compose.onAllNodesWithTag("wait-member").assertCountEquals(3)
        compose.onNodeWithText("21–23 sur 23").assertExists()
        compose.onNodeWithText("Premier").assertExists()
        compose.onNodeWithText("Suivant").assertIsNotEnabled()
        compose.onNodeWithText("Précédent").performScrollTo().performClick()
        compose.onNodeWithText("11–20 sur 23").assertExists()
    }

    @Test
    fun failureRemainsExplicitWhenDeadlinePasses() {
        val due = pending.copy(wakeAt = now - 1000)
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(LocalLiveWait provides LiveWait(due, false)) {
                    WaitCard(ActivityWait(due))
                }
            }
        }
        compose.onNodeWithText("La tâche a échoué · Reprise imminente").assertIsDisplayed()
    }

    @Test
    fun completedWorkflowWithoutUniquePullDiscardsRegistrationLink() {
        val workflow = buildJsonObject {
            put("pluginId", "github")
            put("type", "github_workflow")
            put("runId", 42)
        }
        val result = JsonObject(workflow + ("repository" to JsonPrimitive("fixture/repo")))
        val links = githubWaitLinks(workflow, listOf("fixture/repo", "PR #7"), result)
        assertEquals(listOf("Actions #42"), links.map { it.label })
    }

    @Test
    fun pausedJobKeepsItsNameAndStatusOutsideTheReceipt() {
        val job =
            wakeup(
                    buildJsonObject {
                        put("type", "job_finished")
                        put("jobId", "android")
                    }
                )
                .copy(
                    display =
                        build.cairn.contracts.WaitDisplay(
                            short = "Tests Android",
                            title = "Tests Android",
                        )
                )
        val result = buildJsonObject {
            put("type", "job_finished")
            put("state", "completed")
            putJsonObject("jobResult") {
                putJsonObject("receipt") {
                    put("exitCode", 0)
                    put("elapsedMs", 2000)
                }
            }
        }
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(LocalLiveWait provides LiveWait(job, true)) {
                    WaitCard(ActivityWait(job, result, observed = true))
                }
            }
        }
        compose
            .onNodeWithText("Tests Android · Reprise quand vous reprendrez la conversation")
            .assertIsDisplayed()
        compose.onNodeWithText("Code 0", substring = true).assertDoesNotExist()
        compose.onNodeWithText("Détails").performClick()
        compose.onNodeWithText("Code 0", substring = true).assertIsDisplayed()
    }

    @Test
    fun successfulTurnNeedingInputIsVisibleInTheSummary() {
        val attention =
            JsonObject(
                finished(failedTask, "succeeded") +
                    ("outcomeStatus" to JsonPrimitive("needs_input"))
            )
        val waiting =
            wakeup(
                group("all", task(failedTask), task(nextTask)),
                buildJsonObject { put("observation", attention) },
                JsonObject(emptyMap()),
            )
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(LocalLiveWait provides LiveWait(waiting, false)) {
                    WaitCard(ActivityWait(waiting))
                }
            }
        }
        compose.onNodeWithText("Attend votre réponse", substring = true).assertIsDisplayed()
        compose.onNodeWithText("1/2").assertIsDisplayed()
    }

    @Test
    fun immediateJobKeepsItsName() {
        val result = buildJsonObject {
            put("type", "job_finished")
            put("state", "completed")
            putJsonObject("jobResult") { put("name", "Tests Android") }
        }
        assertEquals("Tests Android", observedTarget(result))
        val group = buildJsonObject {
            put("type", "group")
            putJsonArray("members") {
                addJsonObject {
                    put("condition", result)
                    put("result", result)
                }
            }
        }
        assertEquals("Tests Android", waitMembers(null, group).single().title)
    }

    @Test
    fun retryAndWarningStayVisibleInEitherOrder() {
        val blocked =
            JsonObject(
                finished(failedTask, "succeeded") + ("outcomeStatus" to JsonPrimitive("blocked"))
            )
        val taskProgress = buildJsonObject { put("observation", blocked) }
        val retry = buildJsonObject { put("lastError", "Busy") }
        val first = wakeup(group("all", task(failedTask), checks), taskProgress, retry)
        val second = wakeup(group("all", checks, task(failedTask)), retry, taskProgress)
        var waiting by mutableStateOf(first)
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(LocalLiveWait provides LiveWait(waiting, false)) {
                    WaitCard(ActivityWait(waiting))
                }
            }
        }
        val label = "Tâche bloquée · Contrôle échoué · nouvel essai"
        compose.onNodeWithText(label, substring = true).assertIsDisplayed()
        compose.runOnIdle { waiting = second }
        compose.onNodeWithText(label, substring = true).assertIsDisplayed()
        assertEquals(
            "https://github.com/dev_team/repo/pull/377",
            githubWaitLinks(checks, listOf("dev_team/repo"), null).single().url,
        )
        assertEquals(emptyList<WaitLink>(), githubWaitLinks(checks, listOf("../repo"), null))
    }

    @Test
    fun unavailableWorkflowNeverShowsAnotherRunsLink() {
        fun workflow(id: Int) = buildJsonObject {
            put("type", "github_workflow")
            put("pluginId", "github")
            put("runId", id)
        }
        val waiting =
            wakeup(
                group("all", workflow(111), workflow(222)),
                buildJsonObject { putJsonObject("observation") { put("state", "unavailable") } },
                buildJsonObject {
                    putJsonObject("display") {
                        put("title", "Workflow")
                        put("short", "Workflow")
                        putJsonArray("details") { add("fixture/repo") }
                    }
                },
            )
        compose.setContent {
            CairnTheme {
                CompositionLocalProvider(LocalLiveWait provides LiveWait(waiting, false)) {
                    WaitCard(ActivityWait(waiting))
                }
            }
        }
        compose.onNodeWithText("Résultat indisponible", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Actions #222").assertDoesNotExist()
        compose.onNodeWithTag("wait-summary").performClick()
        compose.onNodeWithText("Actions #222").assertIsDisplayed()
    }

    /** The same wait once the next delegated task finished too: 2 of its 3 conditions met. */
    private val progressed =
        wakeup(
            group("all", task(failedTask), checks, task(nextTask)),
            buildJsonObject { put("observation", finished(failedTask, "failed")) },
            buildJsonObject { put("nextCheckAt", now + 18_000) },
            buildJsonObject { put("observation", finished(nextTask, "succeeded")) },
        )

    @Composable
    private fun Waiting(wakeup: ChatWakeup) {
        CairnTheme("light") {
            Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                CompositionLocalProvider(
                    LocalLiveWait provides LiveWait(wakeup, paused = false, openChat = {})
                ) {
                    Column(Modifier.padding(16.dp)) { WaitCard(ActivityWait(wakeup)) }
                }
            }
        }
    }

    private fun ring() =
        compose
            .onNodeWithTag("wait-ring", useUnmergedTree = true)
            .captureToImage()
            .asAndroidBitmap()

    /** Applies a change, then shows its first frames: enough for an instant change to show. */
    private fun frames() {
        compose.waitForIdle()
        repeat(3) { compose.mainClock.advanceTimeByFrame() }
    }

    @Test
    fun `the group's ring sweeps to its new share as a result arrives`() {
        var wake by mutableStateOf(pending)
        compose.setContent { Waiting(wake) }
        compose.onNodeWithText("1/3").assertIsDisplayed()
        compose.mainClock.autoAdvance = false

        wake = progressed
        frames()
        compose.onNodeWithText("2/3").assertIsDisplayed()
        val moving = ring()
        compose.mainClock.advanceTimeBy(2_000)

        assertFalse(moving.sameAs(ring()))
    }

    @Test
    fun `a ring shown at rest stays still`() {
        compose.mainClock.autoAdvance = false
        compose.setContent { Waiting(progressed) }
        frames()
        val shown = ring()
        compose.mainClock.advanceTimeBy(2_000)
        assertTrue(shown.sameAs(ring()))
    }

    @Test
    fun `with animations off the ring takes its new share at once`() {
        val resolver =
            ApplicationProvider.getApplicationContext<android.content.Context>().contentResolver
        Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        try {
            var wake by mutableStateOf(pending)
            compose.setContent { Waiting(wake) }
            compose.mainClock.autoAdvance = false

            wake = progressed
            frames()
            val first = ring()
            compose.mainClock.advanceTimeBy(2_000)

            assertTrue(first.sameAs(ring()))
        } finally {
            Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        }
    }

    private fun shot(name: String) {
        val dir = System.getProperty("cairn.screenshots.dir") ?: return
        File(dir).mkdirs()
        File(dir, "$name.png").outputStream().use {
            compose
                .onRoot()
                .captureToImage()
                .asAndroidBitmap()
                .compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
        }
    }
}
