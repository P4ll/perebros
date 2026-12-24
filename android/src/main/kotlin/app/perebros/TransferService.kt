package app.perebros

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import java.util.concurrent.Executors

private const val CHANNEL = "transfers"
private const val NOTIFICATION = 1
private const val PAUSE = "pause"
private const val USE_DIRECT = "use-direct"
private const val USE_LAN = "use-lan"

@Suppress("DEPRECATION")
fun Intent.uriList(key: String): ArrayList<Uri>? = getParcelableArrayListExtra<Uri>(key)
    ?.filterIsInstance<Uri>()?.let(::ArrayList)

class TransferService : Service() {
    data class Status(
        val text: String = "",
        val running: Boolean = false,
        val decision: Boolean = false,
        val done: Long = 0,
        val size: Long = -1,
        val metrics: CopyMetrics? = null
    )

    companion object {
        private val observer = mutableSetOf<(Status) -> Unit>()
        private val main = Handler(Looper.getMainLooper())
        @Volatile var status = Status()
            private set
        @Volatile private var active: TransferService? = null

        fun observe(callback: (Status) -> Unit) {
            observer.add(callback)
            callback(status)
        }

        fun unobserve(callback: (Status) -> Unit) { observer.remove(callback) }
        fun choose(direct: Boolean) { active?.control?.choose(direct) }
        fun pause() { active?.control?.pause() }
    }

    private val worker = Executors.newSingleThreadExecutor()
    private val control = TransferControl(::dispatch)
    private lateinit var notifications: NotificationManager

    override fun onCreate() {
        super.onCreate()
        notifications = getSystemService(NotificationManager::class.java)
        notifications.createNotificationChannel(NotificationChannel(CHANNEL, "File transfers", NotificationManager.IMPORTANCE_LOW))
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            PAUSE -> control.pause()
            USE_DIRECT -> choose(true)
            USE_LAN -> choose(false)
            else -> if (intent != null && active == null) startTransfer(intent)
        }
        return START_NOT_STICKY
    }

    private fun startTransfer(intent: Intent) {
        val pin = intent.getStringExtra("pin")
        if (pin == null || !validPin(pin)) {
            stopSelf()
            return
        }
        val mode = intent.getStringExtra("mode") ?: LAN
        active = this
        val starting = Status("Preparing transfer…", running = true)
        startForeground(NOTIFICATION, notification(starting))
        dispatch(starting)
        Lan.hold(applicationContext, this)
        worker.execute {
            val result = runTransfer(this, pin, mode, intent, control)
            main.post { finishTransfer(result) }
        }
    }

    private fun finishTransfer(result: String) {
        if (active !== this) return
        active = null
        stopForeground(STOP_FOREGROUND_REMOVE)
        dispatch(Status(result))
        stopSelf()
    }

    private fun dispatch(value: Status) {
        val render = {
            if (active === this || !value.running) {
                status = value
                if (value.running) notifications.notify(NOTIFICATION, notification(value))
                observer.toList().forEach { it(value) }
            }
        }
        if (Looper.myLooper() == main.looper) render() else main.post(render)
    }

    private fun notification(value: Status): Notification {
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val text = value.text + (value.metrics?.let { " · ${it.label()}" } ?: "")
        val builder = Notification.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.ic_menu_share)
            .setContentTitle("Perebros")
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setContentIntent(open)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setProgress(100, percent(value.done, value.size), value.size < 0)
        if (value.decision) {
            builder.addAction(action(1, USE_DIRECT, "Use Direct"))
            builder.addAction(action(2, USE_LAN, "Use LAN"))
        } else {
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
        if (active === this) {
            active = null
            dispatch(Status("Transfer paused. Open Perebros to resume."))
        }
        super.onDestroy()
    }
}

fun percent(done: Long, size: Long) = if (size <= 0L) 0 else (done.toDouble() * 100 / size).toInt().coerceIn(0, 100)
