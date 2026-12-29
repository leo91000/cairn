package build.cairn.app.ui

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextLayoutResult
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.data.*
import kotlinx.serialization.json.*
import org.junit.*
import org.junit.Assert.*

internal fun SemanticsNodeInteraction.ruleLayout(): AnnotatedString {
    val layouts = mutableListOf<TextLayoutResult>()
    performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
    return layouts.single().layoutInput.text
}

abstract class RulesEditorCases {
    @get:Rule val compose = createComposeRule()

    @Test
    fun mainAgentPromptRedactsClipboardBeforeSavingRestoringOrOpeningAConversation() {
        var asked: String? = null
        val restoration = StateRestorationTester(compose)
        restoration.setContent {
            CairnTheme { RuleAskField("Décrire la règle") { asked = it } }
        }
        val app = ApplicationProvider.getApplicationContext<Application>()
        val field = compose.onNodeWithTag("rule-ask")
        field.performClick()
        compose.runOnIdle {
            app.getSystemService(ClipboardManager::class.java)
                .setPrimaryClip(
                    ClipData.newPlainText("fixture", "before ghp_0123456789abcdefghij after")
                )
        }
        field.performSemanticsAction(SemanticsActions.PasteText)
        val expected = "before [secret retiré] after"
        field.assertTextContains(expected)
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithTag("rule-ask").assertTextContains(expected)
        compose.onNodeWithContentDescription("Confier à l’agent principal").performClick()
        compose.runOnIdle { assertEquals(expected, asked) }
    }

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
        val shown = compose.onNodeWithText(code).assertIsDisplayed().ruleLayout()
        assertEquals(code, shown.text)
        assertTrue(shown.spanStyles.map { it.item.color }.distinct().size >= 3)
        compose.onNodeWithText("Voir la règle compilée enregistrée").performClick()
        val json =
            compose.onNodeWithText("{\n    \"name\": \"⏰\"\n}").assertIsDisplayed().ruleLayout()
        assertEquals(
            listOf("\"name\"", "\"⏰\""),
            json.spanStyles.map { json.text.substring(it.start, it.end) },
        )
    }

    @Test
    fun draftColorsKeepOriginalOffsetsAndBoundLargeInputs() {
        lateinit var syntax: RuleSyntax
        compose.setContent { CairnTheme { syntax = rememberRuleSyntax() } }
        val code = "/* ⏰\n */ const n = 42; log('it\\'s //') // test"
        val draft = syntax.filter(AnnotatedString(code))
        assertEquals(code, draft.text.text)
        assertEquals(
            listOf("/* ⏰\n */", "const", "42", "log", "'it\\'s //'", "// test"),
            draft.text.spanStyles.map { code.substring(it.start, it.end) },
        )
        for (offset in 0..code.length) {
            assertEquals(offset, draft.offsetMapping.originalToTransformed(offset))
            assertEquals(offset, draft.offsetMapping.transformedToOriginal(offset))
        }
        for (large in listOf("//".padEnd(64001), "1,".repeat(4097))) {
            val text = AnnotatedString(large)
            assertSame(text, syntax.highlight(text))
        }
    }

    @Test
    fun overlapLinksOnlyVisibleConversations() {
        var opened = ""
        compose.setContent {
            CairnTheme {
                Column {
                    RuleOverlapNotice(buildJsonObject {}, false) { fail() }
                    RuleOverlapNotice(buildJsonObject { put("conversationId", "chat") }, true) {
                        opened = it
                    }
                }
            }
        }
        compose.onNodeWithText("Lancement ignoré", substring = true).assertIsDisplayed()
        compose.onNodeWithText("trois chevauchements", substring = true).assertIsDisplayed()
        compose.onNodeWithText("Voir la conversation en cause").performClick()
        assertEquals("chat", opened)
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
