package app.perebros

import android.Manifest
import android.app.Activity
import android.app.NotificationManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.widget.CheckBox
import android.widget.LinearLayout

@Suppress("DEPRECATION")
class DriveActivity : Activity() {
    private lateinit var root: LinearLayout
    private var peer: Peer? = null
    private var folder: Uri? = null
    private var canWrite = false
    private var readOnly = true
    private var feedback: String? = null
    private val changed: () -> Unit = ::render

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        peer = Pairings(this).find(intent.getStringExtra("pin"))
        folder = state?.getParcelable("folder")
        canWrite = state?.getBoolean("canWrite") ?: false
        readOnly = state?.getBoolean("readOnly", true) ?: true
        root = settingsColumn()
        setContentView(root.scrollingScreen())
        render()
    }

    override fun onStart() {
        super.onStart()
        Lan.hold(applicationContext, this)
        DriveService.observe(changed)
    }

    override fun onStop() {
        DriveService.unobserve(changed)
        Lan.release(this)
        super.onStop()
    }

    override fun onSaveInstanceState(state: Bundle) {
        state.putParcelable("folder", folder)
        state.putBoolean("canWrite", canWrite)
        state.putBoolean("readOnly", readOnly)
        super.onSaveInstanceState(state)
    }

    private fun render() {
        root.removeAllViews()
        root.button("Back", click = ::finish)
        root.caption("Wireless flash drive", 24f, heading = true)
        val selected = peer
        if (selected == null) {
            root.caption("Pair and select a Mac first.")
            return
        }
        val session = DriveService.status
        val own = session.pin == selected.pin
        root.caption("Mac: ${selected.address.host}")
        if (session.active) {
            root.caption(if (own) session.message else "A folder is already shared with another paired Mac.")
            if (own) session.url?.let { url ->
                root.caption("On the Mac, open Finder → Go → Connect to Server (⌘K). Enter this address and connect as Guest if asked.")
                root.caption(url).setTextIsSelectable(true)
                root.button("Copy Finder address") { copyPrivateText("Finder address", url) }
            }
            root.button("Stop sharing") { stopService(Intent(this, DriveService::class.java)) }
            return
        }
        root.caption("Share only the selected folder over your paired connection. Read-only sharing is the default. Writable sessions accept new files and folders, not replacements or deletion.")
        folder?.let { root.caption("Folder selected") }
        root.button("Choose folder") {
            startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).putExtra(Intent.EXTRA_LOCAL_ONLY, true)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION), 1)
        }
        root.addView(CheckBox(this).apply {
            text = "Read only"
            isChecked = readOnly
            isEnabled = canWrite
            setOnCheckedChangeListener { _, checked -> readOnly = checked }
        })
        root.button("Start sharing", primary = true, click = ::start).isEnabled = folder != null
        (feedback ?: session.message.takeIf { own })?.let { root.caption(it) }
    }

    private fun start() {
        val tree = folder ?: return
        val selected = peer ?: return
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 2)
            return
        }
        if (!getSystemService(NotificationManager::class.java).areNotificationsEnabled()) {
            feedback = "Enable Perebros notifications before sharing a folder."
            render()
            return
        }
        val writable = !readOnly && canWrite
        try {
            startForegroundService(Intent(this, DriveService::class.java).setData(tree)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or if (writable) Intent.FLAG_GRANT_WRITE_URI_PERMISSION else 0)
                .putExtra("pin", selected.pin).putExtra("writable", writable))
            feedback = null
        } catch (_: RuntimeException) {
            feedback = "Could not start sharing. Choose the folder again."
            render()
        }
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != 1 || resultCode != RESULT_OK) return
        folder = data?.data
        canWrite = (data?.flags ?: 0) and Intent.FLAG_GRANT_WRITE_URI_PERMISSION != 0
        readOnly = true
        feedback = null
        render()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != 2) return
        if (grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED) start() else {
            feedback = "Allow notifications to share a folder with a visible Stop control."
            render()
        }
    }
}
