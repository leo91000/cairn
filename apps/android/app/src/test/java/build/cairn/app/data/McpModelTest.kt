package build.cairn.app.data

import build.cairn.contracts.McpEnvironment
import build.cairn.contracts.McpToolAnnotations
import build.cairn.contracts.McpTools
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Mirrors apps/web/tests/mcp-tools.test.ts case for case, plus the connection page's draft. */
class McpModelTest {
    @Test
    fun largeDetailDraftsStayOutOfSavedState() {
        val server =
            connection(transport = "stdio", command = "node", args = List(100) { "a".repeat(4000) })
        assertNull(savedMcpPageEdit(McpPageEdit(server, McpPageDraft.of(server))))
    }

    @Test
    fun scopesUseTheManagersWhitespaceSet() {
        assertEquals("repo read\uFEFF", scopeWords("\u0085repo\u00A0read\uFEFF"))
    }

    private fun tool(name: String, annotations: McpToolAnnotations? = null) =
        McpTool(
            name = name,
            title = null,
            description = null,
            inputSchema = null,
            annotations = annotations,
        )

    private fun connection(
        id: String = "docs",
        enabled: Boolean = true,
        state: String = "untested",
        auth: String = "none",
        enabledTools: List<String>? = null,
        tools: List<McpTool> = emptyList(),
        transport: String = "http",
        url: String = "",
        command: String = "",
        args: List<String> = emptyList(),
        envKeys: List<String> = emptyList(),
        signedIn: Boolean? = false,
    ) =
        Mcp(
            id = id,
            name = id,
            enabled = enabled,
            state = state,
            auth = auth,
            enabledTools = enabledTools,
            tools = tools,
            checkedAt = null,
            transport = transport,
            url = url,
            command = command,
            args = args,
            envKeys = envKeys,
            signedIn = signedIn,
            hasToken = auth == "bearer",
        )

    @Test
    fun readsToolEffectsFromMcpAnnotations() {
        assertNull(toolEffect(tool("a")))
        assertNull(toolEffect(tool("a", McpToolAnnotations(openWorldHint = true))))
        assertEquals(
            ToolEffect.READ,
            toolEffect(tool("a", McpToolAnnotations(readOnlyHint = true))),
        )
        assertEquals(
            ToolEffect.DESTRUCTIVE,
            toolEffect(tool("a", McpToolAnnotations(readOnlyHint = false))),
        )
        assertEquals(
            ToolEffect.WRITE,
            toolEffect(
                tool("a", McpToolAnnotations(readOnlyHint = false, destructiveHint = false))
            ),
        )
    }

    @Test
    fun groupsALargeCatalogueByTheWordAfterTheSharedPrefix() {
        val names =
            listOf(
                "acme_blog_get_posts",
                "acme_blog_delete_post",
                "acme_events_list",
                "acme_events_register",
                "acme_events_cancel",
                "acme_files_list",
                "acme_files_move",
                "acme_faq",
            )
        assertEquals(
            listOf("Blog" to 2, "Events" to 3, "Files" to 2, OTHER_TOOLS_GROUP to 1),
            groupTools(names.map { tool(it) }).map { it.label to it.tools.size },
        )
        assertEquals(
            listOf(ToolGroup("", ALL_TOOLS_GROUP, names.take(3).map { tool(it) })),
            groupTools(names.take(3).map { tool(it) }),
        )
        assertEquals(
            listOf("Issues", "Users"),
            groupTools(
                    listOf("users_list", "users_create", "issues_get", "issues_update").map {
                        tool(it)
                    }
                )
                .map { it.label },
        )
        val separators =
            listOf("_", "-", "x_get", "x_list", "y_get", "y_list", "misc").map { tool(it) }
        assertEquals(
            listOf("X" to 2, "Y" to 2, OTHER_TOOLS_GROUP to 3),
            groupTools(separators).map { it.label to it.tools.size },
        )
    }

    private fun agent(
        id: String,
        mcps: List<String>?,
        mcpTools: Map<String, List<String>> = emptyMap(),
    ) =
        Agent(
            id = id,
            name = id,
            createdAt = 0,
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            revision = "r1",
            access =
                AccessPolicy(
                    mcpTools = McpTools(mcpTools),
                    mcps = mcps,
                    projects = null,
                    skills = null,
                ),
        )

