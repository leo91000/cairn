package build.cairn.app.ui

import build.cairn.app.data.AccessPolicy
import build.cairn.app.data.Agent
import build.cairn.app.data.MAIN_AGENT_ID
import build.cairn.contracts.McpTools

internal fun emptyCollectionBody(encodedPath: String?): String =
    when {
        encodedPath?.endsWith("/api/projects") == true -> """{"projects":[]}"""
        encodedPath?.endsWith("/api/agents") == true -> """{"agents":[]}"""
        encodedPath?.endsWith("/api/mcps") == true -> """{"mcps":[]}"""
        else -> "[]"
    }

internal fun mainAgentFixture(name: String): Agent =
    Agent(
        exclusiveNodes = emptyList(),
        plugins = emptyList(),
        revision = "",
        createdAt = 0,
        access =
            AccessPolicy(
                mcpTools = McpTools(emptyMap()),
                projects = null,
                skills = null,
                mcps = null,
            ),
        id = MAIN_AGENT_ID,
        name = name,
    )
