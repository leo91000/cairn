package build.cairn.app.ui

import android.app.Application
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import build.cairn.app.data.CairnViewModel
import build.cairn.app.data.MemoryVault
import kotlinx.coroutines.flow.first
import okhttp3.mockwebserver.MockWebServer

internal class ScrollResumeFixture(
    compose: ComposeContentTestRule,
    app: Application,
    server: MockWebServer,
) {
    private class Owner : LifecycleOwner {
        override val lifecycle = LifecycleRegistry(this)
    }

    val vm = CairnViewModel(app, MemoryVault(), beaconOrigin = "")
    var opened by mutableStateOf(true)
    private lateinit var owner: Owner
    val lifecycle: LifecycleRegistry
        get() = owner.lifecycle

    init {
        compose.setContent {
            val workspace by vm.state.collectAsStateWithLifecycle()
            LaunchedEffect(Unit) {
                vm.state.first { it.ready }
                vm.connect(server.url("/").toString())
            }
            val testOwner = remember {
                Owner().also { it.lifecycle.currentState = Lifecycle.State.RESUMED }
            }
            owner = testOwner
            if (workspace.session.authenticated && opened) {
                CompositionLocalProvider(LocalLifecycleOwner provides testOwner) {
                    CairnTheme("dark") {
                        Surface(Modifier.fillMaxSize()) {
                            ChatScreen(
                                vm,
                                workspace,
                                "aa61a476-87e5-5034-b813-8a63564107d7",
                                openChat = {},
                            )
                        }
                    }
                }
            }
        }
    }
}
