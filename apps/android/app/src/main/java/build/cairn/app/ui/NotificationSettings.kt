package build.cairn.app.ui

import android.Manifest
import android.content.Intent
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.data.*

@Composable
fun NotificationSettings(vm: CairnViewModel) {
    val context = LocalContext.current
    val enabled by vm.notifications.enabled.collectAsStateWithLifecycle(false)
    val reenrollmentRequired by
        vm.notifications.nativeReenrollmentRequired.collectAsStateWithLifecycle(false)
    var allowed by remember { mutableStateOf(notificationsAllowed(context)) }
    Poll("notification-permission", 3000) { allowed = notificationsAllowed(context) }
    val permission =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            allowed = granted && notificationsAllowed(context)
            if (allowed) vm.perform { setNativeNotifications(true) }
        }
    Panel {
        Explained(
            "Notifications",
            "Être prévenu lorsqu’un agent vous pose une question, ou termine ce que vous lui avez demandé.\n\nRecevez les notifications de toutes vos installations accessibles avec un seul enregistrement de cet appareil. Android peut retarder leur réception pour économiser la batterie.",
        ) {
            Text(
                "Notifications",
                Modifier.weight(1f, fill = false),
                style = MaterialTheme.typography.titleLarge,
            )
        }
        Toggle("Notifications push", enabled) { next ->
            if (next && Build.VERSION.SDK_INT >= 33 && !allowed)
                permission.launch(Manifest.permission.POST_NOTIFICATIONS)
            else vm.perform { setNativeNotifications(next) }
        }
        if (reenrollmentRequired) Text(NATIVE_PUSH_REENROLLMENT_MESSAGE)
        if (!allowed) Text("Les notifications sont actuellement désactivées dans Android.")
        TextButton(
            onClick = {
                context.startActivity(
                    Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                        .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
                )
            }
        ) {
            Text("Réglages Android")
        }
    }
}
