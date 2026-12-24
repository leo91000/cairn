package build.cairn.app.data

import build.cairn.app.analytics.PostHogOptions
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
data class Session(
    val authenticated: Boolean = false,
    val csrf: String? = null,
    val account: CairnAccount? = null,
    val installations: List<Installation> = emptyList(),
    val installationSubdomains: Boolean = false,
    val posthog: PostHogOptions? = null,
)

@Serializable data class EmailChallenge(val challenge: String)

@Serializable data class CairnAccount(val id: String, val email: String)

@Serializable
enum class InstallationRole(val value: String, val label: String) {
    @SerialName("owner") Owner("owner", "Propriétaire"),
    @SerialName("member") Member("member", "Membre"),
}

@Serializable
data class Installation(
    val id: String,
    val name: String,
    val role: InstallationRole = InstallationRole.Member,
    val online: Boolean = false,
    val updateRequired: Boolean = false,
    val slug: String? = null,
)

const val DRAFT_AGENT_ID = "00000000-0000-4000-8000-000000000000"

const val MAIN_AGENT_ID = "00000000-0000-4000-8000-000000000001"

typealias AccessPolicy = build.cairn.contracts.AccessPolicy

typealias AgentPortrait = build.cairn.contracts.AgentAvatar

typealias Agent = build.cairn.contracts.Agent

typealias Project = build.cairn.contracts.Project

typealias Skill = build.cairn.contracts.Skill

typealias SnapshotSkill = build.cairn.contracts.ConversationSkill

typealias Snapshot = build.cairn.contracts.ConversationSnapshot

typealias RunRetryCause = build.cairn.contracts.Cause

typealias RunRetry = build.cairn.contracts.Retry

typealias ConversationExecution = build.cairn.contracts.ConversationExecution

/** Whether it summarizes the agent's context, which is not a turn. */
val ConversationExecution.compacts
    get() = chatExecution?.operation == "compact"

val ConversationExecution.active
    get() = status in listOf("running", "queued", "waiting")

val ConversationExecution.stoppable
    get() = active || (status == "succeeded" && recoveryPending && nativeCleanupPending == true)

typealias ChatEvent = build.cairn.contracts.ChatEvent

@Serializable
data class Grant(
    val id: String,
    val label: String = "",
    val scopes: List<String> = emptyList(),
    val clientId: String = "",
)

@Serializable data class FileContent(val content: String)

@Serializable data class TokenResult(val token: String)

@Serializable
data class OAuthClient(
    val client_name: String = "",
    val redirect_uri: String = "",
    val client_domain: String? = null,
)

@Serializable
data class ConsentPreview(
    val client: OAuthClient,
    val scopes: List<String>,
    val installations: List<Installation> = emptyList(),
    val confirmationRequired: Boolean = false,
)

@Serializable data class ConsentResult(val redirect: String)

typealias TaskOutcome = build.cairn.boundary.TaskOutcome

typealias ChatExecution = build.cairn.boundary.ChatExecution
