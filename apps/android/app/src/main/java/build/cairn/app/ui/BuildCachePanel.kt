package build.cairn.app.ui

import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnViewModel
import build.cairn.contracts.BuildCacheSettings
import build.cairn.contracts.GetBuildCacheSettingsInput
import build.cairn.contracts.getBuildCacheSettings
import build.cairn.contracts.saveBuildCacheSettings
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
internal fun BuildCachePanel(vm: CairnViewModel) {
    BuildCachePanel(
        load = { vm.api.getBuildCacheSettings(GetBuildCacheSettingsInput()) },
        save = {
            vm.api.saveBuildCacheSettings(it).also {
                Analytics.track("installation_settings_saved", mapOf("section" to "build_cache"))
            }
        },
    )
}

@Composable
internal fun BuildCachePanel(
    load: suspend () -> BuildCacheSettings,
    save: suspend (BuildCacheSettings) -> BuildCacheSettings,
) {
    val scope = rememberCoroutineScope()
    var current by remember { mutableStateOf<BuildCacheSettings?>(null) }
    var draft by remember { mutableStateOf<BuildCacheSettings?>(null) }
    var size by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var saved by remember { mutableStateOf(false) }

    fun edit(value: BuildCacheSettings) {
        draft = value
        saved = false
    }

    suspend fun request(update: BuildCacheSettings? = null) {
        if (busy) return
        busy = true
        error = null
        try {
            val result = if (update == null) load() else save(update)
            current = result
            draft = result
            size = result.localGiB.toString()
            saved = update != null
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = e.message ?: "Réglages du cache indisponibles."
        } finally {
            busy = false
        }
    }

    LaunchedEffect(Unit) { request() }
    Panel {
        Explained(
            "Cache de compilation Cargo",
            "Réservé aux projets de confiance. Sur les machines équipées du lanceur mbx de Cairn, les tâches natives administrateur avec accès sans restriction (YOLO) peuvent réutiliser les binaires des autres tâches dès le prochain tour.",
        ) {
            Text(
                "Cache de compilation Cargo",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleLarge,
            )
        }
        Note("Réservé aux projets de confiance.")
        draft?.let { value ->
            SwitchRow(
                "Partager les compilations Rust",
                "Cache local sur chaque machine",
                value.enabled,
                enabled = !busy,
            ) {
                edit(value.copy(enabled = it))
            }
            Field(
                "Cible locale par machine (Gio)",
                size,
                {
                    size = it
                    saved = false
                },
                enabled = !busy,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                help =
                    "De 1 à 4 096 Gio. Les fichiers actifs peuvent dépasser temporairement la cible. Laissez les deux destinations vides pour un cache local administrateur seul.",
            )
            Note("1 à 4 096 Gio")
            fun clearRemote() {
                edit(
                    value.copy(
                        bucket = "",
                        endpoint = "",
                        region = "",
                        serverUrl = "",
                        protectedNative = false,
                        virtualMachines = false,
                        publish = false,
                    )
                )
            }
            if (value.serverUrl.isEmpty())
                Field(
                    "Bucket S3 (facultatif)",
                    value.bucket,
                    { edit(value.copy(bucket = it.trim())) },
                    enabled = !busy,
                )
            val direct =
                value.bucket.isNotEmpty() ||
                    value.region.isNotEmpty() ||
                    value.endpoint.isNotEmpty()
            if (direct) {
                Field(
                    "Adresse S3",
                    value.endpoint,
                    {
                        val endpoint = it.trim()
                        val region =
                            if (endpoint.endsWith(".r2.cloudflarestorage.com")) "auto"
                            else value.region
                        edit(value.copy(endpoint = endpoint, region = region))
                    },
                    enabled = !busy,
                    help =
                        "Pour Cloudflare R2, collez l’adresse HTTPS S3 sans barre finale. La région sera remplie automatiquement. Pour AWS, laissez l’adresse vide.",
                )
                Note("Installez les identifiants sur chaque machine.")
                Field(
                    "Région S3",
                    value.region,
                    { edit(value.copy(region = it.trim())) },
                    enabled = !busy,
                )
            } else {
                Field(
                    "Serveur mbx-cache privé (facultatif)",
                    value.serverUrl,
                    {
                        if (it.isBlank()) clearRemote() else edit(value.copy(serverUrl = it.trim()))
                    },
                    enabled = !busy,
                    help =
                        "Utilisez une adresse HTTPS sans barre finale. Tous les lecteurs, y compris les administrateurs, peuvent exécuter les binaires publiés par ces tâches. Vérifiez que vous faites confiance à chaque contributeur.",
                )
                if (value.serverUrl.isNotEmpty()) {
                    Note(
                        "Installez un jeton de projet par environnement. Les lecteurs exécutent les binaires publiés par ces tâches. Faites confiance à chaque contributeur."
                    )
                    SwitchRow(
                        "Inclure les tâches natives protégées",
                        "Accès en écriture au projet requis",
                        value.protectedNative,
                        enabled = !busy,
                    ) {
                        edit(value.copy(protectedNative = it))
                    }
                    SwitchRow(
                        "Inclure les machines virtuelles",
                        "Accès en écriture au projet requis",
                        value.virtualMachines,
                        enabled = !busy,
                    ) {
                        edit(value.copy(virtualMachines = it))
                    }
                }
            }
            if (direct || value.serverUrl.isNotEmpty() || value.publish) {
                SwitchRow(
                    "Publier dans le cache distant",
                    "Autoriser les tâches à écrire des binaires",
                    value.publish,
                    enabled = !busy,
                ) {
                    edit(value.copy(publish = it))
                }
                OutlinedButton(
                    enabled = !busy,
                    onClick = {
                        clearRemote()
                    },
                ) {
                    Text("Retirer le cache distant")
                }
            }
            val change =
                size.toIntOrNull()?.takeIf { it in 1..4096 }?.let { value.copy(localGiB = it) }
            Button(
                enabled = !busy && change != null && change != current,
                onClick = {
                    if (change != null) scope.launch { request(change) }
                },
            ) {
                Text("Enregistrer le cache")
            }
        }
        if (busy) LinearProgressIndicator()
        if (saved) Text("Réglages du cache enregistrés")
        error?.let {
            Text(it, color = MaterialTheme.colorScheme.error)
            OutlinedButton(enabled = !busy, onClick = { scope.launch { request() } }) {
                Text("Recharger les réglages du cache")
            }
        }
    }
}
