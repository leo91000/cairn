package build.cairn.app.system

import android.appwidget.AppWidgetManager
import android.content.Context
import android.view.View
import android.widget.TextView
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.test.core.app.ApplicationProvider
import build.cairn.app.R
import build.cairn.app.data.AccessPolicy
import build.cairn.app.data.Agent
import build.cairn.app.data.Chat
import build.cairn.app.data.NEW_CHAT_ACTION
import build.cairn.app.data.Workspace
import build.cairn.app.ui.shortcutAgents
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class LauncherTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()

    private fun id(name: String) = java.util.UUID.nameUUIDFromBytes(name.toByteArray()).toString()

    private val agents =
        listOf("a", "b", "c", "d").map {
            Agent(
                id = id(it),
                name = "Agent $it",
                revision = "r",
                createdAt = 0,
                exclusiveNodes = emptyList(),
                plugins = emptyList(),
                access =
                    AccessPolicy(
                        mcpTools = build.cairn.contracts.McpTools(emptyMap()),
                        projects = null,
                        skills = null,
                        mcps = null,
                    ),
            )
        }

    private fun shortcuts() =
        ShortcutManagerCompat.getDynamicShortcuts(context).sortedBy { it.rank }

    @Test
    fun `the icon proposes a new conversation then the latest agents, until sign-out`() {
        publishShortcuts(context, "https://cairn.example/one", "account", agents)
        assertEquals(
            listOf("Nouvelle conversation", "Agent a", "Agent b", "Agent c"),
            shortcuts().map { it.shortLabel.toString() },
        )
        val intent = shortcuts()[1].intent
        assertEquals(id("a"), intent.getStringExtra("agent"))
        assertEquals("https://cairn.example/one", intent.getStringExtra("origin"))
        assertEquals("account", intent.getStringExtra("account"))

        // Another installation replaces them.
        publishShortcuts(context, "https://cairn.example/two", "account", agents.drop(3))
        assertEquals(
            listOf("Nouvelle conversation", "Agent d"),
            shortcuts().map { it.shortLabel.toString() },
        )
        clearShortcuts(context)
        assertTrue(shortcuts().isEmpty())
    }

    // Robolectric lists pinned shortcuts only through the calls that precede Android 11, and
    // does not say which are disabled.
    @Test
    @Config(sdk = [29])
    fun `a pinned agent loses its name with the session and finds it again`() {
        val scope = "https://cairn.example/one"
        fun pinned() =
            ShortcutManagerCompat.getShortcuts(context, ShortcutManagerCompat.FLAG_MATCH_PINNED)
                .single()
        shadowOf(context.getSystemService(android.content.pm.ShortcutManager::class.java))
            .setIsRequestPinShortcutSupported(true)
        publishShortcuts(context, scope, "account", agents)
        ShortcutManagerCompat.requestPinShortcut(context, shortcuts()[1], null)
        assertEquals("Agent a", pinned().shortLabel)

        clearShortcuts(context)
        assertEquals("Agent", pinned().shortLabel)
        assertEquals("", pinned().intent.getStringExtra("agent"))

        // Signed in on another installation: it leads to its agent again, still without a name.
        publishShortcuts(context, "https://cairn.example/two", "account", agents.drop(3))
        assertEquals("Agent", pinned().shortLabel)
        assertEquals(id("a"), pinned().intent.getStringExtra("agent"))
        assertEquals(scope, pinned().intent.getStringExtra("origin"))
        assertEquals("account", pinned().intent.getStringExtra("account"))

        // No longer among the latest agents, but still one the person can use.
        publishShortcuts(context, scope, "account", agents.drop(1), usable = agents)
        assertEquals("Agent a", pinned().shortLabel)
    }

    @Test
    fun `agents come from the person's own conversations`() {
        val state = Workspace(agents = agents, usableAgents = listOf("a", "b", "c").map(::id))
        fun chat(agent: String, at: Long) =
            Chat(id = id("$agent$at"), agentId = id(agent), updatedAt = at)
        assertEquals(
            listOf(id("c"), id("b")),
            shortcutAgents(listOf(chat("b", 1), chat("c", 3), chat("d", 4), chat("c", 2)), state)
                .map { it.id },
        )
        assertEquals(1, shortcutAgents(emptyList(), state).size)
        assertEquals(emptyList<Agent>(), shortcutAgents(emptyList(), Workspace()))
    }

    @Test
    fun `the widget opens a new conversation`() {
        val widgets = shadowOf(AppWidgetManager.getInstance(context))
        val id = widgets.createWidget(AskWidget::class.java, R.layout.widget_ask)
        val view = widgets.getViewFor(id)
        val texts = ArrayList<View>()
        view.findViewsWithText(texts, "Demander à Cairn", View.FIND_VIEWS_WITH_TEXT)
        assertTrue(texts.single() is TextView)
        view.findViewById<View>(R.id.widget_ask).performClick()
        val opened = shadowOf(context as android.app.Application).nextStartedActivity
        assertEquals(NEW_CHAT_ACTION, opened.action)
        assertEquals("widget", opened.getStringExtra("source"))
    }
}
