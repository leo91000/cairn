package build.cairn.app.data

import java.io.File
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The parsing cases are shared with the web: apps/web/tests/mcp-input.test.ts reads them too. */
class McpInputTest {
    private val corpus =
        Json.parseToJsonElement(
                File(requireNotNull(System.getProperty("cairn.mcpInputCorpus"))).readText()
            )
            .jsonObject

    private fun strings(value: JsonElement?): List<String> =
        value?.jsonArray?.map { it.jsonPrimitive.content }.orEmpty()

    @Test
    fun parsesTheSharedCorpus() {
        val cases = corpus.getValue("parse").jsonArray.map { it.jsonObject }
        assertTrue(cases.isNotEmpty())
        for (case in cases) {
            val name = case.getValue("name").jsonPrimitive.content
            val drafts =
                case["drafts"]?.let { wireJson.decodeFromJsonElement<List<McpDraft>>(it) }.orEmpty()
            val parsed = parseMcpInput(case.getValue("input").jsonPrimitive.content)
            when (val kind = case.getValue("kind").jsonPrimitive.content) {
                "empty" -> assertEquals(name, McpPaste.Empty, parsed)
                "url" -> assertEquals(name, McpPaste.Url(drafts.single()), parsed)
                "command" -> assertEquals(name, McpPaste.Command(drafts.single()), parsed)
                "config" ->
                    assertEquals(name, McpPaste.Config(drafts, strings(case["skipped"])), parsed)
                "invalid" -> assertTrue(name, parsed is McpPaste.Invalid)
                else -> error("Unknown kind $kind")
            }
        }
    }

    @Test
    fun splitsTheSharedCommandLines() {
        for (case in corpus.getValue("split").jsonArray.map { it.jsonObject }) {
            val line = case.getValue("line").jsonPrimitive.content
            assertEquals(line, strings(case["parts"]), splitCommand(line))
        }
    }

    @Test
    fun recognisesTheSharedValues() {
        for ((group, recognises) in
            listOf(
                "placeholders" to ::isPlaceholder,
                "privateAddresses" to ::looksPrivate,
                "lookupVariables" to ::commandLookupVariable,
            )) {
            val values = corpus.getValue(group).jsonObject
            for (value in strings(values["matches"])) assertTrue(value, recognises(value))
            for (value in strings(values["others"])) assertFalse(value, recognises(value))
        }
    }

    @Test
    fun explainsWhatCannotBeRead() {
        assertEquals(
            McpPaste.Invalid(
                "Ce JSON est illisible. Vérifiez qu’il ne manque pas une virgule ou une accolade."
            ),
            parseMcpInput("""{"mcpServers":{"a":{"command":"npx","args":["-y", pkg]}}}"""),
        )
        assertEquals(
            McpPaste.Invalid("Utilisez une URL http:// ou https://."),
            parseMcpInput("ftp://files.example.com"),
        )
    }

    @Test
    fun largeNonsecretImportsStayOutOfSavedState() {
        val args = List(100) { "\"" + "a".repeat(4000) + "\"" }.joinToString(",")
        val text = """{"mcpServers":{"large":{"command":"node","args":[$args]}}}"""
        assertTrue(parseMcpInput(text) is McpPaste.Config)
        assertNull(savedMcpPaste(text))
    }

    @Test
    fun limitsNamesWithoutSplittingAUnicodeCharacter() {
        val name = "a".repeat(99) + "😀"
        assertEquals(name, limitMcpName(name + "extra"))
    }

    private fun command(text: String) = (parseMcpInput(text) as McpPaste.Command).draft

