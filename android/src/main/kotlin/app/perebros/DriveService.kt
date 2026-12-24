package app.perebros

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.SharedPreferences
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.provider.DocumentsContract
import java.util.concurrent.Executors

class DriveService : Service() {
    internal class Status(val pin: String? = null, val active: Boolean = false, val message: String = "", val url: String? = null)

    companion object {
        private const val CHANNEL = "wireless-drive"
        private const val NOTIFICATION = 16408
        private const val STOP = "app.perebros.STOP_DRIVE"
        private val observers = mutableSetOf<() -> Unit>()
        internal var status = Status()
            private set

        internal fun observe(observer: () -> Unit) { observers.add(observer); observer() }
        internal fun unobserve(observer: () -> Unit) { observers.remove(observer) }

        private fun publish(value: Status) {
            status = value
            observers.toList().forEach { it() }
        }
    }

    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor()
    private lateinit var notifications: NotificationManager
    private var tunnel: DriveTunnel? = null
    private var pairingPreferences: SharedPreferences? = null
    private val pairingChanged = SharedPreferences.OnSharedPreferenceChangeListener { _, key ->
        val pin = status.pin
        if (pin != null && (key == null || key == pin) && Pairings(this).find(pin) == null) end("The Mac pairing was removed.")
    }

    override fun onCreate() {
        super.onCreate()
        notifications = getSystemService(NotificationManager::class.java)
        notifications.createNotificationChannel(NotificationChannel(CHANNEL, "Wireless flash drive", NotificationManager.IMPORTANCE_LOW))
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == STOP) { end("Sharing stopped."); return START_NOT_STICKY }
        if (tunnel != null) return START_NOT_STICKY
        val pin = intent?.getStringExtra("pin")
        val tree = intent?.data
        val writable = intent?.getBooleanExtra("writable", false) == true
        val starting = Status(pin, true, "Connecting to the paired Mac…")
        startForeground(NOTIFICATION, notification(starting, writable))
        if (pin == null || !validPin(pin) || tree == null || tree.scheme != "content" || !DocumentsContract.isTreeUri(tree)) {
            end("Choose a folder and paired Mac.")
            return START_NOT_STICKY
        }
        if (!notifications.areNotificationsEnabled() || notifications.getNotificationChannel(CHANNEL)?.importance == NotificationManager.IMPORTANCE_NONE) {
            publish(Status(pin, message = "Enable the Wireless flash drive notification before sharing."))
            end("")
            return START_NOT_STICKY
        }
        val connection = DriveTunnel(pin)
        tunnel = connection
        publish(starting)
        Lan.hold(applicationContext, this)
        // Forgetting the pairing stops the open reverse stream as well as future sessions.
        pairingPreferences = getSharedPreferences("pairings", MODE_PRIVATE).also {
            it.registerOnSharedPreferenceChangeListener(pairingChanged)
        }
        worker.execute {
            val message = connection.use { share(it, pin, tree, writable) }
            main.post { if (tunnel === connection) end(message) }
        }
        return START_NOT_STICKY
    }

    private fun share(connection: DriveTunnel, pin: String, tree: Uri, writable: Boolean): String = try {
        val peer = Pairings(this).find(pin) ?: throw ProtocolError("That Mac is no longer paired.")
        val documents = DriveDocuments(this, tree, writable, connection::requireActive)
        documents.check()
        connection.serve(peer, writable, ready = { url ->
            main.post {
                if (tunnel !== connection) return@post
                val message = if (writable) "Sharing with writes enabled." else "Sharing read only."
                val sharing = Status(pin, true, message, url)
                notifications.notify(NOTIFICATION, notification(sharing, writable))
                publish(sharing)
            }
        }, operation = documents::perform)
        "The Mac closed the drive connection."
    } catch (error: ProtocolError) { error.detail }
    catch (_: SecurityException) { "The folder is no longer available. Choose it again." }
    catch (_: DriveFailure) { "The folder is unavailable. Choose another folder." }
    catch (error: HttpError) {
        if (error.status == 401) "This Mac no longer trusts this pairing." else "The Mac did not accept drive sharing."
    }
    catch (_: Exception) { "The drive connection ended. Keep the paired Mac reachable and try again." }

    private fun notification(value: Status, writable: Boolean): Notification {
        val immutable = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val open = PendingIntent.getActivity(this, 1, Intent(this, DriveActivity::class.java).putExtra("pin", value.pin), immutable)
        val stop = PendingIntent.getService(this, 2, Intent(this, DriveService::class.java).setAction(STOP), immutable)
        val mode = if (writable) "New files and folders" else "Read only"
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(android.R.drawable.ic_menu_share)
            .setContentTitle("Perebros wireless flash drive")
            .setContentText("$mode · ${value.message}")
            .setContentIntent(open)
            .setOnlyAlertOnce(true)
            .setOngoing(true)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .addAction(Notification.Action.Builder(Icon.createWithResource(this, android.R.drawable.ic_menu_close_clear_cancel), "Stop sharing", stop).build())
            .build()
    }

    private fun end(message: String) {
        if (tunnel != null) {
            tunnel?.close()
            tunnel = null
            publish(Status(status.pin, message = message))
        }
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onTimeout(startId: Int, fgsType: Int) { end("Android ended the drive session.") }

    override fun onDestroy() {
        if (tunnel != null) end("Sharing stopped.")
        pairingPreferences?.unregisterOnSharedPreferenceChangeListener(pairingChanged)
        Lan.release(this)
        worker.shutdownNow()
        super.onDestroy()
    }
}