    @Test
    fun listsTheAgentsAConnectionServesAndTheToolsEachMayCall() {
        val docs =
            connection(
                enabledTools = listOf("read", "write"),
                tools = listOf("read", "write", "delete").map { tool(it) },
            )
        val everything = "00000000-0000-4000-8000-0000000000e1"
        val reader = "00000000-0000-4000-8000-0000000000e2"
        val elsewhere = "00000000-0000-4000-8000-0000000000e3"
        val agents =
            listOf(
                agent(MAIN_AGENT_ID, emptyList()),
                agent(everything, null),
                agent(reader, listOf("docs"), mapOf("docs" to listOf("read", "delete", "removed"))),
                agent(elsewhere, listOf("other")),
            )
        assertEquals(
            listOf(
                Triple(MAIN_AGENT_ID, null, true),
                Triple(everything, null, false),
                Triple(reader, listOf("read"), false),
            ),
            agentsWithAccess(agents, docs).map { Triple(it.agent.id, it.tools, it.fixed) },
        )
        assertEquals(emptyList<AgentAccess>(), agentsWithAccess(agents, docs.copy(enabled = false)))
        // With every tool enabled, a tool the server no longer lists is not counted.
        assertEquals(
            listOf("read"),
            agentsWithAccess(
                    listOf(
                        agent(reader, listOf("docs"), mapOf("docs" to listOf("read", "removed")))
                    ),
                    docs.copy(enabledTools = null),
                )
                .single()
                .tools,
        )
        assertEquals(2, docs.enabledToolCount())
    }

    @Test
    fun namesConnectionHealthAndEndpointsTheWayTheListShowsThem() {
        assertEquals(McpHealth.OFF, connectionHealth(connection(enabled = false, state = "error")))
        assertEquals(McpHealth.SIGN_IN, connectionHealth(connection(auth = "oauth")))
        // Saving resets the state; a signed-in connection only needs a new test.
        assertEquals(
            McpHealth.UNTESTED,
            connectionHealth(connection(auth = "oauth", signedIn = true)),
        )
        val older =
            wireJson.decodeFromString(
                Mcp.serializer(),
                wireJson.encodeToString(
                    Mcp.serializer(),
                    connection(auth = "oauth", signedIn = null),
                ),
            )
        assertNull(older.signedIn)
        assertEquals(McpHealth.UNTESTED, connectionHealth(older))
        assertEquals(McpFix.SIGN_IN, connectionFix(older))
        assertEquals(
            McpFix.SIGN_IN,
            connectionFix(
                connection(auth = "oauth", state = "error").copy(error = "OAuth discovery failed.")
            ),
        )
        assertNull(connectionFix(connection(auth = "oauth", state = "error", signedIn = true)))
        assertEquals(
            McpHealth.SIGN_IN,
            connectionHealth(connection(auth = "oauth", signedIn = true, state = "needs-auth")),
        )
        assertEquals(McpHealth.UNTESTED, connectionHealth(connection(auth = "bearer")))
        assertEquals(
            McpHealth.CONNECTED,
            connectionHealth(connection(auth = "oauth", state = "connected", signedIn = true)),
        )
        val anonymous = connection(auth = "oauth", state = "connected", signedIn = false)
        assertEquals(McpHealth.SIGN_IN, connectionHealth(anonymous))
        assertEquals("Pas encore connecté.", accountState(anonymous))
        // A rejected token is not fixed by an OAuth sign-in.
        assertEquals(
            McpHealth.CREDENTIALS,
            connectionHealth(connection(auth = "bearer", state = "needs-auth")),
        )
        assertTrue(needsAttention(connection(auth = "bearer", state = "needs-auth")))

        fun fix(auth: String = "none", state: String = "needs-auth", transport: String = "http") =
            connectionFix(connection(auth = auth, state = state, transport = transport))
        assertEquals(McpFix.REPLACE_TOKEN, fix(auth = "bearer"))
        assertEquals(McpFix.CHOOSE_SIGN_IN, fix(auth = "none"))
        assertEquals(McpFix.SIGN_IN, fix(auth = "oauth"))
        assertEquals(
            McpFix.OAUTH_SETTINGS,
            connectionFix(
                connection(auth = "oauth", state = "needs-auth")
                    .copy(error = "The OAuth issuer changed. Verify the provider.")
            ),
        )
        assertEquals(
            McpSection.Network,
            connectionFix(
                    connection(state = "error")
                        .copy(error = "Private network access is disabled for this connection.")
                )
                ?.section,
        )
        assertEquals(
            McpSection.Server,
            connectionFix(
                    connection(state = "error")
                        .copy(error = "The endpoint redirects. Configure its final URL.")
                )
                ?.section,
        )
        // Anonymous OAuth still needs sign-in after the provider reports an error.
        assertEquals(McpFix.SIGN_IN, fix(auth = "oauth", state = "error"))
        assertNull(fix(auth = "bearer", state = "error"))
        val refused =
            connection(auth = "bearer", state = "error")
                .copy(error = "The MCP server refused access.")
        assertEquals(McpHealth.ERROR, connectionHealth(refused))
        assertEquals(McpFix.REPLACE_TOKEN, connectionFix(refused))
        assertEquals(McpFix.CHOOSE_SIGN_IN, connectionFix(refused.copy(auth = "none")))
        assertEquals(McpFix.SIGN_IN, connectionFix(refused.copy(auth = "oauth", signedIn = false)))
        assertEquals(
            McpFix.OAUTH_SETTINGS,
            connectionFix(refused.copy(auth = "oauth", signedIn = true)),
        )
        val missingToken = connection(auth = "bearer").copy(hasToken = false)
        assertEquals(McpHealth.CREDENTIALS, connectionHealth(missingToken))
        assertEquals(McpFix.REPLACE_TOKEN, connectionFix(missingToken))
        assertNull(fix(auth = "none", state = "error"))
        assertNull(fix(transport = "stdio"))
        assertEquals(McpFix.SIGN_IN, fix(auth = "oauth", state = "connected"))
        assertNull(connectionFix(connection(auth = "oauth", state = "connected", signedIn = true)))
        assertEquals(
            "mcp.linear.app/mcp",
            endpointLabel(connection(transport = "http", url = "https://mcp.linear.app/mcp")),
        )
        assertEquals(
            "npx -y pkg",
            endpointLabel(
                connection(transport = "stdio", command = "npx", args = listOf("-y", "pkg"))
            ),
        )
        assertTrue(needsAttention(connection(state = "error")))
        assertFalse(needsAttention(connection(state = "connected")))
        assertFalse(needsAttention(connection(enabled = false, state = "error")))
    }

