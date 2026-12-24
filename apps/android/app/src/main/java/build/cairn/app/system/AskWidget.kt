package build.cairn.app.system

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.Context
import android.widget.RemoteViews
import build.cairn.app.R

/** "Demander à Cairn" on the home screen: one tap opens a new conversation, ready to type. */
class AskWidget : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        val open =
            PendingIntent.getActivity(
                context,
                0,
                newChatIntent(context, "widget"),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        val views = RemoteViews(context.packageName, R.layout.widget_ask)
        views.setOnClickPendingIntent(R.id.widget_ask, open)
        manager.updateAppWidget(ids, views)
    }
}
