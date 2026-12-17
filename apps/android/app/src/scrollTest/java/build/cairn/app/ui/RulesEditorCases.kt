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
        compose.setContent { CairnTheme { Column { RuleSourceView(ruleSource(definition)) } } }
        compose.onNodeWithText(code).assertIsDisplayed()
    }

    @Test
    fun oldDefinitionsBecomeJavaScriptWithoutChangingLiteralKeys() {
        val definition =
            wireJson
                .parseToJsonElement("""{"name":"old","steps":[{"__proto__":[true,null,4]}]}""")
                .jsonObject
        val source = ruleSource(definition)
        assertTrue(source.startsWith("return rule("))
        assertTrue(source.contains("""["__proto__"]:"""))
        assertTrue(source.contains("null"))
        assertTrue(source.contains("true"))
    }
}
