package build.cairn.app.data

import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Mirrors apps/web/tests/mcp-input.test.ts case for case. */
class McpInputTest {
    @Test
    fun commandProgramIgnoresFlagsOfTheSameTarget() {
        fun program(line: String) = commandProgram((parseMcpInput(line) as McpPaste.Command).draft)

        assertFalse(
            program("XDG_CONFIG_HOME=/opt/provider-a bunx vendor-mcp") ==
                program("XDG_CONFIG_HOME=/opt/provider-b bunx vendor-mcp")
        )
        assertEquals(
            program("pnpm dlx @example/mcp --first"),
            program("pnpm dlx @example/mcp --second"),
        )
        assertFalse(
            program("pnpm dlx @example/other --first") == program("pnpm dlx @example/mcp --first")
        )
        assertEquals(program("my-mcp-server --first"), program("my-mcp-server --second"))
        assertFalse(program("node first.js --flag") == program("node second.js --flag"))
        assertFalse(program("sh -c 'first' --flag") == program("sh -c 'second' --flag"))
        assertFalse(program("mise exec -- first-mcp") == program("mise exec -- second-mcp"))
        assertFalse(program("go run ./first") == program("go run ./second"))
        assertFalse(program("wrapper first --flag") == program("wrapper second --flag"))
        assertFalse(program("wrapper --target=first") == program("wrapper --target=second"))
        assertEquals(program("python -m package alpha"), program("python -m package beta"))
        assertFalse(program("python -m package alpha") == program("python -m other alpha"))
        assertFalse(
            program("python3 -m runpy first_server") == program("python3 -m runpy second_server")
        )
        assertFalse(
            program("python3 -mrunpy first_server") == program("python3 -mrunpy second_server")
        )
        assertFalse(
            program("python -c inline-program first") == program("python -c inline-program second")
        )
        assertEquals(
            program("python -u -W ignore ./server.py --mode fast"),
            program("python -u -W ignore ./server.py --mode slow"),
        )
        assertEquals(program("python3 -u ./server.py"), program("python3 ./server.py"))
        assertEquals(program("python3 -uv -I ./server.py"), program("python3 -I ./server.py"))
        assertFalse(program("python3 -uv -I ./server.py") == program("python3 ./server.py"))
        assertEquals(program("python3 -Buq ./server.py"), program("python3 -B ./server.py"))
        assertEquals(program("python3 -Bum vendor_mcp"), program("python3 -Bm vendor_mcp"))
        assertEquals(program("python3 -m vendor_mcp"), program("python3 -mvendor_mcp"))
        assertEquals(program("python3 -Bum vendor_mcp"), program("python3 -B -mvendor_mcp"))
        assertEquals(
            program("python3 -W ignore ./server.py"),
            program("python3 -Wignore ./server.py"),
        )
        assertFalse(program("python3 -Bum vendor_mcp") == program("python3 -m vendor_mcp"))
        assertFalse(
            program("python3 -W ignore ./server.py") == program("python3 -W error ./server.py")
        )
        assertEquals(
            program("python -Imexample.server alpha"),
            program("python -Imexample.server beta"),
        )
        assertEquals(
            program("node --no-warnings ./server.js --mode fast"),
            program("node --no-warnings ./server.js --mode slow"),
        )
        assertEquals(program("node --no-warnings ./server.js"), program("node ./server.js"))
        assertEquals(
            program("node --watch --watch-preserve-output server.mjs --port 3000"),
            program("node --watch --watch-preserve-output server.mjs --port 3001"),
        )
        assertEquals(
            program("node --watch --watch-preserve-output server.mjs"),
            program("node --watch server.mjs"),
        )
        assertEquals(
            program("node --trace-warnings --require first ./server.js"),
            program("node --require first ./server.js"),
        )
        assertFalse(
            program("node --require=--no-warnings ./server.js") == program("node ./server.js")
        )
        assertFalse(
            program("node --require first ./server.js") ==
                program("node --require second ./server.js")
        )
        assertEquals(
            program("node -r ./setup.cjs ./server.js"),
            program("node --require ./setup.cjs ./server.js"),
        )
        assertEquals(
            program("node -r ./setup.cjs ./server.js"),
            program("node --require=./setup.cjs ./server.js"),
        )
        assertFalse(
            program("node -r ./setup.cjs ./server.js") == program("node -r=./setup.cjs ./server.js")
        )
        assertEquals(program("node -- server.js"), program("node server.js"))
        assertFalse(program("node -r -- server.js") == program("node server.js"))
        assertFalse(program("node -- inspect") == program("node inspect"))
        assertFalse(program("node inspect alpha.js") == program("node inspect beta.js"))
        assertFalse(program("tsx -- watch") == program("tsx watch"))
        assertFalse(program("node --print --eval=first") == program("node --print --eval=second"))
        assertFalse(
            program("npm exec mcp-server --package=alpha") ==
                program("npm exec mcp-server --package=beta")
        )
        assertEquals(
            program("npm exec @sample/mcp /first"),
            program("npm exec @sample/mcp /second"),
        )
        assertEquals(
            program("npm exec @sample/mcp /first --package=alpha"),
            program("npm exec @sample/mcp /second --package=alpha"),
        )
        assertFalse(
            program("npm exec @sample/mcp /first --package=alpha") ==
                program("npm exec @sample/mcp /first --package=beta")
        )
        assertFalse(
            program("npm exec @sample/mcp node first.js") ==
                program("npm exec @sample/mcp node second.js")
        )
        assertEquals(
            program("npm exec @sample/mcp /first --"),
            program("npm exec -- @sample/mcp /second"),
        )
        assertEquals(
            program("npx -y @example/mcp --config=alpha"),
            program("npx -y @example/mcp --config=beta"),
        )
        assertEquals(program("npx -y @example/mcp"), program("npx --yes @example/mcp"))
        assertFalse(
            program("npx --package -y mcp-server") == program("npx --package --yes mcp-server")
        )
        assertFalse(program("npx -y @example/mcp") == program("npx @example/mcp"))
        assertEquals(
            program("npx --yes --package @vendor/mcp server"),
            program("npx -y -p @vendor/mcp server"),
        )
        assertEquals(
            program("npx --yes --package=@vendor/mcp server"),
            program("npx -y -p @vendor/mcp server"),
        )
        assertFalse(
            program("npx --yes --package @vendor/other server") ==
                program("npx -y -p @vendor/mcp server")
        )
        assertEquals(
            program("npx -y @modelcontextprotocol/server-filesystem \"/home/me/My Notes\""),
            program("npx -y @modelcontextprotocol/server-filesystem \"/home/me/Other Notes\""),
        )
        assertFalse(
            program("npx -y --package=alpha mcp-server") ==
                program("npx -y --package=beta mcp-server")
        )
        assertEquals(
            program("pnpm exec service-mcp --config=alpha"),
            program("pnpm exec service-mcp --config=beta"),
        )
        assertEquals(
            program("pnpm exec mcp-server-filesystem \"/home/me/Notes A\""),
            program("pnpm exec mcp-server-filesystem \"/home/me/Notes B\""),
        )
        assertEquals(
            program("pnpm -r --filter=alpha exec service-mcp --config=alpha"),
            program("pnpm -r --filter=alpha exec service-mcp --config=beta"),
        )
        assertFalse(
            program("pnpm --filter=alpha exec service-mcp") ==
                program("pnpm --filter=beta exec service-mcp")
        )
        assertEquals(
            program("npm exec --package=alpha -- mcp-server --first"),
            program("npm exec --package=alpha -- mcp-server --second"),
        )
        assertEquals(
            program("npm --prefix /project exec -- service-mcp --mode fast"),
            program("npm --prefix /project exec -- service-mcp --mode slow"),
        )
        assertFalse(
            program("npm --prefix /project exec -- service-mcp") ==
                program("npm --prefix /other exec -- service-mcp")
        )
        assertFalse(
            program("npm exec mcp-server --workspace=alpha -- --first") ==
                program("npm exec mcp-server --workspace=beta -- --first")
        )
        assertFalse(
            program("npm exec npx -- -y first-mcp") == program("npm exec npx -- -y second-mcp")
        )
        assertFalse(program("npx node@22 first.js") == program("npx node@22 second.js"))
        assertFalse(
            program("npx -y corepack pnpm dlx @sample/first-mcp") ==
                program("npx -y corepack pnpm dlx @sample/second-mcp")
        )
        assertFalse(
            program("npx -y wrapper pnpm dlx @sample/first-mcp") ==
                program("npx -y wrapper pnpm dlx @sample/second-mcp")
        )
        assertFalse(
            program("PYTHONPATH=/opt/provider-a python -m vendor_mcp") ==
                program("PYTHONPATH=/opt/provider-b python -m vendor_mcp")
        )
        assertEquals(
            program("LOG_LEVEL=debug python -m vendor_mcp"),
            program("LOG_LEVEL=warn python -m vendor_mcp"),
        )
        assertFalse(
            program("PYTHONPATH=/opt/fallback PYTHONSAFEPATH= python -m server") ==
                program("PYTHONPATH=/opt/fallback PYTHONSAFEPATH=1 python -m server")
        )
        assertEquals(
            program("PYTHONUNBUFFERED=0 python -m server"),
            program("PYTHONUNBUFFERED=1 python -m server"),
        )
        assertEquals(
            program("NODE_NO_WARNINGS=0 node server.js"),
            program("NODE_NO_WARNINGS=1 node server.js"),
        )
        assertFalse(
            program("RUBYPATH=/opt/provider-a ruby -S service-mcp") ==
                program("RUBYPATH=/opt/provider-b ruby -S service-mcp")
        )
        assertFalse(
            program("DOCKER_CONTEXT=alpha docker run -i image/mcp") ==
                program("DOCKER_CONTEXT=beta docker run -i image/mcp")
        )
        assertFalse(
            program("DOCKER_HOST=unix:///alpha docker run -i image/mcp") ==
                program("DOCKER_HOST=unix:///beta docker run -i image/mcp")
        )
        assertFalse(
            program("npx --yes --package ts-node ts-node-esm first.ts") ==
                program("npx --yes --package ts-node ts-node-esm second.ts")
        )
        assertFalse(
            program("npx unknown-runner first.ts --flag") ==
                program("npx unknown-runner second.ts --flag")
        )
        assertFalse(
            program("pnpm exec npm run start --prefix alpha") ==
                program("pnpm exec npm run start --prefix beta")
        )
        assertEquals(
            program("pnpm dlx --package=alpha mcp-server --mode fast"),
            program("pnpm dlx --package=alpha mcp-server --mode slow"),
        )
        assertFalse(
            program("pnpm dlx mcp-server --package=alpha") ==
                program("pnpm dlx mcp-server --package=beta")
        )
        assertFalse(
            program("tsx watch ./first.ts --mode alpha") ==
                program("tsx watch ./second.ts --mode alpha")
        )
        assertEquals(
            program("tsx watch --clear-screen=false ./server.ts"),
            program("tsx watch ./server.ts"),
        )
        assertEquals(
            program("tsx --no-cache ./server.ts --mode fast"),
            program("tsx --no-cache ./server.ts --mode slow"),
        )
        assertFalse(
            program("tsx --tsconfig first.json ./server.ts") ==
                program("tsx --tsconfig second.json ./server.ts")
        )
        assertFalse(
            program("TSX_TSCONFIG_PATH=/opt/a/tsconfig.json tsx watch ./server.ts") ==
                program("TSX_TSCONFIG_PATH=/opt/b/tsconfig.json tsx watch ./server.ts")
        )
        assertEquals(
            program("tsx watch --include config.json ./first.ts --mode alpha"),
            program("tsx watch --include config.json ./first.ts --mode beta"),
        )
    }