    @Test
    fun describesTheOAuthAccountFromItsStateAndStoredTokens() {
        fun account(state: String, signedIn: Boolean, auth: String = "oauth") =
            accountState(connection(auth = auth, state = state, signedIn = signedIn))
        assertEquals("", account("connected", true, auth = "bearer"))
        assertEquals("Connecté. Les jetons se renouvellent seuls.", account("connected", true))
        assertEquals("Le fournisseur demande de se reconnecter.", account("needs-auth", true))
        assertEquals("Pas encore connecté.", account("untested", false))
        assertEquals("Pas encore connecté.", account("error", false))
        assertEquals("Connecté, mais le dernier test a échoué.", account("error", true))
        assertEquals("Connecté. Testez pour vérifier la connexion.", account("untested", true))
    }

    @Test
    fun aConnectionPicksAtMost500ToolsOneByOne() {
        val large = (0 until 600).map { tool("tool_$it") }
        val saved = connection(tools = large)
        val draft = McpPageDraft.of(saved)
        // A large catalogue starts from nothing; a small one from every tool.
        assertEquals(emptyList<String>(), draft.withPolicy(false, large).enabledTools)
        assertEquals(500, draft.withPolicy(false, large.take(500)).enabledTools?.size)

        val tooMany = draft.withPolicy(false, large).withTools(large.map { it.name }, true, large)
        assertEquals(
            "Choisissez au plus 500 outils, ou « Tous les outils, y compris les nouveaux ».",
            runCatching { tooMany.payload(saved) }.exceptionOrNull()?.message,
        )
        val enough =
            draft.withPolicy(false, large).withTools(large.take(500).map { it.name }, true, large)
        assertEquals(500, enough.payload(saved).enabledTools?.size)
        assertNull(draft.withPolicy(true, large).payload(saved).enabledTools)
    }

    @Test
    fun aFamilyNamedOtherKeepsItsOwnKey() {
        val names =
            listOf(
                "x_autres_a",
                "x_autres_b",
                "x_blog_a",
                "x_blog_b",
                "x_faq",
                "x_files_a",
                "x_files_b",
                "x_misc",
            )
        val groups = groupTools(names.map { tool(it) })
        assertEquals(
            listOf("autres" to "Autres", "blog" to "Blog", "files" to "Files", "" to "Autres"),
            groups.map { it.key to it.label },
        )
        assertEquals(groups.size, groups.map { "${it.key}:${it.label}" }.toSet().size)
    }

