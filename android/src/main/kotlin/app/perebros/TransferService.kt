package app.perebros

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import java.util.concurrent.Executors

internal const val TRANSFER_CHANNEL = "transfers"
private const val NOTIFICATION = 1
private const val PAUSE = "pause"
private const val USE_DIRECT = "use-direct"
private const val USE_LAN = "use-lan"

@Suppress("DEPRECATION")
fun Intent.uriList(key: String): ArrayList<Uri>? = getParcelableArrayListExtra<Uri>(key)
    ?.filterIsInstanceTo(ArrayList<Uri>())

class TransferService : Service() {
    data class Status(
        val text: String = "",
        val running: Boolean = false,
        val decision: Boolean = false,
        val done: Long = 0,
        val size: Long = -1,
        val metrics: CopyMetrics? = null,
        val listening: Boolean = false
    )

    companion object {
        private val observer = mutableSetOf<(Status) -> Unit>()
        private val main = Handler(Looper.getMainLooper())
        @Volatile var status = Status()
            private set
        @Volatile private var active: TransferService? = null
        private var listener: TransferService? = null
        private var starting = false

        internal fun submit(context: Context, intent: Intent): Boolean {
            if (starting || status.running) return false
            starting = true
            try {
                context.startForegroundService(intent)
            } catch (error: Exception) {
                starting = false
                throw error
            }
            return true
        }

        internal fun receive(context: Context, pin: String, file: RemoteFile) {
            if (starting || status.running) return
            val intent = context.transferIntent(pin).putExtra("automatic", true).putDownload(file)
            listener?.startTransfer(intent) ?: runCatching { submit(context, intent) }
        }

        fun observe(callback: (Status) -> Unit) {
            observer.add(callback)
            callback(status)
        }

        fun unobserve(callback: (Status) -> Unit) { observer.remove(callback) }
        fun choose(direct: Boolean) { active?.control?.choose(direct) }
        fun pause() { active?.control?.pause() }
    }

    private val worker = Executors.newSingleThreadExecutor()
    private var control = TransferControl(::dispatch)
    private lateinit var notifications: NotificationManager

    override fun onCreate() {
        super.onCreate()
        notifications = getSystemService(NotificationManager::class.java)
        notifications.createNotificationChannel(NotificationChannel(TRANSFER_CHANNEL, "File transfers", NotificationManager.IMPORTANCE_LOW))
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            PAUSE -> control.pause()
            USE_DIRECT -> choose(true)
            USE_LAN -> choose(false)
            LISTEN -> startListening()
            STOP_LISTENING -> stopListening()
            else -> {
                starting = false
                if (intent != null && active == null) startTransfer(intent)
            }
        }
        return START_NOT_STICKY
    }

    private fun startListening() {
        listener = this
        startForeground(NOTIFICATION, notification(status.copy(listening = true)))
        Lan.hold(applicationContext, this)
        InboxWatcher.background(this, true)
        dispatch(status)
    }

    private fun stopListening() {
        if (detachListener()) dispatch(status)
        if (active == null && !starting) stopForegroundSession()
    }

    private fun detachListener(): Boolean {
        if (listener !== this) return false
        listener = null
        InboxWatcher.background(this, false)
        return true
    }

    private fun startTransfer(intent: Intent) {
        val pin = intent.getStringExtra("pin")
        if (pin == null || !validPin(pin)) {
            if (listener !== this) stopForegroundSession()
            return
        }
        val mode = intent.getStringExtra("mode") ?: LAN
        val operation = TransferControl(::dispatch)
        control = operation
        active = this
        val progress = Status("Preparing transfer…", running = true, listening = listener === this)
        startForeground(NOTIFICATION, notification(progress))
        dispatch(progress)
        Lan.hold(applicationContext, this)
        worker.execute {
            val result = runTransfer(this, pin, mode, intent, operation)
            main.post { finishTransfer(result) }
        }
    }

    private fun finishTransfer(result: String) {
        if (active !== this) return
        active = null
        dispatch(Status(result))
        if (listener !== this) stopForegroundSession()
    }

    private fun stopForegroundSession() {
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun dispatch(value: Status) {
        if (Looper.myLooper() != main.looper) {
            main.post { dispatch(value) }
            return
        }
        if (value.running && active !== this) return
        val listening = listener === this
        val current = if (value.listening == listening) value else value.copy(listening = listening)
        status = current
        if (current.running || current.listening) notifications.notify(NOTIFICATION, notification(current))
        observer.toList().forEach { it(current) }
    }

    private fun notification(value: Status): Notification {
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val text = if (!value.running && value.listening) "Listening for items from paired Macs"
            else value.text + (value.metrics?.let { " · ${it.label()}" } ?: "")
        val builder = Notification.Builder(this, TRANSFER_CHANNEL)
            .setSmallIcon(android.R.drawable.ic_menu_share)
            .setContentTitle("Perebros")
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setContentIntent(open)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
        if (value.running) builder.setProgress(100, percent(value.done, value.size), value.size < 0)
        if (value.listening) builder.addAction(action(4, STOP_LISTENING, "Stop listening"))
        if (value.decision) {
            builder.addAction(action(1, USE_DIRECT, "Use Direct"))
            builder.addAction(action(2, USE_LAN, "Use LAN"))
        } else if (value.running) {
            builder.addAction(action(3, PAUSE, "Pause"))
        }
        return builder.build()
    }

    private fun action(id: Int, command: String, label: String): Notification.Action {
        val icon = android.graphics.drawable.Icon.createWithResource(this, android.R.drawable.ic_menu_send)
        val intent = Intent(this, TransferService::class.java).setAction(command)
        val pending = PendingIntent.getService(this, id, intent, PendingIntent.FLAG_IMMUTABLE)
        return Notification.Action.Builder(icon, label, pending).build()
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        control.pause()
        stopSelf()
    }

    override fun onDestroy() {
        control.pause()
        Lan.release(this)
        worker.shutdownNow()
        val wasListening = detachListener()
        if (active === this) {
            active = null
            dispatch(Status("Transfer paused. Open Perebros to resume."))
        } else if (wasListening) {
            dispatch(status)
        }
        super.onDestroy()
    }
}

fun percent(done: Long, size: Long) = if (size <= 0L) 0 else (done.toDouble() * 100 / size).toInt().coerceIn(0, 100)