    @Test
    fun unsupportedAuthorizationSchemesAreNotBareTokenPlaceholders() {
        val parsed =
            config(
                """{"mcpServers":{
                "basic":{"url":"https://remote.example.test/mcp","headers":{"Authorization":"Basic ${'$'}{AUTH_B64}"}},
                "digest":{"url":"https://remote.example.test/mcp","headers":{"Authorization":"Digest <AUTH>"}},
                "standalone":{"url":"https://remote.example.test/mcp","headers":{"Authorization":"${'$'}{input:mcpToken}"}},
                "bearer":{"url":"https://remote.example.test/mcp","headers":{"Authorization":"Bearer ${'$'}{TOKEN}"}}
            }}"""
            )
        assertEquals(
            listOf(listOf("Authorization"), listOf("Authorization"), emptyList(), emptyList()),
            parsed.drafts.map { it.unsupportedHeaders },
        )
        assertEquals(listOf(false, false, true, true), parsed.drafts.map { it.tokenMissing })
    }

    @Test
    fun largeNonsecretImportsStayOutOfSavedState() {
        val args = List(100) { "\"" + "a".repeat(4000) + "\"" }.joinToString(",")
        val text = """{"mcpServers":{"large":{"command":"node","args":[$args]}}}"""
        assertTrue(parseMcpInput(text) is McpPaste.Config)
        assertNull(savedMcpPaste(text))
    }