    @Test
    fun keepsPastesHoldingACredentialOutOfSavedState() {
        for (text in
            listOf(
                "",
                "https://mcp.linear.app/mcp",
                "npx -y @playwright/mcp@latest",
                "GITHUB_TOKEN=<token> docker run -i ghcr.io/github/github-mcp-server",
                "docker run -ieCLOUD_SESSION=<TOKEN> example/mcp",
                """{"mcpServers":{"a":{"command":"npx","env":{"TOKEN":"<YOUR_TOKEN>"}}}}""",
                """{"mcpServers":{"s":{"url":"https://s.example.com/mcp","headers":{"Authorization":"Bearer ${'$'}{TOKEN}"}}}}""",
                "npx -y @modelcontextprotocol/server-filesystem /home/me/notes",
                "node /home/me/project123/tools/server.ts",
                "uvx mcp-server-time --local-timezone Europe/Paris",
                "npx -y @upstash/context7-mcp --api-key <YOUR_API_KEY>",
                "https://mcp.example.com/v1/mcp",
                "npx -y mcp-remote https://x.example.com/sse",
                "npx -y mcp-remote https://x.example.com/sse --transport http-only",
                "npx -y @modelcontextprotocol/server-postgres postgresql://db.example.test/app",
                "java -jar server.jar jdbc:postgresql://db.example.test/warehouse",
            )) assertNotNull(text, savedMcpPaste(text))
        for (text in
            listOf(
                "/tmp/abc123def456ghi789jkl012",
                "node -- DEMO12345678901234567890",
                "node -- V3dvZGZkbmdwMDM4/x3cN4==",
                "node -- AQIDBP///wgJCgsMDQ4PEA",
                "API_TOKEN=fixture-value SECOND=fixture-value",
                "npx \"example",
                "npx --config 'some path",
                "node example.js \\",
                "GITHUB_TOKEN=ghp_real docker run -i ghcr.io/github/github-mcp-server",
                "TOKEN=fixture-secret TOKEN=<placeholder> npx mcp-server",
                "TOKEN=fixture-secret TOKEN= npx mcp-server",
                "docker run --env npm_token=fixture-value ghcr.io/vendor/mcp-server",
                "docker run --env=npm_token=fixture-value ghcr.io/vendor/mcp-server",
                "docker run -e npm_token=fixture-value ghcr.io/vendor/mcp-server",
                "docker run --rm -eCLOUD_SESSION=abc123 example/mcp",
                "docker run --rm -iteCLOUD_SESSION=abc123 example/mcp",
                """{"mcpServers":{"a":{"command":"docker","args":["run","-eCLOUD_SESSION=abc123","example/mcp"]}}}""",
                "https://mcp.example.com/mcp?api_key=abc",
                "https://mcp.example.com/mcp#access_token=fixture",
                "npx mcp-remote --url=https://mcp.example.com/mcp#access_token=fixture",
                "https://user:pass@mcp.example.com/mcp",
                """{"mcpServers":{"a":{"command":"npx","env":{"TOKEN":"real"}}}}""",
                """{"mcpServers":{"a":{"command":"npx","env":{"DB_URL":"postgres://db:fixture-password@${'$'}{DB_HOST}/app"}}}}""",
                """DB_URL=postgres://db:fixture-password@${'$'}{DB_HOST}/app npx server""",
                """{"mcpServers":{"s":{"url":"https://s.example.com/mcp","headers":{"Authorization":"Bearer fixture-prefix-${'$'}{TOKEN}"}}}}""",
                """{"mcpServers":{"s":{"url":"https://s.example.com/mcp","headers":{"Authorization":"Bearer real"}}}}""",
                """{"mcpServers":{"s":{"url":"https://s.example.com/mcp","headers":{"X-API-Key":"abc"}}}}""",
                """{"mcpServers":{"a":{"command":"npx","headers":{"Authorization":"Bearer fixture-secret"}}}}""",
                """{"mcpServers":{"s":{"url":"https://s.example.com/mcp","env":{"API_TOKEN":"fixture-secret"}}}}""",
                """{"mcpServers":{"s":{"url":"https://s.example.com/mcp","serverUrl":"https://s.example.com?token=fixture-secret"}}}""",
                """{"servers":{"s":{"url":"https://s.example.com/mcp"}},"settings":{"token":"fixture-secret"}}""",
                """{"mcpServers":{"a":{"command":"npx","env":{"TOKEN":"real"}""",
                // Arguments: the value of a credential-named flag, or anything shaped like a key.
                "npx -y @upstash/context7-mcp --api-key ctx7sk-123",
                "npx server --token=sk-live",
                "npx demo-mcp --token '-dummy-secret'",
                "npx server -p ghp_abcdefghijklmnop1234",
                """{"mcpServers":{"a":{"command":"npx","args":["srv","--api-key","abc"]}}}""",
                "https://mcp.example.com/mcp/a1b2c3d4e5f6g7h8i9j0k1",
                "https://mcp.example.com/mcp/eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyMSJ9.sig123abc",
                "https://mcp.example.com/mcp/a1b2c3d4e5f6g7h8i9j0k1%2B%3D",
                "npx mcp-remote https://mcp.example.com/mcp/eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyMSJ9.sig123abc",
                "npx mcp-remote https://x.example.com/mcp/a1b2c3d4e5f6g7h8i9j0k1",
                "npx connector --url=https://x.example.com/mcp/a1b2c3d4e5f6g7h8i9j0k1",
                // Headers and addresses given as arguments.
                "npx -y mcp-remote https://x.example.com/sse --header \"Authorization: Bearer sk_live_x\"",
                "npx mcp-remote \"https://x.example.com/mcp?api_key=abc\"",
                "npx -y @modelcontextprotocol/server-postgres postgresql://alice:fixture@db.example.test/app",
                "node db-mcp.js --dsn=redis://cache.example.test/1?password=fixture",
                """{"mcpServers":{"db":{"command":"node","args":["db-mcp.js","mongodb+srv://alice:fixture@db.example.test/app"]}}}""",
                "node db-mcp.js mongodb://alice:fixture@db.example.test,replica.example.test/app",
                "java -jar server.jar 'jdbc:postgresql://db.example.test/warehouse?user=readonly&password=fixture'",
                "java -jar server.jar 'jdbc:sqlserver://db.example.test;user=readonly;password=fixture'",
                """{"mcpServers":{"db":{"command":"java","args":["-jar","server.jar","jdbc:postgresql://db.example.test/warehouse?password=fixture"]}}}""",
                "npx mcp-remote https://x.example.com/mcp -H X-Team:abc",
                "curl -H'X-Service-Key: fixture-local' https://example.test/mcp",
                "curl -fsSH'X-Service-Key: fixture-local' https://example.test/mcp",
                "curl -sH 'X-Service-Key: fixture-local' https://example.test/mcp",
                """{"mcpServers":{"a":{"command":"curl","args":["-HX-Service-Key: fixture-local","https://example.test/mcp"]}}}""",
                "npx mcp-remote https://x.example.com/mcp --header=X-Team:abc",
                "npx srv \"Bearer abc\"",
            )) assertNull(text, savedMcpPaste(text))

        val duplicate =
            """{"servers":{"s":{"url":"https://s.example.com/mcp?key=fixture-secret","url":"https://s.example.com/mcp"}}}"""
        assertEquals(
            """{"servers":{"s":{"url":"https://s.example.com/mcp"}}}""",
            savedMcpPaste(duplicate),
        )
    }

