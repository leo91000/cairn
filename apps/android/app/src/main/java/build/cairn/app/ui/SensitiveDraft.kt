package build.cairn.app.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldBuffer
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.hiddenMarker
import build.cairn.app.data.sensitiveText

/**
 * Only markers enter the editor (including IME composition, undo and restoration). Values live for
 * one open page and are substituted only when constructing a reviewed request.
 */
internal class SensitiveDraft : InputTransformation {
    private val values = mutableMapOf<String, String>()
    private var next = 1
    private var reviewedText = ""
    private var included by mutableStateOf(emptySet<String>())

    private fun capture(value: String, existing: Set<String>): String {
        var marker: String
        do {
            marker = "⟦masqué ${next++}⟧"
        } while (marker in existing)
        values[marker] = value
        return marker
    }

    override fun TextFieldBuffer.transformInput() {
        val candidate = asCharSequence().toString()
        if (candidate == originalText.toString()) return
        revoke()
        val markers = hiddenMarker.findAll(candidate).map { it.value }.toSet()
        values.keys.retainAll(markers)
        val replacements =
            sensitiveText
                .findAll(candidate)
                .map {
                    it.range to capture(it.value, markers)
                }
                .toList()
        if (replacements.isEmpty()) return
        replacements.asReversed().forEach { (range, marker) ->
            replace(range.first, range.last + 1, marker)
        }
        Analytics.secretDetected(replacements.size)
    }

    fun hide(field: TextFieldState, value: String) {
        revoke()
        field.edit {
            val marker =
                capture(value, hiddenMarker.findAll(asCharSequence()).map { it.value }.toSet())
            val start = selection.min
            replace(start, selection.max, marker)
            selection = TextRange(start + marker.length)
        }
        Analytics.secretReviewed("hide")
    }

    fun clear() {
        values.clear()
        revoke()
    }

    fun revoke() {
        reviewedText = ""
        included = emptySet()
    }

    fun canInclude(marker: String, text: String) =
        marker in values && text.indexOf(marker) == text.lastIndexOf(marker) && marker in text

    fun included(marker: String, text: String) =
        marker in included && reviewedText == text && canInclude(marker, text)

    fun include(marker: String, text: String) {
        require(canInclude(marker, text))
        if (reviewedText != text) revoke()
        reviewedText = text
        included = included + marker
        Analytics.secretReviewed("include")
    }

    fun remove(marker: String, field: TextFieldState) {
        values.remove(marker)
        revoke()
        field.edit {
            hiddenMarker
                .findAll(asCharSequence().toString())
                .filter { it.value == marker }
                .toList()
                .asReversed()
                .forEach {
                    replace(it.range.first, it.range.last + 1, "")
                }
        }
        Analytics.secretReviewed("remove")
    }

    fun ready(text: String) = !sensitiveText.containsMatchIn(text)

    fun forDelivery(text: String, body: String): String {
        require(ready(text) && !sensitiveText.containsMatchIn(body)) {
            "Vérifiez les passages masqués avant l’envoi."
        }
        val delivery =
            hiddenMarker.replace(body) {
                if (included(it.value, text)) values.getValue(it.value) else it.value
            }
        // A retry requires fresh confirmation even when the previous response was lost.
        revoke()
        return delivery
    }
}

@Composable
internal fun SensitiveDraftReview(composer: ComposerState, enabled: Boolean) {
    val text = composer.text
    val markers = remember(text) { hiddenMarker.findAll(text).map { it.value }.distinct().toList() }
    if (markers.isEmpty()) return
    val review = composer.review
    var open by remember(composer) { mutableStateOf(false) }
    TextButton(
        onClick = { open = true },
        enabled = enabled,
        modifier = Modifier.testTag("secret-review"),
    ) {
        Icon(CairnIcons.Key, null, Modifier.size(18.dp))
        Spacer(Modifier.width(6.dp))
        Text(
            if (markers.any { review.included(it, text) }) "Envoi en clair confirmé · Vérifier"
            else "Passages masqués (${markers.size}) · Vérifier"
        )
    }
    if (open)
        AlertDialog(
            onDismissRequest = { open = false },
            properties = DialogProperties(securePolicy = SecureFlagPolicy.SecureOn),
            title = { Text("Passages masqués") },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    Text(
                        "Les passages restent masqués à l’envoi. La détection est partielle. Pour un secret, utilisez une demande privée 1Password. Chaque passage confirmé sera envoyé en clair une fois et enregistré dans l’historique."
                    )
                    markers.forEach { marker ->
                        Spacer(Modifier.height(12.dp))
                        Text(marker, style = MaterialTheme.typography.titleMedium)
                        if (!review.canInclude(marker, text))
                            Text("Valeur oubliée ou repère copié. Ce passage restera masqué.")
                        else if (review.included(marker, text)) Text("Envoi en clair confirmé")
                        else
                            TextButton(
                                onClick = { review.include(marker, text) },
                                enabled = enabled,
                            ) {
                                Text("Ce n’est pas un secret · Inclure")
                            }
                        TextButton(
                            onClick = { review.remove(marker, composer.field) },
                            enabled = enabled,
                        ) {
                            Text("Retirer")
                        }
                    }
                }
            },
            confirmButton = { TextButton(onClick = { open = false }) { Text("Fermer") } },
        )
}