    @Test
    fun aBearerSchemeWithoutACredentialPromptsForAToken() {
        val remote =
            config(
                    """{"mcpServers":{"remote":{"url":"https://remote.example.test/mcp","headers":{"Authorization":"Bearer "}}}}"""
                )
                .drafts
                .single()
        assertTrue(remote.tokenMissing)
        assertEquals("", remote.token)
        assertTrue(remote.unsupportedHeaders.isEmpty())
    }

    @Test
    fun limitsNamesWithoutSplittingAUnicodeCharacter() {
        val name = "a".repeat(99) + "😀"
        assertEquals(name, limitMcpName(name + "extra"))
    }

    private fun url(text: String) = (parseMcpInput(text) as McpPaste.Url).draft

    private fun command(text: String) = (parseMcpInput(text) as McpPaste.Command).draft

    private fun config(text: String) = parseMcpInput(text) as McpPaste.Config

    @Test
    fun readsAServerUrlAndNamesItAfterItsHost() {
        val linear = url("  https://mcp.linear.app/mcp ")
        assertEquals("http", linear.transport)
        assertEquals("https://mcp.linear.app/mcp", linear.url)
        assertEquals("Linear", linear.name)
        assertEquals(
            "Eliah Institut Preview",
            url("https://api.eliah-institut-preview.fr/mcp").name,
        )
        val example = url("https://tools.example.co.uk")
        assertEquals("https://tools.example.co.uk", example.url)
        assertEquals("Example", example.name)
        assertEquals("MCP on 192.168.1.40", url("http://192.168.1.40:3333/mcp").name)
    }

