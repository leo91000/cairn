package build.cairn.app.ui

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import build.cairn.app.data.*
import build.cairn.contracts.ChatFallback

/** The model a conversation runs on, or would with its next message. */
internal data class ChosenModel(val provider: String, val model: String)

internal data class ChatFallbackNotice(
    val title: String,
    val reason: String,
    /** What to go back to. */
    val first: String,
)

/**
 * What a conversation says while it runs on its agent's fallback: the model at work, why it left
 * the first one, and the name to go back to. One coding agent on both sides is told by its models.
 */
internal fun chatFallbackNotice(
    fallback: ChatFallback,
    current: ChosenModel,
    models: List<CodingAgentModel> = emptyList(),
): ChatFallbackNotice {
    val same = fallback.provider == current.provider
    val label = providerLabel(fallback.provider)
    fun modelName(value: String) =
        findCatalogModel(models, fallback.provider, value)?.displayName?.ifBlank { null } ?: value
    val first = if (same) modelName(fallback.model) else label
    return ChatFallbackNotice(
        title =
            "Suite sur ${if (same) modelName(current.model) else providerLabel(current.provider)}",
        reason =
            when (fallback.reason) {
                "usage" -> "$first a atteint sa limite d’utilisation."
                "account" -> "Aucun compte $label n’était connecté et actif."
                else ->
                    "Aucun compte $label ne proposait ${if (fallback.model.isBlank()) "son modèle" else modelName(fallback.model)}."
            },
        first = first,
    )
}

/** Whether the next message already goes back to the first model. */
internal fun returnsToFirstModel(
    fallback: ChatFallback,
    current: ChosenModel,
    chosen: ChosenModel,
): Boolean =
    chosen.provider == fallback.provider &&
        (chosen.model == fallback.model ||
            (fallback.provider != current.provider && chosen.model.isBlank()))

/**
 * Whether choices made before the move were for the model the conversation left: they go with it,
 * as for a queued message. A choice of another model or coding agent stays.
 */
internal fun leftWithFirstModel(fallback: ChatFallback, chosen: ChosenModel): Boolean =
    chosen.provider == fallback.provider &&
        (chosen.model.isBlank() || chosen.model == fallback.model)

/** The speed that sends the next message as the first model ran; empty would inherit another. */
internal fun firstModelSpeed(fallback: ChatFallback): String =
    if (fallback.provider == "codex") fallback.speed.ifBlank { STANDARD_SPEED } else ""

private val secondReason = Regex("The fallback, (.+), is not available either: (.+)\\.$")

/** The server's wait [reason] with its fallback's part in French. */
internal fun translatedFallback(reason: String): String {
    val second = fallbackUnavailable(reason) ?: return reason
    return secondReason.replace(reason.trim(), Regex.escapeReplacement(second))
}

/** Why the agent's fallback did not take over either, from the server's wait [reason]. */
internal fun fallbackUnavailable(reason: String?): String? {
    val (name, cause) = secondReason.find(reason.orEmpty().trim())?.destructured ?: return null
    val why =
        when (cause) {
            "usage limit reached" -> "limite d’utilisation atteinte"
            "no account signed in and active" -> "aucun compte connecté et actif"
            "no account offers this model" -> "aucun compte ne propose ce modèle"
            "no account ready yet" -> "aucun compte n’est encore prêt"
            else -> cause
        }
    return "Le modèle de secours, $name, n’est pas disponible non plus : $why."
}

/** The conversation runs on its agent's fallback, with the way back until it is chosen. */
@Composable
internal fun ChatFallbackBanner(
    notice: ChatFallbackNotice,
    returning: Boolean,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    /** Null for a reader, who cannot direct the agent. */
    goBack: (() -> Unit)?,
) {
    Notice(
        if (returning) "Votre prochain message revient à ${notice.first}." else notice.reason,
        modifier.padding(horizontal = 12.dp, vertical = 4.dp).testTag("conversation-fallback"),
        title = notice.title,
        icon = CairnIcons.Repeat,
        maxLines = 3,
        action =
            if (goBack == null || returning) null
            else
                ({
                    TextButton(
                        onClick = goBack,
                        enabled = enabled,
                        modifier =
                            Modifier.semantics {
                                contentDescription = "Revenir à ${notice.first}"
                            },
                    ) {
                        Text("Revenir")
                    }
                }),
    )
}
