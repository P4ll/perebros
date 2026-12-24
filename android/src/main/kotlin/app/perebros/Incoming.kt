package app.perebros

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.util.concurrent.Executors

internal const val OPEN_INBOX = "app.perebros.OPEN_INBOX"
internal const val LISTEN = "app.perebros.LISTEN"
internal const val STOP_LISTENING = "app.perebros.STOP_LISTENING"

internal class IncomingSettings(context: Context) {
    private val prefs = context.getSharedPreferences("incoming", Context.MODE_PRIVATE)

    fun autoReceive(pin: String) = prefs.getBoolean("auto:$pin", false)
    fun autoReceive(pin: String, enabled: Boolean) { prefs.edit().putBoolean("auto:$pin", enabled).apply() }
    fun notified(pin: String, key: String) = prefs.contains("notice:$pin:$key")
    fun markNotified(pin: String, keys: List<String>) {
        val edit = prefs.edit()
        keys.forEach { edit.putBoolean("notice:$pin:$it", true) }
        edit.apply()
    }
}

internal fun nextAutoReceive(files: List<RemoteFile>, pending: Set<String>, saved: (String) -> Boolean): RemoteFile? =
    files.firstOrNull {
        it.target != null && it.id !in pending && !saved(it.id) && runCatching { safeName(it.name) }.isSuccess
    }

internal fun contactState(peer: Peer): Pair<Endpoint, MacState> {
    val client = PinnedMac(peer.pin)
    return Lan.contact(peer) { it to client.state(it, peer.token, Build.MODEL) }
}

// One poller for the UI and the optional foreground listening session. All registration and delivery decisions run on main.
internal object InboxWatcher {
    private const val CHANNEL = "addressed-inbox"
    private const val NOTIFICATION = 2
    private const val POLL_INTERVAL = 7_000L
    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor()
    private var context: Context? = null
    private val foreground = mutableMapOf<Context, (Peer, MacState) -> Unit>()
    private var background = false
    private var polling = false
    private val tick = Runnable { poll() }

    fun foreground(context: Context, callback: ((Peer, MacState) -> Unit)?) {
        if (callback == null) foreground.remove(context) else foreground[context] = callback
        update(context)
    }

    fun background(context: Context, enabled: Boolean) {
        background = enabled
        update(context)
    }

    private fun update(context: Context) {
        this.context = context.applicationContext.takeIf { foreground.isNotEmpty() || background }
        refreshSoon()
    }

    fun refreshSoon() {
        main.removeCallbacks(tick)
        if (context != null && !polling) main.post(tick)
    }

    private fun poll() {
        val app = context ?: return
        if (TransferService.status.running) {
            main.postDelayed(tick, POLL_INTERVAL)
            return
        }
        polling = true
        worker.execute {
            try {
                pollPeers(app)
            } finally {
                main.post {
                    polling = false
                    if (context != null) main.postDelayed(tick, POLL_INTERVAL)
                }
            }
        }
    }

    private fun pollPeers(app: Context) {
        val pairings = Pairings(app)
        for (peer in pairings.all()) {
            if (TransferService.status.running) break
            val (updated, state) = runCatching { pairings.refreshState(peer) }.getOrNull() ?: continue
            main.post { if (context != null) deliver(app, updated, state) }
        }
    }

    private fun deliver(app: Context, peer: Peer, state: MacState) {
        if (runCatching { Pairings(app).get(peer.pin)?.token }.getOrNull() != peer.token) return
        foreground.values.toList().forEach { it(peer, state) }
        val incoming = IncomingSettings(app)
        val history = TransferHistory(app)
        fun saved(id: String) = history.saved(peer.pin, id)
        notify(app, peer.pin, incoming, state, ::saved)
        if (TransferService.status.running || !incoming.autoReceive(peer.pin)) return
        val pending = runCatching {
            Jobs(app).read().mapNotNullTo(mutableSetOf()) { if (it.pin == peer.pin) it.remoteId else null }
        }.getOrNull() ?: return
        nextAutoReceive(state.files, pending, ::saved)?.let { TransferService.receive(app, peer.pin, it) }
    }

    private fun notify(app: Context, pin: String, settings: IncomingSettings, state: MacState, saved: (String) -> Boolean) {
        if (Build.VERSION.SDK_INT >= 33 && app.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED) return
        val manager = app.getSystemService(NotificationManager::class.java)
        if (!manager.areNotificationsEnabled()) return
        val keys = buildSet {
            for (file in state.files) if (file.target != null && !saved(file.id)) add("file:${file.id}")
            for (message in state.messages) if (message.target != null) add("text:${message.id}")
        }
        if (keys.isEmpty()) {
            manager.cancel(pin, NOTIFICATION)
            return
        }
        val fresh = keys.filterNot { settings.notified(pin, it) }
        if (fresh.isEmpty()) return
        manager.createNotificationChannel(NotificationChannel(CHANNEL, "Incoming from paired Macs", NotificationManager.IMPORTANCE_DEFAULT))
        if (manager.getNotificationChannel(CHANNEL)?.importance == NotificationManager.IMPORTANCE_NONE) return
        manager.notify(pin, NOTIFICATION, notification(app, pin, fresh.size))
        settings.markNotified(pin, fresh)
    }

    private fun notification(app: Context, pin: String, count: Int): Notification {
        val open = PendingIntent.getActivity(app, 0, Intent(app, MainActivity::class.java).setAction(OPEN_INBOX)
            .setData(android.net.Uri.fromParts("perebros-inbox", pin, null))
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP), PendingIntent.FLAG_IMMUTABLE)
        val description = if (count == 1) "A paired Mac sent you an item." else "A paired Mac sent you $count items."
        return Notification.Builder(app, CHANNEL)
            .setSmallIcon(android.R.drawable.ic_menu_share).setContentTitle("Perebros incoming")
            .setContentText(description).setContentIntent(open).setAutoCancel(true)
            .setVisibility(Notification.VISIBILITY_PRIVATE).build()
    }
}