    @Test
    fun readsACommandLineWithItsEnvironmentAndPackageName() {
        val playwright = command("npx -y @playwright/mcp@latest")
        assertEquals("stdio", playwright.transport)
        assertEquals("npx", playwright.command)
        assertEquals(listOf("-y", "@playwright/mcp@latest"), playwright.args)
        assertEquals("Playwright", playwright.name)
        assertEquals(emptyList<McpVariable>(), playwright.env)

        val github =
            command("GITHUB_TOKEN=<token> docker run -i --rm ghcr.io/github/github-mcp-server:v1")
        assertEquals("docker", github.command)
        assertEquals(
            listOf("run", "-i", "--rm", "ghcr.io/github/github-mcp-server:v1"),
            github.args,
        )
        assertEquals(listOf(McpVariable("GITHUB_TOKEN", "", true)), github.env)
        assertEquals(mapOf("GITHUB_TOKEN" to "<token>"), github.environmentPlaceholders)
        assertEquals("Github", github.name)

        val files = command("npx -y @modelcontextprotocol/server-filesystem \"/home/me/My Notes\"")
        assertEquals(
            listOf("-y", "@modelcontextprotocol/server-filesystem", "/home/me/My Notes"),
            files.args,
        )
        assertEquals("Filesystem", files.name)
        val credentialPath = "/tmp/abc123def456ghi789jkl012"
        assertEquals("MCP", command(credentialPath).name)
        assertNull(savedMcpPaste(credentialPath))
    }

