package build.cairn.app.ui

import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.graphics.vector.ImageVector
import build.cairn.app.data.*
import build.cairn.contracts.AccountProviderInput
import build.cairn.contracts.AccountProvidersOutput
import build.cairn.contracts.listCodingAgentAccountProviders
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

// Grok and Kiro from Lobe Icons (MIT, docs/LOBE-ICONS-LICENSE.txt). Mistral from Simple Icons
// (CC0).
internal enum class Engine(val id: String, val label: String, val detail: String, path: String) {
    Grok(
        GROK_BUILD,
        "Grok Build",
        "Abonnement Grok",
        "M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 0 0 -1.829-1A8.975 8.975 0 0 0 5.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815",
    ),
    Vibe(
        "vibe-3.2.9",
        "Mistral Vibe",
        "Clé API Mistral",
        "M17.143 3.429v3.428h-3.429v3.429h-3.428V6.857H6.857V3.43H3.43v13.714H0v3.428h10.286v-3.428H6.857v-3.429h3.429v3.429h3.429v-3.429h3.428v3.429h-3.428v3.428H24v-3.428h-3.43V3.429z",
    ),
    Kiro(
        "qualification-only-kiro-3.14.0",
        "AWS Kiro",
        "Bientôt disponible",
        "M4.594 6.677C6.67-2.226 18.746-2.211 21.16 6.632c.353 1.297 1.725 7.582-1.673 13.747-1.545 2.797-5.841 5.49-6.99 1.883C8.6 25.477 3.315 24.1 5.789 18.609l-.318.143c-3.57 1.305-3.863-1.208-3.173-2.513.45-.84.727-1.335.937-1.897.353-.975.458-1.568.593-2.498.27-1.837.277-3.607.765-5.167zm8.37.01a.92.92 0 0 0 -.81.428c-.217.323-.33.825-.33 1.462 0 .705.15 1.89 1.14 1.89h.008c.757 0 1.214-.705 1.214-1.89 0-.622-.127-1.125-.367-1.455a1.014 1.014 0 0 0 -.855-.435zm4.08 0a.92.92 0 0 0 -.81.428c-.217.323-.33.825-.33 1.462 0 .705.15 1.89 1.14 1.89h.008c.757 0 1.215-.705 1.215-1.89 0-.622-.128-1.125-.368-1.455a1.014 1.014 0 0 0 -.855-.435z",
    );

    val mark: ImageVector by lazy { brandMark(label, path) }
}

internal fun Engine.suggestName(names: List<String>): String {
    val used = names.map { it.lowercase() }.toSet()
    var candidate = label
    var number = 2
    while (candidate.lowercase() in used) candidate = "$label ${number++}"
    return candidate
}

internal fun profileEngine(id: String?) = Engine.entries.find { it.id == id }

internal val Account.engine
    get() = if (provider == ACP) profileEngine(modelProvider) else null

// The model catalog carries the pinned release in the description. Local profiles start with Local.
internal fun modelEngine(provider: String, description: String?): Engine? =
    if (provider != ACP) null
    else
        when {
            description?.startsWith("xAI Grok Build · ") == true -> Engine.Grok
            description?.startsWith("Mistral Vibe · ") == true -> Engine.Vibe
            else -> null
        }

internal data class AcpCatalog(
    val profiles: List<ApiKeyProvider> = emptyList(),
    val loading: Boolean = false,
    val failed: Boolean = false,
    val retry: () -> Unit = {},
)

@Composable
internal fun rememberAcpCatalog(vm: CairnViewModel): AcpCatalog {
    var attempt by remember { mutableIntStateOf(0) }
    val catalog by
        produceState(AcpCatalog(loading = true), vm, attempt) {
            value = AcpCatalog(loading = true)
            value =
                try {
                    val result =
                        withContext(Dispatchers.IO) {
                            vm.api.listCodingAgentAccountProviders(AccountProviderInput(ACP))
                        }
                    when (result) {
                        is AccountProvidersOutput.A -> AcpCatalog(result.providers)
                        is AccountProvidersOutput.B -> AcpCatalog(failed = true)
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    AcpCatalog(failed = true)
                }
        }
    return catalog.copy(retry = { attempt++ })
}

@Composable
internal fun CatalogFailure(catalog: AcpCatalog) {
    Text("Impossible de charger le catalogue ACP.", color = MaterialTheme.colorScheme.error)
    TextButton(onClick = catalog.retry) { Text("Réessayer") }
}

@Composable
internal fun ConnectionCards(
    catalog: AcpCatalog,
    selected: String?,
    busy: Boolean,
    choose: (String) -> Unit,
) {
    val tiles =
        codingAgents.filterNot { it.provider == ACP }.map { it.provider to it.subscription } +
            Engine.entries
                .filter { engine -> catalog.profiles.any { it.id == engine.id } }
                .map { it.id to it.detail } +
            (ACP to "Configuration personnalisée")
    ProviderTiles(tiles) { id, detail, modifier ->
        val engine = profileEngine(id)
        val enabled = !busy && engine != Engine.Kiro
        ProviderTile(
            if (engine == null) id else ACP,
            detail,
            selected == id,
            enabled,
            modifier,
            engine = engine,
            label = if (id == ACP) "Autre moteur ACP" else null,
        ) {
            if (enabled && selected != id) choose(id)
        }
    }
    if (catalog.failed) CatalogFailure(catalog)
}

@Composable
internal fun EngineDetails(description: String) {
    var expanded by remember(description) { mutableStateOf(false) }
    TextButton(onClick = { expanded = !expanded }) {
        Text(if (expanded) "Masquer les détails techniques" else "Détails techniques")
    }
    if (expanded) Note(description)
}
