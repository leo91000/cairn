// Temporary client adapters for the unconverted chat/node/outcome domains.
package build.cairn.boundary

import kotlinx.serialization.Serializable

typealias ContextUsage = build.cairn.contracts.ContextUsage

@Serializable
data class TaskOutcome(
    val status: String,
    val reason: String = "",
    val evidence: List<String> = emptyList(),
    val reportedAt: Long = 0,
    val messageId: String? = null,
    /** Who must act next on blocked work: user (the default), requester or external. */
    val waitingOn: String? = null,
)

typealias ChatExecution = build.cairn.contracts.ChatExecution

/**
 * `vm-image`: a Firecracker VM's local ext4 image; `native`: a native node's retained directory.
 */
@Serializable
data class RunStorage(
    val mode: String = "",
    val localBytes: Long? = null,
    val waitingFor: String? = null,
)
