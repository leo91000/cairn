package build.cairn.app.ui

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlin.math.abs
import kotlin.math.roundToLong

private const val GIB_BYTES = 1024.0 * 1024.0 * 1024.0

private fun formatAllowanceGio(bytes: Long): String {
    val gio = bytes / GIB_BYTES
    val rounded = gio.roundToLong()
    return if (abs(gio - rounded) < 0.05) "$rounded Gio"
    else String.format(Locale.FRANCE, "%.1f Gio", gio)
}

private fun formatUsedGio(bytes: Long): String =
    String.format(Locale.FRANCE, "%.1f Gio", bytes / GIB_BYTES)

private fun diskUsageSummary(used: Long?, allowance: Long?): String =
    when {
        used != null && allowance != null ->
            "${formatUsedGio(used)} / ${formatAllowanceGio(allowance)} utilisés"
        used != null -> "${formatUsedGio(used)} utilisés"
        else -> ""
    }

@Composable
internal fun DiskNoticeRow(notice: DiskNotice) {
    val allowance = notice.allowanceBytes?.let(::formatAllowanceGio)
    val usage = diskUsageSummary(notice.usedBytes, notice.allowanceBytes)
    val (title, detail, failed) =
        when (notice.reason) {
            "granted" ->
                Triple(
                    if (allowance != null) "Disque étendu à $allowance" else "Disque étendu",
                    notice.usedBytes?.let { "${formatUsedGio(it)} utilisés" }.orEmpty(),
                    false,
                )
            "task-limit" -> Triple("Limite d’extension disque atteinte", usage, true)
            "waiting-conversation",
            "shared-capacity" ->
                Triple(
                    "Espace disque faible",
                    listOf(usage, "capacité partagée pleine")
                        .filter { it.isNotBlank() }
                        .joinToString(" · "),
                    true,
                )
            else ->
                Triple(
                    "Espace disque faible",
                    listOf(usage, "vérification de la capacité")
                        .filter { it.isNotBlank() }
                        .joinToString(" · "),
                    false,
                )
        }
    ConversationDivider(
        title = title,
        detail = detail,
        icon = CairnIcons.Server,
        tag = "runtime-disk-notice",
        failed = failed,
    )
}

@Composable
internal fun EnvironmentExpirationRow(expiration: EnvironmentExpiration) {
    ConversationDivider(
        title = "Environnement expiré",
        detail =
            if (expiration.current)
                "Reprise au prochain message avec l’historique. Modifications non poussées perdues."
            else "",
        icon = CairnIcons.Hourglass,
        tag = "environment-expiration",
    )
}

@Composable
internal fun EnvironmentCleanupError(error: String) {
    Text(
        "Le nettoyage réessaiera : $error",
        modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
        color = MaterialTheme.colorScheme.error,
    )
}
