package build.cairn.app.system

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import androidx.compose.ui.graphics.toArgb
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.createBitmap
import androidx.core.graphics.drawable.IconCompat
import androidx.core.net.toUri
import build.cairn.app.MainActivity
import build.cairn.app.R
import build.cairn.app.data.Agent
import build.cairn.app.data.NEW_CHAT_ACTION
import build.cairn.app.data.segment
import build.cairn.app.ui.identityColor
import build.cairn.app.ui.initial

/** Where a new conversation was asked for outside the app. */
internal const val ENTRY_SOURCE = "source"

internal fun newChatIntent(
    context: Context,
    source: String,
    scope: String = "",
    account: String = "",
    agent: String = "",
) =
    Intent(context, MainActivity::class.java)
        .setAction(NEW_CHAT_ACTION)
        // The address tells one agent's shortcut from another's.
        .setData(
            "cairn-manager://new/${segment(agent)}?origin=${segment(scope)}&account=${segment(account)}"
                .toUri()
        )
        .putExtra("agent", agent)
        .putExtra("origin", scope)
        .putExtra("account", account)
        .putExtra(ENTRY_SOURCE, source)
        .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)

/** The app icon's long-press menu: a new conversation, then the agents last talked to. */
internal fun publishShortcuts(
    context: Context,
    scope: String,
    account: String,
    agents: List<Agent>,
    portraits: Map<String, Bitmap> = emptyMap(),
    usable: List<Agent> = agents,
) {
    val create =
        ShortcutInfoCompat.Builder(context, "new")
            .setShortLabel("Nouvelle conversation")
            .setIcon(IconCompat.createWithResource(context, R.mipmap.ic_cairn))
            .setIntent(newChatIntent(context, "shortcut"))
            .setRank(0)
            .build()
    // Launchers show about four entries; the platform itself accepts more.
    val room = ShortcutManagerCompat.getMaxShortcutCountPerActivity(context) - 1
    val named =
        agents.take(minOf(3, room)).mapIndexed { index, agent ->
            agentShortcut(context, scope, account, agent, portraits[agent.id])
                .setRank(index + 1)
                .build()
        }
    // The launcher may refuse updates from the background: the next opening publishes them.
    ShortcutManagerCompat.setDynamicShortcuts(context, listOf(create) + named)

    // Shortcuts pinned to the home screen come back with the session that made them.
    val names = named.associateBy { it.id }
    val pins =
        pinnedAgents(context)
            .filter { !it.isEnabled || it.shortLabel == FORGOTTEN_AGENT }
            .mapNotNull { pin ->
                names[pin.id]
                    ?: usable
                        .find { pin.id == shortcutId(scope, it.id) }
                        ?.let { agentShortcut(context, scope, account, it).build() }
                    ?: pin.takeIf { it.intent.getStringExtra("agent").isNullOrEmpty() }
                        ?.let { unnamedShortcut(context, it.id, account).build() }
            }
    if (pins.isNotEmpty()) {
        ShortcutManagerCompat.enableShortcuts(context, pins)
        ShortcutManagerCompat.updateShortcuts(context, pins)
    }
}

/** What a pinned agent is called while no session gives its name. */
private const val FORGOTTEN_AGENT = "Agent"

private fun shortcutId(scope: String, agent: String) = "agent:$scope:$agent"

private fun agentShortcut(
    context: Context,
    scope: String,
    account: String,
    agent: Agent,
    portrait: Bitmap? = null,
) =
    ShortcutInfoCompat.Builder(context, shortcutId(scope, agent.id))
        .setShortLabel(agent.name.ifBlank { "Agent" })
        .setLongLabel("Demander à ${agent.name.ifBlank { "l’agent" }}")
        .setIcon(
            IconCompat.createWithAdaptiveBitmap(
                portrait?.let(::portraitIcon)
                    ?: initialIcon(agent.name, identityColor(agent.id).toArgb())
            )
        )
        .setIntent(newChatIntent(context, "shortcut", scope, account, agent.id))

/**
 * A pinned agent whose name this session has not read: one of another installation, or one the
 * account may no longer use. Its opening checks the access and names it, or says it is gone.
 */
private fun unnamedShortcut(context: Context, id: String, account: String) =
    ShortcutInfoCompat.Builder(context, id)
        .setShortLabel(FORGOTTEN_AGENT)
        .setLongLabel(FORGOTTEN_AGENT)
        .setIcon(IconCompat.createWithResource(context, R.mipmap.ic_cairn))
        .setIntent(
            newChatIntent(
                context,
                "shortcut",
                id.removePrefix("agent:").substringBeforeLast(':'),
                account,
                id.substringAfterLast(':'),
            )
        )

private fun pinnedAgents(context: Context) =
    ShortcutManagerCompat.getShortcuts(context, ShortcutManagerCompat.FLAG_MATCH_PINNED).filter {
        it.id.startsWith("agent:")
    }

/** Agents' names leave the launcher with the session. The app cannot remove a pinned one. */
internal fun clearShortcuts(context: Context) {
    ShortcutManagerCompat.removeAllDynamicShortcuts(context)
    val pins = pinnedAgents(context).filter { it.isEnabled }
    if (pins.isEmpty()) return
    ShortcutManagerCompat.updateShortcuts(
        context,
        pins.map {
            ShortcutInfoCompat.Builder(context, it.id)
                .setShortLabel(FORGOTTEN_AGENT)
                .setLongLabel(FORGOTTEN_AGENT)
                .setIcon(IconCompat.createWithResource(context, R.mipmap.ic_cairn))
                .setIntent(newChatIntent(context, "shortcut"))
                .build()
        },
    )
    ShortcutManagerCompat.disableShortcuts(
        context,
        pins.map { it.id },
        "Connectez-vous à Cairn pour retrouver cet agent.",
    )
}

private const val ICON_SIZE = 216

private fun initialIcon(name: String, color: Int): Bitmap {
    val bitmap = createBitmap(ICON_SIZE, ICON_SIZE)
    val canvas = Canvas(bitmap)
    canvas.drawColor(color)
    val paint =
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            this.color = Color.WHITE
            textAlign = Paint.Align.CENTER
            textSize = ICON_SIZE * .36f
            isFakeBoldText = true
        }
    val middle = ICON_SIZE / 2f
    canvas.drawText(initial(name), middle, middle - (paint.ascent() + paint.descent()) / 2, paint)
    return bitmap
}

/** The launcher keeps only the middle two thirds of an adaptive icon. */
private fun portraitIcon(portrait: Bitmap): Bitmap {
    val bitmap = createBitmap(ICON_SIZE, ICON_SIZE)
    val canvas = Canvas(bitmap)
    canvas.drawColor(Color.WHITE)
    val margin = ICON_SIZE / 6f
    canvas.drawBitmap(
        portrait,
        null,
        RectF(margin, margin, ICON_SIZE - margin, ICON_SIZE - margin),
        Paint(Paint.FILTER_BITMAP_FLAG),
    )
    return bitmap
}