    @Test
    fun importsEveryServerOfAClientConfigurationAndAsksForPlaceholders() {
        val pasted = buildJsonObject {
            putJsonObject("mcpServers") {
                putJsonObject("playwright") {
                    put("command", "npx")
                    putJsonArray("args") {
                        add(JsonPrimitive("-y"))
                        add(JsonPrimitive("@playwright/mcp@latest"))
                    }
                }
                putJsonObject("github") {
                    put("command", "docker")
                    putJsonArray("args") {
                        add(JsonPrimitive("run"))
                        add(JsonPrimitive("-i"))
                        add(JsonPrimitive("ghcr.io/github/github-mcp-server"))
                    }
                    putJsonObject("env") {
                        put("GITHUB_PERSONAL_ACCESS_TOKEN", "<YOUR_TOKEN>")
                        put("LOG", "info")
                    }
                }
                putJsonObject("sentry") {
                    put("url", "https://mcp.sentry.dev/mcp")
                    putJsonObject("headers") { put("Authorization", "Bearer \${SENTRY_TOKEN}") }
                }
                putJsonObject("internal-docs") {
                    put("type", "http")
                    put("url", "https://docs.example.com/mcp")
                    putJsonObject("headers") { put("authorization", "Bearer real-token") }
                }
                putJsonObject("broken") { put("description", "no endpoint") }
            }
        }
            .toString()
        val parsed = config(pasted)
        assertEquals(listOf("broken"), parsed.skipped)
        assertEquals(
            listOf(
                Triple("playwright", "Playwright", "stdio"),
                Triple("github", "Github", "stdio"),
                Triple("sentry", "Sentry", "http"),
                Triple("internal-docs", "Internal Docs", "http"),
            ),
            parsed.drafts.map { Triple(it.key, it.name, it.transport) },
        )
        assertEquals(
            listOf(
                McpVariable("GITHUB_PERSONAL_ACCESS_TOKEN", "", true),
                McpVariable("LOG", "info", false),
            ),
            parsed.drafts[1].env,
        )
        assertEquals("", parsed.drafts[2].token)
        assertTrue(parsed.drafts[2].tokenMissing)
        assertEquals("real-token", parsed.drafts[3].token)
        assertFalse(parsed.drafts[3].tokenMissing)
        val numeric =
            config(
                """{"mcpServers":{"x":{"command":"node","env":{"INTERVAL":1e3,"LARGE":1000000000000000100,"TINY":5e-324}}}}"""
            )
        assertEquals(
            listOf(
                McpVariable("INTERVAL", "1000", false),
                McpVariable("LARGE", "1000000000000000100", false),
                McpVariable("TINY", "5e-324", false),
            ),
            numeric.drafts.single().env,
        )
    }

    @Test
    fun flagsHeadersCairnCannotSendInsteadOfDroppingThem() {
        val parsed =
            config(
                """{"mcpServers":{""" +
                    """"keyed":{"url":"https://a.example.com/mcp","headers":{"X-API-Key":"abc"}},""" +
                    """"basic":{"url":"https://b.example.com/mcp","headers":{"Authorization":"Basic dXNlcg=="}},""" +
                    """"bearer":{"url":"https://c.example.com/mcp","headers":{"Authorization":"Bearer abc"}}}}"""
            )
        assertEquals(
            listOf(
                Triple("keyed", "", listOf("X-API-Key")),
                Triple("basic", "", listOf("Authorization")),
                Triple("bearer", "abc", emptyList()),
            ),
            parsed.drafts.map { Triple(it.key, it.token, it.unsupportedHeaders) },
        )
    }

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
    fun commandNamesExcludeEnvironmentAssignmentsAndOptionValues() {
        val docker =
            command(
                "docker run --env npm_token=fixture-value -e other_token=fixture-value ghcr.io/vendor/mcp-server"
            )
        assertEquals("Vendor", docker.name)
        assertEquals("Example", command("node --api-key fixture-value example.js").name)
        assertEquals("Node", command("node -- DEMO12345678901234567890").name)
        assertNull(savedMcpPaste("node -- DEMO12345678901234567890"))
        assertEquals("Node", command("node -- V3dvZGZkbmdwMDM4/x3cN4==").name)
        assertNull(savedMcpPaste("node -- V3dvZGZkbmdwMDM4/x3cN4=="))
        assertEquals("Node", command("node -- AQIDBP///wgJCgsMDQ4PEA").name)
        assertNull(savedMcpPaste("node -- AQIDBP///wgJCgsMDQ4PEA"))
        assertEquals(
            "Node",
            command("node -- jdbc:postgresql://db.example.test/warehouse?password=fixture").name,
        )
    }

