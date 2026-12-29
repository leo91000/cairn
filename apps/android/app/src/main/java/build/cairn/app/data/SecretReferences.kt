package build.cairn.app.data

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*

@Serializable
internal data class SecretRequest(
    val requestId: String,
    val origin: String,
    val selector: String,
    val status: String,
    val expiresAt: Long,
)

@Serializable
internal data class SecretRequests(val agentId: String, val requests: List<SecretRequest>)

@Serializable
internal data class ReferenceEntry(val id: String, val name: String, val reference: String? = null)

@Serializable internal data class SecretDependency(val chatId: String, val requestId: String)

@Serializable
internal data class SecretProfile(
    val profileId: String,
    val revision: String,
    val name: String,
    val accountId: String,
    val reference: String,
    val dependencies: List<SecretDependency>,
)

@Serializable
internal data class SecretReferences(
    val accounts: List<ReferenceEntry>,
    val profiles: List<SecretProfile>,
)

@Serializable internal data class ReferenceEntries(val items: List<ReferenceEntry>)

/** The wire contract has no secret value or preview, including for verification. */
internal data class ReferenceSelection(
    val accountId: String = "",
    val reference: String = "",
    val profile: SecretProfile? = null,
) {
    val complete
        get() = accountId.isNotBlank() && reference.startsWith("op://")

    fun write(body: JsonObjectBuilder) {
        body.put("accountId", accountId)
        body.put("reference", reference.trim())
    }
}

/** Never save this proof in a draft or send it to any other API. */
internal class CheckedReference(
    val selection: ReferenceSelection,
    private val verification: String,
) {
    fun write(body: JsonObjectBuilder, approval: Boolean) {
        body.put("verification", verification)
        if (approval && selection.profile != null) body.identify(selection.profile)
        else selection.write(body)
    }
}

internal fun JsonObjectBuilder.identify(profile: SecretProfile) {
    put("profileId", profile.profileId)
    put("revision", profile.revision)
}

internal suspend inline fun <reified T> CairnApi.references(
    agentId: String,
    action: String,
    fields: JsonObjectBuilder.() -> Unit = {},
): T =
    send(
        "POST",
        "/secret-references",
        buildJsonObject {
            put("agentId", agentId)
            put("action", action)
            fields()
        },
    )

internal suspend inline fun <reified T> CairnApi.secretRequests(
    chatId: String,
    action: String,
    requestId: String? = null,
    selection: CheckedReference? = null,
): T =
    send(
        "POST",
        "/secret-requests",
        buildJsonObject {
            put("chatId", chatId)
            put("action", action)
            requestId?.let { put("requestId", it) }
            if (action == "approve") {
                checkNotNull(selection).write(this, approval = true)
            }
        },
    )