    @Test
    fun aPageKeepsLittleAndNoTypedSecretInSavedState() {
        val schema = buildJsonObject {
            put("type", "object")
            putJsonObject("properties") {
                repeat(20) { putJsonObject("field$it") { put("description", "x".repeat(40)) } }
            }
        }
        val catalogue =
            (0 until 1000).map {
                McpTool(
                    name = "tool_$it",
                    title = "Tool $it",
                    description = "d".repeat(80),
                    inputSchema = schema,
                )
            }
        val saved =
            connection(
                transport = "stdio",
                command = "node",
                envKeys = listOf("TOKEN"),
                tools = catalogue,
            )
        val draft =
            McpPageDraft.of(saved)
                .copy(
                    name = "Renamed",
                    token = "typed-token-secret",
                    clientSecret = "typed-client-secret",
                    env =
                        listOf(
                            McpEnvRow("TOKEN", "typed-env-secret", saved = true),
                            McpEnvRow("NEW", "new-env-secret"),
                        ),
                )
        // The whole connection would far exceed what a Binder transaction carries.
        assertTrue(wireJson.encodeToString(Mcp.serializer(), saved).length > 1_000_000)

        val state = savedMcpPageEdit(McpPageEdit(saved, draft))!!
        assertTrue("${state.length} characters", state.length < 100_000)
        for (secret in
            listOf(
                "typed-token-secret",
                "typed-client-secret",
                "typed-env-secret",
                "new-env-secret",
            )) assertFalse(secret, state.contains(secret))

        val (baseline, restored) = restoredMcpPageEdit(state)
        assertEquals(saved.copy(tools = emptyList()), baseline)
        assertEquals("Renamed", restored.name)
        assertEquals("", restored.token)
        assertEquals(
            listOf(
                McpEnvRow("TOKEN", saved = true, needsValue = true),
                McpEnvRow("NEW", needsValue = true),
            ),
            restored.env,
        )
    }

    @Test
    fun restoredTokenAndClientSecretReplacementsRequireAChoice() {
        val bearer = connection(auth = "bearer").copy(revision = 8)
        val withToken = McpPageDraft.of(bearer).copy(name = "Renamed", token = "fixture-token")
        val tokenDraft =
            restoredMcpPageEdit(savedMcpPageEdit(McpPageEdit(bearer, withToken))!!).draft
        assertEquals(listOf("Jeton d’API"), tokenDraft.missingValues())
        assertTrue(runCatching { tokenDraft.payload(bearer) }.isFailure)
        assertNull(tokenDraft.copy(tokenNeedsValue = false).payload(bearer).token)

        val oauth = connection(auth = "oauth").copy(hasClientSecret = true)
        val withSecret =
            McpPageDraft.of(oauth).copy(name = "Renamed", clientSecret = "fixture-secret")
        val oauthDraft =
            restoredMcpPageEdit(savedMcpPageEdit(McpPageEdit(oauth, withSecret))!!).draft
        assertEquals(listOf("Secret client OAuth"), oauthDraft.missingValues())
        assertTrue(runCatching { oauthDraft.payload(oauth) }.isFailure)
        assertNull(oauthDraft.copy(clientSecretNeedsValue = false).payload(oauth).clientSecret)
    }