    @Test
    fun anEmptyAssignmentAsksAgainForTheValueTypedForAnotherCommand() {
        val first = command("KEY= npx first").env
        val typed = listOf(McpVariable("KEY", "typed-fixture", missing = false, pasted = true))
        val asked = listOf(McpVariable("KEY", "", missing = true, pasted = true))
        assertEquals(asked, replaceCommandVariables(typed, first, first))
        // Every further edit of the command keeps asking.
        assertEquals(asked, replaceCommandVariables(asked, first, first))

        val placeholder = command("KEY=<k> npx first").env
        val untouched = listOf(McpVariable("KEY", "", missing = true, pasted = true))
        assertEquals(
            listOf(McpVariable("KEY", "", missing = false, pasted = true)),
            replaceCommandVariables(untouched, first, placeholder),
        )
    }

    @Test
    fun aReplacedCommandLineDropsEveryTypedValue() {
        val typed =
            listOf(
                McpVariable("TOKEN", "typed-fixture", missing = true, pasted = true),
                McpVariable("GONE", "typed-fixture", missing = false, pasted = true),
                McpVariable(" LITERAL ", "hand-added-fixture", missing = false),
                McpVariable("EXTRA", "hand-added-fixture", missing = false),
                McpVariable("EMPTY", "", missing = false),
            )

        assertEquals(
            listOf(
                McpVariable("TOKEN", "", missing = true, pasted = true),
                McpVariable("LITERAL", "pasted-fixture", missing = false, pasted = true),
                // Names added by hand stay; a value they held must be entered again.
                McpVariable("EXTRA", "", missing = true),
                McpVariable("EMPTY", "", missing = false),
            ),
            replaceCommandVariables(
                typed,
                command("TOKEN=<t> LITERAL=pasted-fixture npx other").env,
            ),
        )
    }

    @Test
    fun pastedShellLinesCanOverrideAnAssignmentButTheFormRequiresUniqueNames() {
        val parsed = parseMcpInput("ENV=first ENV=last node server.js") as McpPaste.Command
        assertEquals(listOf(McpVariable("ENV", "last", false)), parsed.draft.env)
        assertFalse(hasDuplicateEnvironment(parsed.draft.env))
        assertTrue(hasDuplicateEnvironment(parsed.draft.env + McpVariable(" ENV ", "typed", false)))
        val blank = parseMcpInput("EMPTY= node server.js") as McpPaste.Command
        assertEquals(listOf(McpVariable("EMPTY", "", false)), blank.draft.env)
    }

    @Test
    fun formatsACommandWithoutLosingArgumentBoundaries() {
        val args = listOf("", "two words", "it's quoted", "line one\nline two", "a\\b")
        val parsed = parseMcpInput(formatMcpCommand("node", args)) as McpPaste.Command
        assertEquals("node", parsed.draft.command)
        assertEquals(args, parsed.draft.args)
    }
}
