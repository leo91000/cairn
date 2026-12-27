package build.cairn.app.ui

import build.cairn.app.data.beaconAccountFixture
import build.cairn.app.data.beaconInstallationsFixture
import okhttp3.mockwebserver.MockResponse

internal fun historyFallbackResponse(path: String?): MockResponse {
    val body =
        when (path) {
            "/api/installations" -> beaconInstallationsFixture()
            "/api/account/session" -> beaconAccountFixture()
            "/api/installations/fixture/api/projects" -> """{"projects":[]}"""
            "/api/installations/fixture/api/agents" -> """{"agents":[]}"""
            "/api/installations/fixture/api/skills" -> "[]"
            "/api/installations/fixture/api/mcps" -> """{"mcps":[]}"""
            else -> "{}"
        }

    return MockResponse().setHeader("Content-Type", "application/json").setBody(body)
}
