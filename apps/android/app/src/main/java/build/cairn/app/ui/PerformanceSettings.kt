package build.cairn.app.ui

import android.content.Intent
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.analytics.Analytics
import build.cairn.app.data.CairnViewModel
import build.cairn.app.diagnostics.Performance
import build.cairn.app.diagnostics.PerformanceSnapshot
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Composable
internal fun PerformanceSettings(vm: CairnViewModel) {
    val enabled by vm.telemetryEnabled.collectAsStateWithLifecycle(initialValue = false)
    val analyticsEnabled by
        vm.analyticsEnabled.collectAsStateWithLifecycle(initialValue = Analytics.enabled)
    PerformanceSettings(
        telemetryEnabled = enabled,
        setTelemetryEnabled = vm::setTelemetryEnabled,
        analyticsEnabled = analyticsEnabled,
        setAnalyticsEnabled = vm::setAnalyticsEnabled,
    )
}

@Composable
internal fun PerformanceSettings(
    telemetryEnabled: Boolean,
    setTelemetryEnabled: (Boolean) -> Unit,
    analyticsEnabled: Boolean = true,
    setAnalyticsEnabled: (Boolean) -> Unit = {},
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var snapshot by remember { mutableStateOf<PerformanceSnapshot?>(null) }
    var report by remember { mutableStateOf("") }
    suspend fun refresh() {
        val data =
            withContext(Dispatchers.Default) {
                val current = Performance.store.snapshot()
                current to Performance.report(current)
            }
        snapshot = data.first
        report = data.second
    }
    LaunchedEffect(Unit) { refresh() }
    Panel {
        Explained(
            "Diagnostic des performances",
            "Pour analyser un ralentissement, remettez les mesures à zéro, naviguez et balayez entre les conversations, puis revenez copier le rapport.",
        ) {
            Text(
                "Diagnostic des performances",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleLarge,
            )
        }
        Toggle(
            "Envoyer les diagnostics de performances",
            telemetryEnabled,
            help =
                "Aidez à améliorer Cairn en envoyant automatiquement les mesures de performances à Beacon. Les rapports sont liés à votre compte et conservés 14 jours. Aucun message, identifiant de conversation ou secret n’est envoyé.\n\nL’envoi est automatique pendant l’utilisation de l’application. Désactivé, les mesures restent sur ce téléphone.",
            onChange = setTelemetryEnabled,
        )
        Note(
            "Mesures de performances, sans message ni secret. Liées à votre compte, conservées 14 jours."
        )
        if (!telemetryEnabled) Note("Les mesures restent sur ce téléphone.")
        snapshot?.let { data ->
            val frames = data.frames.sumOf { it.count }
            val missed = data.frames.sumOf { it.missedDeadline }
            val frozen = data.frames.sumOf { it.frozen }
            Text("$frames images mesurées · $missed en retard · $frozen images de 700 ms ou plus")
            Text(
                "Depuis le démarrage ou la dernière remise à zéro : ${data.elapsedMs / 1000} s.",
                style = MaterialTheme.typography.bodySmall,
            )
        }
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            TextButton(onClick = { scope.launch { refresh() } }) { Text("Actualiser les mesures") }
            TextButton(
                onClick = {
                    Performance.store.clear()
                    scope.launch { refresh() }
                }
            ) {
                Text("Remettre à zéro")
            }
        }
        if (report.isNotEmpty()) {
            CopyButton("Copier le rapport de performances", report)
            OutlinedButton(
                onClick = {
                    // Build the export at the moment of sharing, including the reproduction just
                    // made.
                    scope.launch {
                        refresh()
                        val send =
                            Intent(Intent.ACTION_SEND).apply {
                                type = "text/plain"
                                putExtra(Intent.EXTRA_TEXT, report)
                            }
                        context.startActivity(Intent.createChooser(send, "Partager le diagnostic"))
                    }
                }
            ) {
                Text("Partager le rapport")
            }
        }
    }
    Panel {
        Text("Statistiques produit", style = MaterialTheme.typography.titleLarge)
        Toggle(
            "Partager les statistiques produit",
            analyticsEnabled,
            help =
                "Aidez à améliorer Cairn en partageant les événements d’utilisation via PostHog à travers Beacon. Les événements sont liés à votre compte et à votre adresse e-mail, sans jamais inclure de messages, prompts, titres, noms de dépôts ou secrets.\n\nCe choix vaut pour cet appareil.",
            onChange = setAnalyticsEnabled,
        )
        Note(
            "Événements d’utilisation via PostHog, liés à votre compte et à votre e-mail. Sans message, titre ni secret."
        )
    }
}
