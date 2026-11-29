package build.cairn.app.ui

import build.cairn.app.data.wireJson
import kotlinx.serialization.json.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RuleProblemNodeTest {
    private val definition =
        wireJson
            .parseToJsonElement(
                """{"steps":[{"type":"if","id":"check","condition":{"type":"all","conditions":[{"type":"compare","left":{"type":"formula","expression":"payload.count"},"operator":"equals"}]},
                "then":[{"type":"forEach","id":"each","body":[{"type":"action","id":"reply","action":{"type":"wait"}}]}],"otherwise":[]}]}"""
            )
            .jsonObject

    @Test
    fun aProblemInsideAConditionGroupPointsAtItsStep() {
        assertEquals(
            "/steps/0",
            ruleProblemNode(definition, "/steps/0/condition/conditions/0/right"),
        )
    }

    @Test
    fun aProblemInANestedStepPointsAtTheDeepestStep() {
        assertEquals(
            "/steps/0/then/0/body/0",
            ruleProblemNode(definition, "/steps/0/then/0/body/0/action/seconds"),
        )
    }

    @Test
    fun aProblemOutsideTheStepsPointsAtNoNode() {
        assertNull(ruleProblemNode(definition, "/limits/triggeringsPerHour"))
    }
}
