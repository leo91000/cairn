package build.cairn.app.ui

import build.cairn.app.data.*
import org.junit.Assert.assertEquals
import org.junit.Test

class SkillAccessTest {
    private fun agent(name: String, skills: List<String>?, projects: List<String>? = null) =
        Agent(
            id = java.util.UUID.nameUUIDFromBytes(name.toByteArray()).toString(),
            name = name,
            createdAt = 0,
            revision = "r",
            exclusiveNodes = emptyList(),
            plugins = emptyList(),
            access =
                build.cairn.contracts.AccessPolicy(
                    mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                    mcps = null,
                    skills = skills,
                    projects = projects,
                ),
        )

    @Test
    fun onlyAgentsGrantedTheSkillAndItsProjectReceiveIt() {
        val agents =
            listOf(
                agent("everything", null),
                agent("chosen", listOf("global/review", "cairn/lint")),
                agent("other", listOf("global/pdf")),
                agent("other project", null, listOf("web")),
                agent("none", emptyList()),
            )
        fun names(scope: String, name: String) =
            agentsWithSkill(agents, scope, name).map { it.name }
        assertEquals(listOf("everything", "chosen", "other project"), names("global", "review"))
        // A project skill needs the project too.
        assertEquals(listOf("everything", "chosen"), names("cairn", "lint"))
    }
}
