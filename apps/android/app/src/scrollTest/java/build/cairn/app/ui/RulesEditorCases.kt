package build.cairn.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.v2.createComposeRule
import build.cairn.app.data.*
import kotlinx.serialization.json.*
import org.junit.*
import org.junit.Assert.*

abstract class RulesEditorCases {
    @get:Rule val compose = createComposeRule()

    @Test
    fun savedSourceKeepsCommentsWhitespaceAndUnicode() {
        val code = "// équipe\nreturn rule({ name: '⏰' })\n"
        val definition = buildJsonObject { put("code", code) }
        assertEquals(code, ruleSource(definition))
        compose.setContent {
            CairnTheme { Column { RuleSourceView(displayRuleSource(definition)) } }
        }
        compose.onNodeWithText(code).assertIsDisplayed()
    }

    @Test
    fun largeListsUseCompactSourceAndStillEscapePrototypeKeys() {
        val values = List(8000) { 0 }.joinToString(",")
        val steps =
            (1..3).joinToString(",") { id ->
                """{"id":"s$id","type":"action","action":{"type":"storeValue","scope":"rule","name":"data$id","value":{"type":"literal","value":{"__proto__":[$values]}}}}"""
            }
        val definition =
            wireJson.parseToJsonElement("""{"name":"Liste","steps":[$steps]}""").jsonObject
        val source = requireNotNull(ruleSource(definition))
        assertTrue(source.contains("""["__proto__"]:"""))
        assertTrue(source.toByteArray().size < 320_000)
        assertTrue(
            JsonObject(definition + ("code" to JsonPrimitive(source)))
                .toString()
                .toByteArray()
                .size < 524_288
        )
    }

    @Test
    fun largeIntegerLiteralsCannotBeRoundedByConversion() {
        for (number in listOf("9007199254740993", "-9007199254740993")) {
            val definition =
                wireJson.parseToJsonElement("""{"steps":[{"value":[$number]}]}""").jsonObject
            assertNull(ruleSource(definition))
            assertTrue(displayRuleSource(definition).contains(number))
            val text = wireJson.parseToJsonElement("""{"steps":[{"value":"$number"}]}""").jsonObject
            assertNotNull(ruleSource(text))
        }
    }

    @Test
    fun oldDefinitionsBecomeJavaScriptWithoutChangingLiteralKeys() {
        val definition =
            wireJson
                .parseToJsonElement("""{"name":"old","steps":[{"__proto__":[true,null,4]}]}""")
                .jsonObject
        val source = requireNotNull(ruleSource(definition))
        assertTrue(source.startsWith("return rule("))
        assertTrue(source.contains("""["__proto__"]:"""))
        assertTrue(source.contains("null"))
        assertTrue(source.contains("true"))
    }
}