    @Test
    fun skipsTheEntireEditSnapshotIfItsEndpointContainsACredential() {
        val baseline = connection(url = "https://example.test/mcp")
        val draft = McpPageDraft.of(baseline)
        assertNull(
            savedMcpPageEdit(
                McpPageEdit(baseline, draft.copy(url = "https://example.test/mcp?token=fixture"))
            )
        )
        assertNull(
            savedMcpPageEdit(
                McpPageEdit(baseline.copy(url = "https://example.test/mcp?token=fixture"), draft)
            )
        )
        val command =
            draft.copy(transport = "stdio", command = "node", args = listOf("--api-key", "fixture"))
        assertNull(savedMcpPageEdit(McpPageEdit(baseline, command)))
        val attachedHeader = listOf("-HX-Service-Key: fixture-local", "https://example.test/mcp")
        val commandWithHeader =
            draft.copy(transport = "stdio", command = "curl", args = attachedHeader)
        assertNull(savedMcpPageEdit(McpPageEdit(baseline, commandWithHeader)))
        val baselineWithHeader =
            baseline.copy(transport = "stdio", command = "curl", args = attachedHeader)
        assertNull(savedMcpPageEdit(McpPageEdit(baselineWithHeader, draft)))
        val groupedHeader =
            commandWithHeader.copy(args = listOf("-fsSHX-Service-Key: fixture-local"))
        assertNull(savedMcpPageEdit(McpPageEdit(baseline, groupedHeader)))
        val commandWithKey = command.copy(args = listOf("server.js", "V3dvZGZkbmdwMDM4/x3cN4=="))
        assertNull(savedMcpPageEdit(McpPageEdit(baseline, commandWithKey)))
        val unpaddedKey = command.copy(args = listOf("server.js", "AQIDBP///wgJCgsMDQ4PEA"))
        assertNull(savedMcpPageEdit(McpPageEdit(baseline, unpaddedKey)))
        val databaseCommand =
            command.copy(
                args = listOf("db-mcp.js", "postgresql://alice:fixture@db.example.test/app")
            )
        assertNull(savedMcpPageEdit(McpPageEdit(baseline, databaseCommand)))
        val jdbcCommand =
            command.copy(
                args =
                    listOf(
                        "-jar",
                        "server.jar",
                        "jdbc:sqlserver://db.example.test;password=fixture",
                    )
            )
        assertNull(savedMcpPageEdit(McpPageEdit(baseline, jdbcCommand)))
    }

    @Test
    fun editsMoveOntoTheRevisionLeftByRemovingCredentials() {
        val saved = connection(transport = "stdio", envKeys = listOf("TOKEN", "LOG"))
        val edited =
            McpPageDraft.of(saved)
                .copy(name = "Renamed", env = McpPageDraft.of(saved).env + McpEnvRow("NEW", "v"))
        val fresh = saved.copy(envKeys = emptyList(), revision = saved.revision + 1)
        val moved = edited.rebased(fresh)
        assertEquals(listOf(McpEnvRow("NEW", "v")), moved.env)
        assertEquals(listOf(McpChange.Server), moved.changes(fresh))
        assertEquals(emptyList<String>(), moved.payload(fresh).removeEnv)
    }

    @Test
    fun turningAToolOffAndOnAgainIsNoChange() {
        val tools = listOf("read", "write", "delete").map { tool(it) }
        val saved = connection(enabledTools = listOf("read", "write", "delete"), tools = tools)
        val draft = McpPageDraft.of(saved)
        val again =
            draft.withTools(listOf("read"), false, tools).withTools(listOf("read"), true, tools)
        assertEquals(listOf("read", "write", "delete"), again.enabledTools)
        assertEquals(emptyList<McpChange>(), again.changes(saved))
        val open = saved.copy(enabledTools = null)
        val restored =
            McpPageDraft.of(open)
                .withTools(listOf("read"), false, tools)
                .withTools(listOf("read"), true, tools)
        assertNull(restored.enabledTools)
        assertTrue(restored.changes(open).isEmpty())
        val deliberate =
            McpPageDraft.of(open)
                .withPolicy(false, tools)
                .withTools(listOf("read"), false, tools)
                .withTools(listOf("read"), true, tools)
        assertEquals(listOf("read", "write", "delete"), deliberate.enabledTools)
        // Selections compare as sets; « all tools » differs from any list.
        assertTrue(sameTools(listOf("write", "read"), listOf("read", "write")))
        assertFalse(sameTools(null, listOf("read")))
        assertFalse(sameTools(listOf("read"), listOf("read", "write")))
        assertEquals(
            emptyList<McpChange>(),
            draft.copy(enabledTools = listOf("delete", "read", "write")).changes(saved),
        )
    }

    @Test
    fun aSavedVariableTypedAgainIsReplacedNotRemoved() {
        val saved = connection(transport = "stdio", envKeys = listOf("TOKEN", "LOG"))
        // The saved TOKEN row was removed, then a new TOKEN row typed.
        val draft =
            McpPageDraft.of(saved)
                .copy(env = listOf(McpEnvRow("LOG", saved = true), McpEnvRow("TOKEN", "new")))
        val payload = draft.payload(saved)
        assertEquals(McpEnvironment(mapOf("TOKEN" to "new")), payload.env)
        assertEquals(emptyList<String>(), payload.removeEnv)
    }

