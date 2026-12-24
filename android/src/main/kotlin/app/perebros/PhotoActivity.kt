package app.perebros

import android.Manifest.permission
import android.app.Activity
import android.app.AlertDialog
import android.content.ClipData
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.View
import android.window.OnBackInvokedDispatcher
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

@Suppress("DEPRECATION", "OVERRIDE_DEPRECATION")
class PhotoActivity : Activity() {
    private val handler = Handler(Looper.getMainLooper())
    private lateinit var root: FrameLayout
    private lateinit var backup: ScrollView
    private lateinit var settings: PhotoSettings
    private var peer: Peer? = null
    private var scanner: PhotoScanner? = null
    private var resumed = false
    private var enabling = false
    private lateinit var access: TextView
    private lateinit var status: TextView
    private lateinit var enable: Button
    private lateinit var permissions: Button
    private lateinit var start: Button
    private lateinit var periodic: Button
    private lateinit var charging: Button
    private lateinit var stop: Button
    private lateinit var disable: Button
    private var feedback: String? = null
    private val refresh = object : Runnable {
        override fun run() {
            if (scanner == null) update()
            handler.postDelayed(this, 400)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        settings = PhotoSettings(this)
        peer = Pairings(this).find(intent.getStringExtra("pin"))
        enabling = savedInstanceState?.getBoolean("enabling") ?: false
        root = FrameLayout(this).apply { padForSystemBars() }
        backup = backupView()
        root.addView(backup)
        setContentView(root)
        if (Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, ::back)
        }
        update()
        if (peer != null && photoGranted(permission.CAMERA)) {
            savedInstanceState?.getBundle("scanner")?.let(::openScanner)
        }
    }

    override fun onStart() { super.onStart(); handler.post(refresh) }
    override fun onStop() { handler.removeCallbacks(refresh); super.onStop() }

    override fun onResume() {
        super.onResume()
        resumed = true
        scanner?.resume() ?: update()
    }

    override fun onPause() {
        resumed = false
        scanner?.pause()
        super.onPause()
    }

    override fun onDestroy() {
        scanner?.close(discard = isFinishing)
        super.onDestroy()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putBoolean("enabling", enabling)
        scanner?.let { outState.putBundle("scanner", it.saveState()) }
        super.onSaveInstanceState(outState)
    }

    override fun onBackPressed() = back()

    private fun back() { scanner?.back() ?: finish() }

    private fun backupView(): ScrollView {
        val column = settingsColumn()
        column.button("Back", click = ::finish)
        val mac = peer
        if (mac == null) {
            column.caption("This Mac is no longer paired.")
        } else {
            column.caption("Photos and documents", 24f, heading = true)
            column.caption("Paired Mac: ${mac.address.host}")
            column.button("Scan documents", primary = true, click = ::scan)
            backupControls(column, mac)
        }
        return ScrollView(this).apply { addView(column) }
    }

