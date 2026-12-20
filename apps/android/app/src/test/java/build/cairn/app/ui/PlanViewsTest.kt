package build.cairn.app.ui

import android.graphics.Bitmap
import android.provider.Settings
import androidx.compose.foundation.layout.*
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import java.io.File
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
class PlanViewsTest {
    @get:Rule val compose = createComposeRule()

    private val working =
        AgentPlan(
            listOf(
                PlanStep("Explorer le middleware d’authentification", "", PlanStepState.DONE),
                PlanStep("Ajouter la migration d’expiration", "", PlanStepState.DONE),
                PlanStep(
                    "Rafraîchir les jetons dans le middleware",
                    "Rafraîchissement des jetons",
                    PlanStepState.ACTIVE,
                ),
                PlanStep("Couvrir l’expiration par des tests", "", PlanStepState.PENDING),
                PlanStep("Rédiger le changelog", "", PlanStepState.CANCELLED),
            ),
            "Le modèle de données d’abord, puis le middleware.",
            1,
            2,
        )

    @Composable
    private fun Fixture(theme: String = "light", content: @Composable ColumnScope.() -> Unit) {
        CairnTheme(theme) {
            Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                Column(
                    Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                    content = content,
                )
            }
        }
    }

    @Test
    fun `the card follows the plan and folds once it is finished`() {
        var plan by mutableStateOf(working)
        compose.setContent {
            Fixture {
                PlanCard(plan, live = true)
                PlanUpdateRow(
                    PlanUpdate(
                        "plan:1",
                        PlanChange(
                            done = listOf("Ajouter la migration d’expiration"),
                            started = listOf("Rafraîchir les jetons dans le middleware"),
                            cancelled = listOf("Rédiger le changelog"),
                        ),
                        PlanProgress(2, 4),
                    )
                )
            }
        }
        compose.onNodeWithText("EN DIRECT").assertIsDisplayed()
        compose.onNodeWithText("5 étapes", substring = true).assertDoesNotExist()
        compose.onNodeWithText("4 étapes · 2 terminée(s)").assertIsDisplayed()
        compose
            .onNodeWithText("Le modèle de données d’abord, puis le middleware.")
            .assertIsDisplayed()
        compose.onNodeWithText("Rafraîchissement des jetons").assertIsDisplayed()
        compose.onAllNodesWithTag("plan-step").assertCountEquals(5)
        compose
            .onNodeWithTag("plan-update")
            .assertContentDescriptionContains(
                "terminé Ajouter la migration d’expiration",
                substring = true,
            )
            .assertContentDescriptionContains("2 sur 4", substring = true)
        shot("agent-plan-card")

        compose.runOnIdle {
            plan =
                plan.copy(
                    steps =
                        plan.steps.map {
                            it.copy(
                                state =
                                    if (it.state == PlanStepState.CANCELLED) it.state
                                    else PlanStepState.DONE
                            )
                        }
                )
        }
        compose.onNodeWithText("Plan terminé").assertIsDisplayed()
        compose.onAllNodesWithTag("plan-step").assertCountEquals(0)
        compose.onNodeWithText("Plan terminé").performClick()
        compose.onAllNodesWithTag("plan-step").assertCountEquals(5)
    }

    @Test
    fun `the bar names the step in progress and opens the whole plan`() {
        compose.setContent {
            Fixture("dark") {
                Spacer(Modifier.weight(1f))
                PlanBar(working)
            }
        }
        compose
            .onNodeWithTag("plan-bar")
            .assertContentDescriptionEquals(
                "Plan, 2 sur 4 terminée(s). Rafraîchissement des jetons. Afficher le plan"
            )
        shot("agent-plan-bar")
        compose.onNodeWithTag("plan-bar").performClick()
        compose.onNodeWithTag("plan-sheet").assertIsDisplayed()
        compose.onNodeWithText("2 sur 4").assertIsDisplayed()
        compose
            .onNodeWithText("Le modèle de données d’abord, puis le middleware.")
            .assertIsDisplayed()
        shot("agent-plan-sheet")
    }

    @Test
    fun `without a step in progress the bar names the next one`() {
        val waiting =
            working.copy(
                steps =
                    working.steps.map {
                        if (it.state == PlanStepState.ACTIVE) it.copy(state = PlanStepState.PENDING)
                        else it
                    }
            )
        compose.setContent { Fixture { PlanBar(waiting) } }
        compose
            .onNodeWithTag("plan-bar")
            .assertContentDescriptionContains(
                "Suivant : Rafraîchir les jetons dans le middleware",
                substring = true,
            )
    }

    private val finishing =
        AgentPlan(
            listOf(
                PlanStep("Explorer le middleware", "", PlanStepState.DONE),
                PlanStep("Ajouter la migration", "", PlanStepState.ACTIVE),
                PlanStep("Rédiger le changelog", "", PlanStepState.PENDING),
            ),
            "",
            1,
            2,
        )

    private val stepFinished =
        finishing.copy(
            steps =
                finishing.steps.map {
                    if (it.state == PlanStepState.ACTIVE) it.copy(state = PlanStepState.DONE)
                    else it
                }
        )

    private val planFinished =
        finishing.copy(steps = finishing.steps.map { it.copy(state = PlanStepState.DONE) })

    @Composable
    private fun Marks(plan: AgentPlan) {
        Fixture {
            Box(Modifier.testTag("segments")) { PlanSegments(plan.steps) }
            PlanSteps(plan.steps)
            PlanBar(plan)
            PlanCard(plan, live = true)
        }
    }

    private fun image(tag: String, index: Int = 0): Bitmap =
        compose
            .onAllNodesWithTag(tag, useUnmergedTree = true)[index]
            .captureToImage()
            .asAndroidBitmap()

    /** The segments, the new check and the bar's ring, as shown now. */
    private fun marks() =
        mapOf(
            "segments" to image("segments"),
            "check" to image("plan-step-check", 1),
            "ring" to image("plan-bar"),
        )

    /** The first frames after a change is applied: enough for an instant change to show. */
    private fun frames() {
        compose.waitForIdle()
        repeat(3) { compose.mainClock.advanceTimeByFrame() }
    }

    private fun settle() = compose.mainClock.advanceTimeBy(2_000)

    @Test
    fun `a step finished while shown fills its segment, draws its check and sweeps the ring`() {
        var plan by mutableStateOf(finishing)
        compose.setContent { Marks(plan) }
        compose.mainClock.autoAdvance = false

        plan = stepFinished
        frames()
        val moving = marks()
        settle()
        val rest = marks()

        for ((mark, now) in moving) assertFalse(mark, now.sameAs(rest.getValue(mark)))
    }

    @Test
    fun `removing an earlier step preserves the completion of a moved step`() {
        var plan by mutableStateOf(finishing)
        compose.setContent { Marks(plan) }
        compose.mainClock.autoAdvance = false

        plan = stepFinished.copy(steps = stepFinished.steps.drop(1))
        frames()
        val moving = image("plan-step-check")
        val filling = image("segments")
        settle()
        assertFalse(moving.sameAs(image("plan-step-check")))
        assertFalse(filling.sameAs(image("segments")))
    }

    @Test
    fun `a plan completed while shown turns its mark into a check`() {
        var plan by mutableStateOf(stepFinished)
        compose.setContent { Fixture { PlanCard(plan, live = true) } }
        compose.mainClock.autoAdvance = false

        plan = planFinished
        frames()
        val moving = image("plan-mark")
        settle()

        assertFalse(moving.sameAs(image("plan-mark")))
    }

    @Test
    fun `steps and plans shown finished rest without replaying`() {
        compose.mainClock.autoAdvance = false
        compose.setContent { Marks(stepFinished) }
        compose.mainClock.advanceTimeByFrame()
        val first = marks()
        settle()

        for ((mark, later) in marks()) assertTrue(mark, first.getValue(mark).sameAs(later))
    }

    @Test
    fun `with animations off a finished step shows its final state at once`() {
        val resolver =
            ApplicationProvider.getApplicationContext<android.content.Context>().contentResolver
        Settings.Global.putFloat(resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 0f)
        try {
            var plan by mutableStateOf(finishing)
            compose.setContent { Marks(plan) }
            compose.mainClock.autoAdvance = false

            plan = stepFinished
            frames()
            val first = marks()
            settle()

            marks().forEach { (mark, later) ->
                assertTrue(mark, first.getValue(mark).sameAs(later))
            }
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
