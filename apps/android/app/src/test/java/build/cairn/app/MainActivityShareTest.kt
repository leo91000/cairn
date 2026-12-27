package build.cairn.app

import android.app.Application
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.compose.runtime.MutableState
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ApplicationProvider
import androidx.work.testing.WorkManagerTestInitHelper
import build.cairn.app.data.CairnViewModel
import build.cairn.app.system.SharedContent
import build.cairn.app.system.newChatIntent
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class MainActivityShareTest {
    @Before
    fun initializeWork() {
        initializeSynchronousWorkManager(ApplicationProvider.getApplicationContext<Application>())
    }

    @After
    fun closeWork() {
        WorkManagerTestInitHelper.closeWorkDatabase()
    }

    @Test
    fun `process restore keeps the waiting share instead of replaying the launch share`() {
        fun share(url: String) =
            Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, url)

        // The system restores the original launch intent after process death.
        val launch = share("https://cairn.example/authorize?client_id=first")
        val first = Robolectric.buildActivity(MainActivity::class.java, launch).setup()
        // Even when the APK is configured for production, the default view model
        // in a JVM test must never start a real Beacon session.
        val vm = ViewModelProvider(first.get())[CairnViewModel::class.java]
        assertEquals("", vm.state.value.origin)
        assertEquals("https://cairn.example/authorize?client_id=first", first.get().pendingShare())
        first.newIntent(share("https://cairn.example/authorize?client_id=second"))
        val saved = Bundle()
        first.saveInstanceState(saved)
        first.pause().stop().destroy()

        val restored =
            Robolectric.buildActivity(
                    MainActivity::class.java,
                    share("https://cairn.example/authorize?client_id=first"),
                )
                .setup(saved)
        assertEquals(
            "https://cairn.example/authorize?client_id=second",
            restored.get().pendingShare(),
        )
        restored.pause().stop().destroy()
    }

    @Test
    fun `anything but an authorization link waits as a message, through a restore`() {
        val photo = Uri.parse("content://photos/1")
        val launch =
            Intent(Intent.ACTION_SEND)
                .setType("image/png")
                .putExtra(Intent.EXTRA_STREAM, photo)
                .putExtra(Intent.EXTRA_SUBJECT, "Un titre")
                .putExtra(Intent.EXTRA_TEXT, "https://example.test/article")
        val first = Robolectric.buildActivity(MainActivity::class.java, launch).setup()
        val expected =
            SharedContent("Un titre\nhttps://example.test/article", listOf(photo), "image/png")
        assertEquals("", first.get().pendingShare())
        assertEquals(expected, first.get().pending<SharedContent?>("shared"))
        val saved = Bundle()
        first.saveInstanceState(saved)
        first.pause().stop().destroy()

        val restored =
            Robolectric.buildActivity(MainActivity::class.java, launch.cloneFilter()).setup(saved)
        assertEquals(expected, restored.get().pending<SharedContent?>("shared"))
        restored.pause().stop().destroy()
    }

    @Test
    fun `a message carries the first eight files shared and says so`() = runBlocking {
        val context = ApplicationProvider.getApplicationContext<Application>()
        val activity = Robolectric.buildActivity(MainActivity::class.java).setup()
        val vm = ViewModelProvider(activity.get())[CairnViewModel::class.java]
        val files = List(9) { Uri.parse("content://photos/$it") }
        files.forEachIndexed { index, uri ->
            shadowOf(context.contentResolver).registerInputStreamSupplier(uri) {
                ByteArray(index + 1).inputStream()
            }
        }
        val opened = vm.state.value.notice
        val eight = vm.draftShared(SharedContent("Regarde", files.take(8), "image/png"))
        assertEquals(opened, vm.state.value.notice)
        assertEquals(8, vm.chatDrafts.getValue(eight).attachments.size)

        val nine = vm.draftShared(SharedContent("Regarde", files, "image/png"))
        val draft = vm.chatDrafts.getValue(nine)
        assertEquals("Regarde", draft.text)
        assertEquals((1..8).toList(), draft.attachments.map { it.attachment.size })
        assertEquals("Seuls les 8 premiers fichiers sont joints.", vm.state.value.notice)
        activity.pause().stop().destroy()
        Unit
    }

    @Test
    fun `the widget's request is not replayed after process death`() {
        val launch =
            newChatIntent(ApplicationProvider.getApplicationContext<Application>(), "widget")
        val first = Robolectric.buildActivity(MainActivity::class.java, launch).setup()
        assertEquals("@new/widget/", first.get().pending("targetChat"))
        first.get().state<String>("targetChat").value = ""
        val saved = Bundle()
        first.saveInstanceState(saved)
        first.pause().stop().destroy()

        val restored = Robolectric.buildActivity(MainActivity::class.java, launch).setup(saved)
        assertEquals("", restored.get().pending("targetChat"))
        restored.pause().stop().destroy()

        // Closed with Back, then reopened from Recents: no saved state, the same intent.
        val share = Intent(Intent.ACTION_SEND).setType("text/plain")
        share.putExtra(Intent.EXTRA_TEXT, "Déjà envoyé")
        for (used in listOf(launch, share)) {
            val history = Intent(used).addFlags(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY)
            val reopened = Robolectric.buildActivity(MainActivity::class.java, history).setup()
            assertEquals("", reopened.get().pending("targetChat"))
            assertNull(reopened.get().pending("shared"))
            reopened.pause().stop().destroy()
        }
    }

    @Test
    fun `consumed notification targets stay cleared on restore but a fresh tap still works`() {
        val chat = "11111111-1111-4111-8111-111111111111"
        val openChat = Intent("build.cairn.app.OPEN_CHAT").putExtra("chat", chat)
        val openInstallation = Intent("build.cairn.app.OPEN_INSTALLATION")
        for ((launch, target) in listOf(openChat to chat, openInstallation to "@installation")) {
            val first = Robolectric.buildActivity(MainActivity::class.java, launch).setup()
            assertEquals(target, first.get().pending("targetChat"))
            first.get().state<String>("targetChat").value = ""
            val saved = Bundle()
            first.saveInstanceState(saved)
            first.pause().stop().destroy()

            val restored = Robolectric.buildActivity(MainActivity::class.java, launch).setup(saved)
            assertEquals("", restored.get().pending("targetChat"))
            restored.newIntent(Intent(launch))
            assertEquals(target, restored.get().pending("targetChat"))
            restored.pause().stop().destroy()

            val history = Intent(launch).addFlags(Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY)
            val reopened = Robolectric.buildActivity(MainActivity::class.java, history).setup()
            assertEquals("", reopened.get().pending("targetChat"))
            reopened.pause().stop().destroy()
        }
    }

    @Test
    fun `a request still waiting survives a recreation`() {
        val launch =
            newChatIntent(
                ApplicationProvider.getApplicationContext<Application>(),
                "shortcut",
                "https://cairn.example/one",
                "account",
                "11111111-1111-4111-8111-111111111111",
            )
        val first = Robolectric.buildActivity(MainActivity::class.java, launch).setup()
        val target = first.get().pending<String>("targetChat")
        assertEquals("@new/shortcut/11111111-1111-4111-8111-111111111111", target)
        val saved = Bundle()
        first.saveInstanceState(saved)
        first.pause().stop().destroy()

        val restored = Robolectric.buildActivity(MainActivity::class.java, launch).setup(saved)
        assertEquals(target, restored.get().pending("targetChat"))
        assertEquals("https://cairn.example/one", restored.get().pending("targetCacheScope"))
        assertEquals("account", restored.get().pending("targetAccount"))
        restored.pause().stop().destroy()
    }

    private fun MainActivity.pendingShare(): String = pending("sharedUrl")

    private fun <T> MainActivity.pending(name: String): T = state<T>(name).value

    @Suppress("UNCHECKED_CAST")
    private fun <T> MainActivity.state(name: String) =
        MainActivity::class
            .java
            .getDeclaredField("$name\$delegate")
            .apply { isAccessible = true }
            .get(this) as MutableState<T>
}