    @Test
    fun anIntentionalEmptyValueCanBeSavedAndARedactedValueMustBeReentered() {
        val saved = connection(transport = "stdio")
        val empty = McpPageDraft.of(saved).copy(env = listOf(McpEnvRow("EMPTY")))
        assertEquals("", empty.payload(saved).env?.get("EMPTY"))
        val draft = empty.copy(env = listOf(McpEnvRow("NEW", needsValue = true), McpEnvRow(" ")))
        assertEquals(listOf("NEW"), draft.missingValues())
        assertEquals(
            "Renseignez la valeur de NEW.",
            runCatching { draft.payload(saved) }.exceptionOrNull()?.message,
        )
        // A saved variable left empty is kept as it is.
        assertEquals(
            emptyList<String>(),
            McpPageDraft.of(saved.copy(envKeys = listOf("A"))).missingValues(),
        )
    }

    @Test
    fun preservesLegacyInactiveFieldsForTheSameConnectionMode() {
        val stdio =
            connection(transport = "stdio", command = "node", url = "https://old.example/mcp")
                .copy(clientId = "unused-client", scopes = "read", envKeys = listOf("TOKEN"))
        val renamed = McpPageDraft.of(stdio).copy(name = "Renamed").payload(stdio)
        assertEquals(stdio.url, renamed.url)
        assertEquals(stdio.clientId, renamed.clientId)
        assertEquals(stdio.scopes, renamed.scopes)
        assertTrue(renamed.removeEnv.isEmpty())

        val bearer =
            stdio.copy(
                transport = "http",
                auth = "bearer",
                url = " https://old.example/mcp ",
                hasToken = true,
            )
        val payload = McpPageDraft.of(bearer).copy(name = "Renamed").payload(bearer)
        assertEquals(bearer.url, payload.url)
        assertEquals(bearer.clientId, payload.clientId)
        assertEquals(bearer.scopes, payload.scopes)
        assertNull(payload.token)
    }

    @Test
    fun typedRemoteCredentialsFollowTheDraftEndpoint() {
        val bearer =
            McpPageDraft.of(connection(url = "https://api.example.com/one", auth = "bearer"))
                .copy(token = "fixture-token")
        assertEquals(
            "fixture-token",
            bearer.copy(name = "Renamed").clearCredentialsForChangedEndpoint(bearer).token,
        )
        assertEquals(
            "",
            bearer
                .copy(url = "https://api.example.com/two")
                .clearCredentialsForChangedEndpoint(bearer)
                .token,
        )

        val oauth =
            bearer.copy(auth = "oauth", clientId = "first-client", clientSecret = "fixture-secret")
        assertEquals(
            "",
            oauth
                .copy(clientId = "second-client")
                .clearCredentialsForChangedEndpoint(oauth)
                .clientSecret,
        )
    }

    @Test
    fun anEndpointChangeSaysWhichSavedCredentialsGo() {
        val saved =
            connection(url = "https://a.example.com/mcp", auth = "oauth")
                .copy(clientId = "cid", scopes = "read")
        val draft = McpPageDraft.of(saved)
        assertFalse(draft.endpointChanged(saved))
        // Whitespace alone and other settings keep the endpoint.
        assertFalse(
            draft.copy(url = " https://a.example.com/mcp ", name = "Other").endpointChanged(saved)
        )
        assertTrue(draft.copy(url = "https://b.example.com/mcp").endpointChanged(saved))
        assertTrue(draft.copy(scopes = "read write").endpointChanged(saved))
        // Scopes compare as the server stores them.
        val two = saved.copy(scopes = "read write")
        assertFalse(McpPageDraft.of(two).copy(scopes = " read   write ").endpointChanged(two))
        // Switching between a command and a URL drops every saved secret.
        assertTrue(draft.copy(transport = "stdio").endpointChanged(saved))
        assertEquals(
            "Passer à une commande retire le jeton ou la connexion enregistrés.",
            draft.copy(transport = "stdio").endpointNotice(saved),
        )
        val command = connection(transport = "stdio", command = "npx")
        assertEquals(
            "Passer à une URL distante retire les variables d’environnement enregistrées.",
            McpPageDraft.of(command).copy(transport = "http").endpointNotice(command),
        )
        assertTrue(draft.copy(clientId = "other").endpointChanged(saved))
        assertTrue(draft.copy(auth = "bearer").endpointChanged(saved))
        assertFalse(McpPageDraft.of(command).copy(command = "uvx").endpointChanged(command))
        assertEquals(
            "Cette modification retire le jeton enregistré : saisissez-le à nouveau avant d’enregistrer.",
            draft.copy(auth = "bearer").endpointNotice(saved),
        )
        assertEquals(
            "Cette modification retire la connexion et le secret client enregistrés : reconnectez-vous après l’enregistrement.",
            draft.copy(scopes = "x").endpointNotice(saved),
        )
        assertEquals(
            "Cette modification retire les identifiants enregistrés.",
            draft.copy(auth = "none").endpointNotice(saved),
        )
    }

