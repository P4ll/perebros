package app.perebros

import android.app.Activity
import android.app.KeyguardManager
import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import android.widget.RemoteViews
import android.widget.ScrollView
import android.widget.Toast

private const val COPY = "app.perebros.COPY_FROM_MAC"
private const val WIDGET_ID = AppWidgetManager.EXTRA_APPWIDGET_ID
private fun Context.widgets() = getSharedPreferences("clipboard-widgets", Context.MODE_PRIVATE)
private fun Context.notice(message: Int) = Toast.makeText(this, message, Toast.LENGTH_LONG).show()

internal fun Context.copyPrivateText(label: String, text: String) {
    val clip = ClipData.newPlainText(label, text)
    clip.description.extras = PersistableBundle().apply { putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true) }
    getSystemService(ClipboardManager::class.java).setPrimaryClip(clip)
}

private fun render(context: Context, id: Int) {
    val intent = Intent(context, ClipboardWidget::class.java).setAction(COPY).putExtra(WIDGET_ID, id)
    val tap = PendingIntent.getBroadcast(context, id, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    val views = RemoteViews(context.packageName, R.layout.clipboard_widget)
    views.setOnClickPendingIntent(R.id.copy_from_mac, tap)
    AppWidgetManager.getInstance(context).updateAppWidget(id, views)
}

class ClipboardWidgetSetup : Activity() {
    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val id = intent.getIntExtra(WIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID)
        val result = Intent().putExtra(WIDGET_ID, id)
        setResult(RESULT_CANCELED, result)
        val info = AppWidgetManager.getInstance(this).getAppWidgetInfo(id)
        if (info?.provider != ComponentName(this, ClipboardWidget::class.java)) return finish()
        val peers = Pairings(this).all()
        if (peers.isEmpty()) {
            notice(R.string.widget_pair)
            return finish()
        }
        val column = settingsColumn()
        column.caption(getString(R.string.widget_name), 21f, heading = true)
        column.caption(getString(R.string.widget_setup))
        for (peer in peers) {
            column.button(peer.displayAddress()) {
                widgets().edit().putString(id.toString(), peer.pin).apply()
                render(this, id)
                setResult(RESULT_OK, result)
                finish()
            }
        }
        setContentView(ScrollView(this).apply { addView(column) })
    }
}

class ClipboardWidget : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        ids.forEach { render(context, it) }
    }

    override fun onDeleted(context: Context, ids: IntArray) {
        val edit = context.widgets().edit()
        ids.forEach { edit.remove(it.toString()) }
        edit.apply()
    }

    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != COPY) return super.onReceive(context, intent)
        val app = context.applicationContext
        if (WidgetCopy.pending != null || app.isLocked()) return
        val key = intent.getIntExtra(WIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID).toString()
        val pin = app.widgets().getString(key, null) ?: return app.notice(R.string.widget_pair)
        WidgetCopy(app, key, pin, goAsync()).start()
    }
}

private fun Context.isLocked() = getSystemService(KeyguardManager::class.java).isDeviceLocked

private class WidgetCopy(
    private val app: Context,
    private val key: String,
    private val pin: String,
    private val result: BroadcastReceiver.PendingResult
) {
    companion object {
        // All widgets write the same clipboard. Only the main thread changes ownership.
        private val main = Handler(Looper.getMainLooper())
        var pending: WidgetCopy? = null
            private set
    }

    private val timeout = Runnable { finish { app.notice(R.string.widget_offline) } }

    fun start() {
        pending = this
        Lan.hold(app, result)
        main.postDelayed(timeout, 8_000)
        Thread(::fetch, "Perebros clipboard").start()
    }

    private fun fetch() {
        val pairings = Pairings(app)
        val response = runCatching { pairings.fetchClipboard(pin) }
        main.post { finish { deliver(pairings, response) } }
    }

    private fun finish(deliver: () -> Unit) {
        // A timed-out request must not write the clipboard or finish a newer tap.
        if (pending !== this) return
        main.removeCallbacks(timeout)
        try {
            deliver()
        } catch (_: SecurityException) {
            app.notice(R.string.widget_unavailable)
        } finally {
            pending = null
            Lan.release(result)
            result.finish()
        }
    }

    private fun deliver(pairings: Pairings, response: Result<Pair<Peer, String>>) {
        if (app.isLocked() || app.widgets().getString(key, null) != pin) return
        val (peer, text) = response.getOrElse { return app.notice(widgetError(it)) }
        if (pairings.find(pin)?.token != peer.token) return app.notice(R.string.widget_pair)
        app.copyPrivateText(app.getString(R.string.widget_name), text)
        if (Build.VERSION.SDK_INT < 33) app.notice(R.string.widget_copied)
    }
}

private fun Pairings.fetchClipboard(pin: String): Pair<Peer, String> {
    val peer = find(pin) ?: throw HttpError(401)
    val mac = PinnedMac(pin)
    val (address, text) = Lan.contact(peer, awaitDiscovery = true) { it to mac.clipboard(it, peer.token) }
    remember(peer, address)
    return peer to text
}

private fun widgetError(error: Throwable) = when ((error as? HttpError)?.status) {
    401 -> R.string.widget_pair
    403 -> R.string.widget_denied
    404 -> R.string.widget_update
    422 -> R.string.widget_unavailable
    else -> R.string.widget_offline
}
