package build.cairn.app.ui

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import build.cairn.app.data.ApiException
import build.cairn.app.data.Workspace
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import okhttp3.HttpUrl.Companion.toHttpUrl

/** Whether the owner can change the address the installation answers on. */
internal fun hasWebAddress(state: Workspace) =
    state.isOwner && state.session.installationSubdomains && state.installation?.slug != null

@Composable
internal fun InstallationSubdomain(state: Workspace, save: suspend (String, String) -> Unit) {
    if (!hasWebAddress(state)) return
    val installation = state.installation ?: return
    val current = installation.slug ?: return
    val origin = state.origin.toHttpUrl()
    val address = origin.newBuilder().host("$current.${origin.host}").build()
    var slug by rememberSaveable(installation.id, current) { mutableStateOf(current) }
    var busy by remember { mutableStateOf(false) }
    var error by remember(installation.id, current) { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    Panel {
        Text("Adresse web de l’installation", style = MaterialTheme.typography.titleLarge)
        Text(address.toString())
        OutlinedTextField(
            value = slug,
            onValueChange = {
                slug = it
                error = null
            },
            enabled = !busy,
            modifier = Modifier.fillMaxWidth(),
            label = { Text("Sous-domaine") },
            trailingIcon = {
                HelpTip(
                    "Sous-domaine",
                    "1 à 63 lettres minuscules, chiffres ou tirets internes.\n\nLes anciennes adresses restent réservées et redirigent vers la nouvelle.",
                )
            },
            singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            supportingText = { Text("a-z, 0-9, tirets · 63 max.") },
            isError = error != null,
        )
        Note(
            "L’ancienne adresse redirige vers la nouvelle. Les brouillons du navigateur restent sur l’ancien site."
        )
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        Button(
            enabled = !busy && slug != current && slug.isNotBlank() && slug.length <= 63,
            onClick = {
                scope.launch {
                    busy = true
                    error = null
                    try {
                        save(installation.id, slug)
                    } catch (e: Exception) {
                        if (e is CancellationException) throw e
                        error =
                            when ((e as? ApiException)?.status) {
                                400 -> "Ce sous-domaine est invalide ou réservé."
                                409 -> "Ce sous-domaine est indisponible."
                                429 -> "Trop de tentatives. Réessayez dans une minute."
                                else -> "Impossible de modifier l’adresse. Réessayez."
                            }
                    } finally {
                        busy = false
                    }
                }
            },
        ) {
            Text("Enregistrer le sous-domaine")
        }
    }
}
