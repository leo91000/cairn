package build.cairn.app.ui

import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class GithubTargetTest {
    @Test
    fun acceptsOnlyARepositoryAndPositiveNumberOrCanonicalItemUrl() {
        val lookup = githubLookup("team/project#45")
        assertNotNull(lookup)
        assertEquals(lookup, githubLookup("https://github.com/team/project/issues/45"))
        assertEquals(lookup, githubLookup("https://github.com/team/project/pull/45/"))
        assertNotEquals(lookup, githubLookup("team/other#45"))
        for (invalid in
            listOf(
                "team/../project#5",
                "../project#5",
                "team/project#0",
                "team/project#2147483648",
                "https://github.com.example/team/project/pull/5",
            )) assertNull(githubLookup(invalid))
        assertEquals(setOf("comments", "closed", "reopened"), githubEvents("issue").keys)
        assertFalse("reopened" in githubEvents("pull"))
    }

    @Test
    fun followHistoryBuildsAuthorizedPullAndIssueLinksAndHidesUnavailableTargets() {
        fun condition(kind: String) = buildJsonObject {
            put("type", "github_follow")
            put("pluginId", "github")
            put("kind", kind)
            put("number", 9)
        }
        val display = listOf("team/repo")
        assertEquals(
            "https://github.com/team/repo/pull/9",
            githubWaitLinks(condition("pull"), display, null).single().url,
        )
        assertEquals(
            "https://github.com/team/repo/issues/9",
            githubWaitLinks(condition("issue"), display, null).single().url,
        )
        assertTrue(githubWaitLinks(condition("other"), display, null).isEmpty())
        val unavailable = buildJsonObject { put("state", "unavailable") }
        assertTrue(githubWaitLinks(condition("issue"), display, unavailable).isEmpty())
    }

    @Test
    fun sharedFailuresAndChangedHeadsUseTheMissionDisplay() {
        fun result(state: String, tone: String, title: String, detail: String) = buildJsonObject {
            put("type", "github_follow")
            put("state", state)
            putJsonObject("display") {
                put("tone", tone)
                put("title", title)
                put("detail", detail)
            }
        }
        assertEquals(
            WaitOutcome(WaitTone.ERROR, "PR #7 · open", "failures"),
            waitOutcome(result("completed", "error", "PR #7 · open", "failures")),
        )
        assertEquals(
            WaitOutcome(WaitTone.WARNING, "PR #7 has a new head", "2222222"),
            waitOutcome(result("superseded", "warning", "PR #7 has a new head", "2222222")),
        )
    }
}
