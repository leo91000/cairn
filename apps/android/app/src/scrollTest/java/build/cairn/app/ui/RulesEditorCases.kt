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
        val definition = buildJsonObject {
            put("code", code)
            put("name", "⏰")
        }
        assertEquals(code, ruleSource(definition).text)
        compose.setContent {
            CairnTheme { Column { SavedRuleSource(definition) } }
        }
        compose.onNodeWithText(code).assertIsDisplayed()
        compose.onNodeWithText("Voir la règle compilée enregistrée").performClick()
        compose.onNodeWithText("{\n    \"name\": \"⏰\"\n}").assertIsDisplayed()
    }

    @Test
    fun versionsLoadOlderSnapshotsOnDemand() {
        compose.setContent {
            CairnTheme {
                RuleVersionsPanel({}) { cursor ->
                    val json =
                        if (cursor == null) """{"versions":[{"version":2}],"nextCursor":"1"}"""
                        else {
                            check(cursor == "1")
                            """{"versions":[{"version":1,"definition":{"name":"Archive","code":"return original()"}}]}"""
                        }
                    wireJson.parseToJsonElement(json).jsonObject
                }
            }
        }
        compose.onNodeWithText("Version 2").assertIsDisplayed()
        compose.onNodeWithText("Charger les versions précédentes").performClick()
        compose.onNodeWithText("Charger les versions précédentes").assertDoesNotExist()
        compose.onNodeWithText("Version 2").assertExists()
        compose.onNodeWithText("Version 1").assertExists()
        compose.onNodeWithText("Voir le code").performClick()
        compose.onNodeWithText("return original()").assertExists()
    }

    @Test
    fun largeCompiledPreviewsStayCompactAndCopyOnePageForOversizedText() {
        val values = List(8000) { 0 }.joinToString(",")
        val steps = (1..6).joinToString(",") { """{"action":{"value":{"value":[$values]}}}""" }
        val definition =
            wireJson
                .parseToJsonElement("""{"code":"return original()","steps":[$steps]}""")
                .jsonObject
        val compiled = compiledSource(definition)
        assertEquals(JsonObject(definition - "code").toString(), compiled)
        val text = "a".repeat(15_999) + "😀" + compiled.repeat(4)
        val pages = ruleTextPages(text)
        assertEquals(text, pages.joinToString(""))
        assertTrue(pages.all { it.length <= 16_000 && !it.last().isHighSurrogate() })
        compose.setContent {
            CairnTheme { Column { RuleSourceView(text) } }
        }
        compose.onNodeWithText("Copier cette page").assertExists()
        compose.onNodeWithText("Suivant").performClick()
        compose.onNodeWithText(pages[1]).assertExists()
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
        val source = ruleSource(definition).text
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
    fun legacyVersionTooLargeForCompactCodePointsToApi() {
        val prompt = "a".repeat(45_000)
        val steps =
            (1..6).joinToString(",") { id ->
                """{"id":"s$id","type":"action","action":{"type":"startAgent","agentId":"a","prompt":{"type":"literal","value":"$prompt"}}}"""
            }
        val definition =
            wireJson.parseToJsonElement("""{"name":"Liste","steps":[$steps]}""").jsonObject
        assertTrue(requireNotNull(ruleSource(definition).problem).contains("API"))
        assertTrue(displayRuleSource(definition).contains(definition.toString()))
    }

    @Test
    fun lossyNumbersAreNeverOfferedAsJavaScript() {
        for (number in listOf("9007199254740993", "-9007199254740993", "1.0", "1.0e2", "-0.0")) {
            val definition =
                wireJson.parseToJsonElement("""{"steps":[{"value":[$number]}]}""").jsonObject
            assertTrue(requireNotNull(ruleSource(definition).problem).contains("API"))
            assertFalse(displayRuleSource(definition).contains("return rule("))
            assertTrue(displayRuleSource(definition).contains(number))
            val text = wireJson.parseToJsonElement("""{"steps":[{"value":"$number"}]}""").jsonObject
            assertNull(ruleSource(text).problem)
        }
    }

    @Test
    fun oldDefinitionsBecomeJavaScriptWithoutChangingLiteralKeys() {
        val definition =
            wireJson
                .parseToJsonElement("""{"name":"old","steps":[{"__proto__":[true,null,4]}]}""")
                .jsonObject
        val source = ruleSource(definition).text
        assertTrue(source.startsWith("return rule("))
        assertTrue(source.contains("""["__proto__"]:"""))
        assertTrue(source.contains("null"))
        assertTrue(source.contains("true"))
    }
}