    private fun backupControls(column: LinearLayout, mac: Peer) {
        val pair = mac.photoPair()
        column.caption("Photo and video backup", 20f, heading = true)
        column.caption("Back up only media you allow. Originals, including their metadata, go to the paired Mac over Wi-Fi.")
        access = column.caption("")
        status = column.caption("").apply { accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
        enable = column.button("Enable photo backup", click = ::confirmEnable)
        permissions = column.button("Manage media access") { askMedia(enableBackup = false) }
        start = column.button("Back up now") {
            feedback = null
            PhotoBackup.manual(this, mac)
        }
        periodic = column.button("Enable periodic Wi-Fi backup") {
            val old = settings.options(pair)
            changeOptions(pair, old.copy(periodic = !old.periodic))
        }
        charging = column.button("Require charging for periodic backup") {
            val old = settings.options(pair)
            changeOptions(pair, old.copy(charging = !old.charging))
        }
        stop = column.button("Stop current backup") { PhotoBackup.stop(pair); update() }
        disable = column.button("Disable photo backup") { disableBackup(pair) }
    }

    private fun disableBackup(pair: String) {
        val old = settings.options(pair)
        settings.save(pair, old.copy(enabled = false, periodic = false))
        PhotoBackup.stop(pair)
        feedback = null
        try { PhotoJobService.schedule(this) } catch (error: Exception) { feedback = errorMessage(error) }
        update()
    }

    private fun update() {
        val pair = peer?.photoPair() ?: return
        val mediaAccess = photoAccess()
        val originalAccess = photoGranted(permission.ACCESS_MEDIA_LOCATION)
        val allowed = mediaAccess.allowed && originalAccess
        val options = settings.options(pair)
        val running = PhotoBackup.status(pair)
        access.showText("Media access: ${mediaAccess.label}." + if (originalAccess) "" else " Original media access not allowed.")
        val detail = running ?: settings.status(pair)
        val text = feedback ?: detail ?: if (options.enabled) "Ready to back up." else "Backup is off."
        status.showText(if (!options.enabled && feedback == null && detail != null) "Backup is off. $detail" else text)
        enable.visibility = if (options.enabled) View.GONE else View.VISIBLE
        for (control in listOf(permissions, start, periodic, charging, disable)) {
            control.visibility = if (options.enabled) View.VISIBLE else View.GONE
        }
        stop.visibility = if (options.enabled && running != null) View.VISIBLE else View.GONE
        start.isEnabled = allowed && running == null
        periodic.isEnabled = allowed || options.periodic
        periodic.showText(if (options.periodic) "Turn off periodic backup" else "Enable periodic Wi-Fi backup")
        charging.showText(if (options.charging) "Periodic backup: charging only" else "Periodic backup: charging not required")
    }

    private fun changeOptions(pair: String, options: PhotoOptions) {
        val old = settings.options(pair)
        settings.save(pair, options)
        feedback = null
        try { PhotoJobService.schedule(this) } catch (error: Exception) {
            settings.save(pair, old)
            feedback = errorMessage(error)
        }
        update()
    }

    private fun confirmEnable() {
        AlertDialog.Builder(this).setTitle("Enable photo and video backup?")
            .setMessage("Perebros will send the allowed originals to this paired Mac only. Originals can include GPS location. You control media access and whether backup runs periodically.")
            .setNegativeButton("Cancel", null).setPositiveButton("Continue") { _, _ -> askMedia(enableBackup = true) }.show()
    }

    private fun askMedia(enableBackup: Boolean) {
        enabling = enableBackup
        feedback = null
        val media = photoAccess()
        val manageSelection = !enableBackup && Build.VERSION.SDK_INT >= 34
        if (media.images && media.videos && !manageSelection) askOriginal()
        else requestPermissions(photoReadPermissions, MEDIA_REQUEST)
    }

    private fun askOriginal() {
        val access = photoAccess()
        if (!access.allowed) {
            noPermission("No media access was granted. Use Android app permissions if needed.")
        } else if (!photoGranted(permission.ACCESS_MEDIA_LOCATION)) {
            AlertDialog.Builder(this).setTitle("Allow original media access?")
                .setMessage("Android requires this permission to read original files with location metadata intact.")
                .setOnCancelListener { noPermission("Original media access was not granted.") }
                .setNegativeButton("Cancel") { _, _ -> noPermission("Original media access was not granted.") }
                .setPositiveButton("Continue") { _, _ -> requestPermissions(arrayOf(permission.ACCESS_MEDIA_LOCATION), ORIGINAL_REQUEST) }.show()
        } else finishPermission()
    }

    private fun finishPermission() {
        if (enabling) peer?.photoPair()?.let { pair ->
            val options = settings.options(pair)
            changeOptions(pair, options.copy(enabled = true))
        }
        enabling = false
        update()
    }

    private fun noPermission(message: String) { enabling = false; feedback = message; update() }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        when (requestCode) {
            MEDIA_REQUEST -> askOriginal()
            ORIGINAL_REQUEST -> if (photoGranted(permission.ACCESS_MEDIA_LOCATION)) finishPermission()
                else noPermission("Original media access was denied. Use Android app permissions if needed.")
            CAMERA_REQUEST -> if (photoGranted(permission.CAMERA)) openScanner(null)
                else noPermission("Allow camera access to scan documents.")
        }
    }

    private fun scan() {
        if (photoGranted(permission.CAMERA)) openScanner(null)
        else requestPermissions(arrayOf(permission.CAMERA), CAMERA_REQUEST)
    }

    private fun openScanner(saved: Bundle?) {
        val mac = peer ?: return
        val next = PhotoScanner(this, saved, exit = ::closeScanner) { uri ->
            startActivity(Intent(this, MainActivity::class.java).apply {
                action = Intent.ACTION_SEND
                type = "application/pdf"
                putExtra(Intent.EXTRA_STREAM, uri)
                putExtra("scannerPin", mac.pin)
                clipData = ClipData.newRawUri("Scan PDF", uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            })
            finish()
        }
        scanner = next
        root.removeAllViews()
        root.addView(next.view)
        if (resumed) next.resume()
    }

    private fun closeScanner() {
        scanner?.close(discard = true)
        scanner = null
        root.removeAllViews()
        root.addView(backup)
        update()
    }

    companion object {
        private const val MEDIA_REQUEST = 1
        private const val ORIGINAL_REQUEST = 2
        private const val CAMERA_REQUEST = 3
    }
}

private fun TextView.showText(value: String) { if (text.toString() != value) text = value }