    @Test
    fun editingTheCommandKeepsTheRequiredReentryOfARestoredValue() {
        val previous = command("MY_KEY= node first.js").env
        val restored = listOf(McpVariable("MY_KEY", "", missing = true, pasted = true))
        val replacement = command("MY_KEY= node second.js").env
        assertEquals(restored, mergeCommandVariables(restored, replacement, previous))
    }

    @Test
    fun anEditedCommandLineDropsTheVariablesOfTheEarlierOne() {
        val first = (parseMcpInput("GITHUB_TOKEN=x npx github-mcp") as McpPaste.Command).draft.env
        val typed = mergeCommandVariables(emptyList(), first) + McpVariable("EXTRA", "y", false)
        assertEquals(listOf(McpVariable("GITHUB_TOKEN", "x", false, pasted = true)), typed.take(1))

        val next = (parseMcpInput("npx @playwright/mcp") as McpPaste.Command).draft.env
        assertEquals(listOf(McpVariable("EXTRA", "y", false)), mergeCommandVariables(typed, next))

        // The same variable keeps what was typed for it; a placeholder stays to fill.
        val placeholders =
            (parseMcpInput("TOKEN=<t> npx -y pkg --flag") as McpPaste.Command).draft.env
        val withToken =
            mergeCommandVariables(
                listOf(McpVariable("TOKEN", "secret", true, pasted = true)),
                placeholders,
                placeholders,
            )
        assertEquals(listOf(McpVariable("TOKEN", "secret", true, pasted = true)), withToken)
    }

    @Test
    fun retainsFormEditsToUnchangedPastedAssignments() {
        val pasted = listOf(McpVariable("TOKEN", "original-fixture", false))
        val typed = listOf(McpVariable("TOKEN", "edited-fixture", false, pasted = true))
        assertEquals(typed, mergeCommandVariables(typed, pasted, pasted))

        val next = listOf(McpVariable("TOKEN", "new-fixture", false))
        assertEquals("new-fixture", mergeCommandVariables(typed, next, pasted).single().value)
        val placeholder = listOf(McpVariable("TOKEN", "", true))
        assertEquals("", mergeCommandVariables(typed, placeholder, pasted).single().value)
    }

    @Test
    fun marksServersConfiguredForTheLegacySseTransport() {
        val parsed =
            config(
                """{"mcpServers":{"old":{"type":"sse","url":"https://old.example.com/sse"},"new":{"type":"http","url":"https://new.example.com/mcp"}}}"""
            )
        assertEquals(
            listOf("old" to true, "new" to false),
            parsed.drafts.map { it.key to it.legacySse },
        )
    }

    @Test
    fun acceptsVsCodeNestedAndSingleServerShapes() {
        val vscode = config("""{"servers":{"a":{"url":"https://a.example.com/mcp"}}}""")
        assertEquals(listOf("a"), vscode.drafts.map { it.key })
        val nested =
            config("""{"mcp":{"servers":{"b":{"command":"uvx","args":["mcp-server-time"]}}}}""")
        assertEquals(listOf("b" to "B"), nested.drafts.map { it.key to it.name })
        val single = config("""{"command":"uvx","args":["mcp-server-time"]}""")
        assertEquals(listOf("" to "Time"), single.drafts.map { it.key to it.name })
    }

