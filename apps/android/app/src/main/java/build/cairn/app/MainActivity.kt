package build.cairn.app

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.os.BundleCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.NEW_CHAT_TARGET
import build.cairn.app.data.isAuthorizationLink
import build.cairn.app.data.notificationTarget
import build.cairn.app.diagnostics.FrameMonitor
import build.cairn.app.system.SharedContent
import build.cairn.app.system.sharedContent
import build.cairn.app.ui.AppUpdatePrompt
import build.cairn.app.ui.CairnApp
import build.cairn.app.ui.CairnTheme
import build.cairn.app.ui.LocalAppUpdates
import build.cairn.app.ui.cairnDarkTheme
import build.cairn.app.update.UpdateViewModel

class MainActivity : ComponentActivity() {
    private val frameMonitor by lazy { FrameMonitor(window) }
    private var targetAccount by mutableStateOf("")
    private var targetChat by mutableStateOf("")
    private var targetCacheScope by mutableStateOf("")
    private var sharedUrl by mutableStateOf("")
    private var shared by mutableStateOf<SharedContent?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        setTheme(R.style.Theme_Cairn)
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // After process death the system redelivers the launch intent, whose request may
        // already have been consumed; one still waiting at that point is in the saved state.
        // Reopened from Recents after Back closed it, the task starts again from that intent too.
        val replayed = intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
        receive(intent, launched = savedInstanceState == null && !replayed)
        savedInstanceState?.let(::restorePending)
        setContent {
            val vm: CairnViewModel = viewModel()
            val preference by vm.theme.collectAsStateWithLifecycle(initialValue = "system")
            val dark = cairnDarkTheme(preference)
            SideEffect {
                val bars =
                    SystemBarStyle.auto(
                        android.graphics.Color.TRANSPARENT,
                        android.graphics.Color.TRANSPARENT,
                    ) {
                        dark
                    }
                enableEdgeToEdge(statusBarStyle = bars, navigationBarStyle = bars)
            }
            // Preview installs alongside Cairn and has its own signing identity.
            val updates =
                if (BuildConfig.BUILD_TYPE == "preview") null else viewModel<UpdateViewModel>()
            CairnTheme(preference) {
                CompositionLocalProvider(LocalAppUpdates provides updates) {
                    if (updates != null) AppUpdatePrompt(updates)
                    CairnApp(
                        sharedUrl,
                        consumedShare = {
                            sharedUrl = ""
                            forgetShare()
                        },
                        vm = vm,
                        targetChat = targetChat,
                        targetAccount = targetAccount,
                        targetCacheScope = targetCacheScope,
                        consumedTarget = { targetChat = "" },
                        shared = shared,
                        consumedShared = {
                            shared = null
                            forgetShare()
                        },
                    )
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        if (intent.action in shareActions) setIntent(intent)
        receive(intent)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString(PENDING_SHARE, sharedUrl)
        if (targetChat.isNotEmpty()) {
            outState.putString(PENDING_TARGET, targetChat)
            outState.putString(PENDING_TARGET_SCOPE, targetCacheScope)
            outState.putString(PENDING_TARGET_ACCOUNT, targetAccount)
        }
        shared?.let {
            outState.putString(PENDING_TEXT, it.text)
            outState.putParcelableArrayList(PENDING_FILES, ArrayList(it.files))
            outState.putString(PENDING_TYPE, it.mediaType)
        }
    }

    /** What the previous activity had not handled yet, such as when turned while loading. */
    private fun restorePending(saved: Bundle) {
        saved.getString(PENDING_TARGET)?.let {
            targetChat = it
            targetCacheScope = saved.getString(PENDING_TARGET_SCOPE).orEmpty()
            targetAccount = saved.getString(PENDING_TARGET_ACCOUNT).orEmpty()
        }
        sharedUrl = saved.getString(PENDING_SHARE).orEmpty()
        val text = saved.getString(PENDING_TEXT) ?: return
        val files =
            BundleCompat.getParcelableArrayList(saved, PENDING_FILES, Uri::class.java).orEmpty()
        shared = SharedContent(text, files, saved.getString(PENDING_TYPE))
    }

    private fun forgetShare() {
        if (intent.action !in shareActions) return
        intent.removeExtra(Intent.EXTRA_TEXT)
        intent.removeExtra(Intent.EXTRA_STREAM)
    }

    override fun onStart() {
        super.onStart()
        frameMonitor.start()
    }

    override fun onStop() {
        frameMonitor.stop()
        super.onStop()
    }

    /** [launched] is false for an intent the system replays after it was already handled. */
    private fun receive(intent: Intent, launched: Boolean = true) {
        val target = notificationTarget(intent)
        if (target != null && (launched || !target.startsWith(NEW_CHAT_TARGET))) {
            targetChat = target
            targetCacheScope = intent.getStringExtra("origin").orEmpty()
            targetAccount = intent.getStringExtra("account").orEmpty()
        }
        if (!launched) return

        val link = intent.getStringExtra(Intent.EXTRA_TEXT).orEmpty()
        if (intent.action == Intent.ACTION_SEND && isAuthorizationLink(link)) sharedUrl = link
        else sharedContent(intent, packageName)?.let { shared = it }
    }
}

private val shareActions = setOf(Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE)
private const val PENDING_SHARE = "pending-share"
private const val PENDING_TARGET = "pending-target"
private const val PENDING_TARGET_SCOPE = "pending-target-scope"
private const val PENDING_TARGET_ACCOUNT = "pending-target-account"
private const val PENDING_TEXT = "pending-share-text"
private const val PENDING_FILES = "pending-share-files"
private const val PENDING_TYPE = "pending-share-type"
