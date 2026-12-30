package build.cairn.app.data

import android.content.Context
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import build.cairn.contracts.ModelComparison
import build.cairn.contracts.StartModelComparisonInput
import build.cairn.contracts.UpdateModelComparisonInput
import java.security.MessageDigest
import java.util.UUID
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonObject

private const val PREFIX = "comparison-request:"

/** Commit a UUID before sending. Keep task text, commands and reports out of preferences. */
internal class ComparisonReceipts(private val context: Context) {
    private fun scope(workspace: Workspace): String {
        val account = checkNotNull(workspace.session.account).id
        val installation = checkNotNull(workspace.installation).id
        return "$PREFIX${workspace.origin}:$account:$installation:"
    }

    private suspend fun reserve(name: String, proposed: String): String {
        val key = stringPreferencesKey(name)
        val saved = context.dataStore.edit { if (it[key] == null) it[key] = proposed }
        return checkNotNull(saved[key])
    }

    suspend fun launch(
        workspace: Workspace,
        input: StartModelComparisonInput,
        send: suspend (StartModelComparisonInput) -> ModelComparison,
    ): ModelComparison {
        val fields = wireJson.encodeToJsonElement(input).jsonObject - "requestId"
        val digest =
            MessageDigest.getInstance("SHA-256")
                .digest(JsonObject(fields).toString().toByteArray())
                .joinToString("") { "%02x".format(it) }
        val name = "${scope(workspace)}launch:$digest"
        val requestId = reserve(name, input.requestId)
        val key = stringPreferencesKey(name)
        val result =
            try {
                send(input.copy(requestId = requestId))
            } catch (e: ApiException) {
                if (e.status == 410) {
                    context.dataStore.edit { if (it[key] == requestId) it.remove(key) }
                }
                throw e
            }
        context.dataStore.edit { if (it[key] == requestId) it.remove(key) }
        return result
    }

    suspend fun retry(workspace: Workspace, candidate: String) =
        reserve("${scope(workspace)}retry:$candidate", UUID.randomUUID().toString())

    /** A poll cannot acknowledge a retry. The new attempt may already have failed again. */
    suspend fun pendingRetries(
        workspace: Workspace,
        comparison: ModelComparison,
        confirmed: UpdateModelComparisonInput? = null,
    ): Set<String> {
        val prefix = "${scope(workspace)}retry:"
        val closed = comparison.stopped || comparison.selectedId != null
        val pending = mutableSetOf<String>()
        context.dataStore.edit { saved ->
            for (item in comparison.candidates) {
                val key = stringPreferencesKey(prefix + item.chatId)
                val requestId = saved[key] ?: continue
                val stopped =
                    confirmed?.action == "stop" &&
                        (confirmed.candidateId == null || confirmed.candidateId == item.chatId)
                val acknowledged =
                    confirmed?.candidateId == item.chatId && confirmed.requestId == requestId
                if (closed || stopped || acknowledged || item.state in listOf("stopped", "deleted"))
                    saved.remove(key)
                else pending += item.chatId
            }
        }
        return pending
    }

    suspend fun clear() {
        context.dataStore.edit { saved ->
            saved.asMap().keys.filter { it.name.startsWith(PREFIX) }.forEach { saved.remove(it) }
        }
    }
}