    @Test
    fun explainsWhatCannotBeRead() {
        assertEquals(McpPaste.Empty, parseMcpInput(""))
        assertTrue(parseMcpInput("""{"mcpServers": {""") is McpPaste.Invalid)
        assertTrue(parseMcpInput("""{"theme":"dark"}""") is McpPaste.Invalid)
        val assignmentsOnly = "API_TOKEN=fixture-value SECOND=fixture-value"
        assertTrue(parseMcpInput(assignmentsOnly) is McpPaste.Invalid)
        assertNull(savedMcpPaste(assignmentsOnly))
        // Read as strictly as JSON.parse: a bare word is not a value.
        assertEquals(
            McpPaste.Invalid(
                "Ce JSON est illisible. Vérifiez qu’il ne manque pas une virgule ou une accolade."
            ),
            parseMcpInput("""{"mcpServers":{"a":{"command":"npx","args":["-y", pkg]}}}"""),
        )
        assertTrue(
            parseMcpInput("""{"mcpServers":{"a":{"command": BAD, "command":"server"}}}""")
                is McpPaste.Invalid
        )
        assertTrue(
            parseMcpInput("""{"mcpServers":{"a":{"command": 01, "command":"server"}}}""")
                is McpPaste.Invalid
        )
        for (separator in listOf('\n', '\t')) {
            assertTrue(
                parseMcpInput(
                    """{"mcpServers":{"a":{"command":"npx","args":["before${separator}after"]}}}"""
                )
                    is McpPaste.Invalid
            )
        }
        val escaped =
            config(
                """{"mcpServers":{"a":{"command":"npx","args":["before\nafter","before\tafter"]}}}"""
            )
        assertEquals(listOf("before\nafter", "before\tafter"), escaped.drafts.single().args)
        assertTrue(
            parseMcpInput(
                """{"mcpServers":{"a":{"command":"npx","args":["-y"],"timeout":1.5e3,"disabled":false,"cwd":null}}}"""
            )
                is McpPaste.Config
        )
        assertEquals(
            McpPaste.Invalid("Utilisez une URL http:// ou https://."),
            parseMcpInput("ftp://files.example.com"),
        )
    }

    @Test
    fun splitsCommandLinesLikeAShell() {
        assertEquals(
            listOf("node", "server one.js", "--flag=a b", "c d", ""),
            splitCommand("node \"server one.js\" --flag='a b' c\\ d \"\""),
        )
    }

    @Test
    fun incompleteQuotesAndEscapesDoNotMakeRunnableCommands() {
        for (text in listOf("npx \"example", "npx --config 'some path", "node example.js \\")) {
            assertTrue(parseMcpInput(text) is McpPaste.Invalid)
            assertNull(savedMcpPaste(text))
        }
    }

    @Test
    fun preservesBackslashesBeforeOrdinaryCharactersInsideDoubleQuotes() {
        assertEquals(
            listOf("node", "C:\\work\\server.js", "a\\nb", "a\"b"),
            splitCommand("""node "C:\work\server.js" "a\nb" "a\"b""""),
        )
        assertEquals(
            listOf("node", "server.js", "--stdio"),
            splitCommand("node server.js \\" + "\n --stdio"),
        )
    }

    @Test
    fun pastedCommandsPreserveAnEscapedFinalSpace() {
        val parsed = parseMcpInput("  node example.js --profile Team\\ ") as McpPaste.Command
        assertEquals(listOf("example.js", "--profile", "Team "), parsed.draft.args)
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

    @Test
    fun recognisesDocumentationPlaceholders() {
        for (value in
            listOf(
                "",
                "<YOUR_TOKEN>",
                "\${env:TOKEN}",
                "your-api-key",
                "paste_here",
                "xxxxxxxx",
            )) assertTrue(value, isPlaceholder(value))
        for (value in listOf("ghp_abc123", "info", "https://example.com")) assertFalse(
            value,
            isPlaceholder(value),
        )
    }

    @Test
    fun flagsLocalAndPrivateAddressesBeforeTheServerResolvesThem() {
        for (url in
            listOf(
                "http://example.com/mcp",
                "https://localhost:8080",
                "https://nas.local/mcp",
                "https://10.0.0.4",
                "https://172.20.1.1",
                "https://[::1]:3000",
                "https://[fd00::4]/mcp",
                "https://[fe80::1]/mcp",
            )) assertTrue(url, looksPrivate(url))
        for (url in
            listOf(
                "https://mcp.linear.app/mcp",
                "https://8.8.8.8",
                "not a url",
                "https://fcm.example.com/mcp",
                "https://fd.io/mcp",
            )) assertFalse(
            url,
            looksPrivate(url),
        )
    }
}