    @Test
    fun saysWhenAConnectionWasLastChecked() {
        val now = 1_800_000_000_000
        assertEquals("Vérifié à l’instant", checkedLabel(now - 5_000, now))
        assertEquals("Vérifié il y a 3 h", checkedLabel(now - 3 * 3_600_000, now))
    }

    @Test
    fun aDraftNamesItsChangesAndSendsOnlyWhatItReplaces() {
        val saved =
            connection(
                transport = "stdio",
                command = "node",
                args = listOf("-e", "const value = 1;\nconsole.log(value);", ""),
                envKeys = listOf("TOKEN", "OLD"),
                enabledTools = listOf("read"),
                tools = listOf("read", "write").map { tool(it) },
            )
        val draft = McpPageDraft.of(saved)
        assertEquals(emptyList<McpChange>(), draft.changes(saved))

        val edited =
            draft
                .copy(
                    name = " Docs ",
                    env =
                        listOf(
                            McpEnvRow("TOKEN", saved = true),
                            McpEnvRow("NEW", "value"),
                        ),
                )
                .withTools(listOf("write"), true, saved.tools)
        assertEquals(listOf(McpChange.Server, McpChange.Tools), edited.changes(saved))
        val payload = edited.payload(saved)
        assertEquals("Docs", payload.name)
        assertEquals(saved.args, payload.args)
        assertEquals("none", payload.auth)
        assertEquals(listOf("read", "write"), payload.enabledTools)
        assertEquals(listOf("OLD"), payload.removeEnv)
        assertEquals(McpEnvironment(mapOf("NEW" to "value")), payload.env)
        assertNull(payload.token)
        assertNull(payload.clientSecret)

        assertNull(draft.withPolicy(true, saved.tools).enabledTools)
        assertEquals(listOf("read", "write"), draft.withPolicy(false, saved.tools).enabledTools)
        assertEquals(
            listOf("write"),
            draft
                .withPolicy(true, saved.tools)
                .withTools(listOf("read"), false, saved.tools)
                .enabledTools,
        )

        val duplicate = draft.copy(env = listOf(McpEnvRow("A", "1"), McpEnvRow(" A", "2")))
        val refusal = runCatching { duplicate.payload(saved) }.exceptionOrNull()
        assertEquals("Les noms des variables doivent être uniques.", refusal?.message)

        // Switching transport ignores hidden env errors/secrets and clears inactive fields.
        val switchedToHttp =
            draft.copy(
                transport = "http",
                url = "https://mcp.example.com/mcp",
                auth = "none",
                token = "stale-token",
                clientSecret = "stale-secret",
                env = listOf(McpEnvRow("EMPTY_VAR", ""), McpEnvRow("SECRET", "hidden")),
            )
        assertEquals(emptyList<String>(), switchedToHttp.missingValues())
        val httpPayload = switchedToHttp.payload(saved)
        assertEquals("http", httpPayload.transport)
        assertNull(httpPayload.env)
        assertEquals(emptyList<String>(), httpPayload.removeEnv)
        assertNull(httpPayload.token)
        assertNull(httpPayload.clientSecret)
        assertEquals("", httpPayload.command)
        assertEquals(emptyList<String>(), httpPayload.args)

        // Inactive OAuth clientId/scopes never trigger endpointChanged for bearer/none auth.
        val bearerSaved =
            Mcp(
                id = "m2",
                name = "API",
                transport = "http",
                url = "https://mcp.example.com/mcp",
                auth = "bearer",
                hasToken = true,
                checkedAt = null,
                enabledTools = null,
            )
        val bearerDraft =
            McpPageDraft.of(bearerSaved).copy(clientId = "temp-client", scopes = "read write")
        assertEquals(emptyList<McpChange>(), bearerDraft.changes(bearerSaved))
        assertFalse(bearerDraft.endpointChanged(bearerSaved))
    }
}
