package app.perebros

import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.content.SharedPreferences
import android.os.Bundle
import android.provider.DocumentsContract
import android.view.View
import android.widget.Button
import android.widget.TextView

@Suppress("DEPRECATION")
class SyncActivity : Activity() {
    private lateinit var store: SyncStore
    private var peer: Peer? = null
    private lateinit var folder: TextView
    private lateinit var status: TextView
    private lateinit var choose: Button
    private lateinit var now: Button
    private lateinit var periodic: Button
    private lateinit var disable: Button
    private var feedback: String? = null
    private val changed = SharedPreferences.OnSharedPreferenceChangeListener { _, _ -> render() }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        store = SyncStore(this)
        peer = Pairings(this).find(intent.getStringExtra("pin"))
        val column = settingsColumn()
        column.button("Back", click = ::finish)
        column.caption("Folder sync", 24f, heading = true)
        peer?.let { column.caption("Mac folder: ~/Perebros/Sync/${deviceId(it.token)}") }
        column.caption("Sync copies new and changed files both ways. Deletions are not copied. Both versions are kept when files conflict.")
        folder = column.caption("")
        status = column.caption("").apply { accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
        choose = column.button("Choose Android folder", click = ::pick)
        now = column.button("Sync now", primary = true) {
            feedback = null
            peer?.let { SyncRun.manual(this, it) }
            render()
        }
        periodic = column.button("Enable periodic Wi-Fi sync", click = ::togglePeriodic)
        disable = column.button("Disable folder sync", click = ::confirmDisable)
        setContentView(column.scrollingScreen())
        render()
    }

    override fun onStart() {
        super.onStart()
        store.prefs.registerOnSharedPreferenceChangeListener(changed)
        action { SyncJobService.schedule(this) }
    }

    override fun onStop() {
        store.prefs.unregisterOnSharedPreferenceChangeListener(changed)
        super.onStop()
    }

    private fun pick() {
        AlertDialog.Builder(this)
            .setTitle("Choose a folder for two-way sync")
            .setMessage("Perebros will read and write this Android folder and share its contents only with this paired Mac over pinned HTTPS. This also enables the dedicated Mac folder on the first sync.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Choose folder") { _, _ -> action {
                startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                    putExtra(Intent.EXTRA_LOCAL_ONLY, true)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                        Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION or Intent.FLAG_GRANT_PREFIX_URI_PERMISSION)
                }, PICK_TREE)
            } }.show()
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != PICK_TREE || resultCode != RESULT_OK) return
        val selected = peer ?: return
        val uri = data?.data ?: return
        action {
            SyncRun.cancel(selected)
            store.configure(selected, uri, data.flags)
            SyncJobService.schedule(this)
        }
    }

    private fun togglePeriodic() = action {
        val selected = peer ?: return@action
        val old = store.get(selected) ?: return@action
        val next = old.copy(periodic = !old.periodic)
        store.update(selected, old, next)
        try {
            SyncJobService.schedule(this)
        } catch (error: Exception) {
            store.update(selected, next, old)
            throw error
        }
    }

    private fun confirmDisable() {
        val selected = peer ?: return
        AlertDialog.Builder(this)
            .setTitle("Disable folder sync?")
            .setMessage("This stops sync on this phone and removes its Android folder access. Your files on both devices are kept.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Disable sync") { _, _ -> action {
                SyncRun.cancel(selected)
                store.disable(selected)
                SyncJobService.schedule(this)
            } }.show()
    }

    private fun action(run: () -> Unit) {
        feedback = try { run(); null } catch (error: Exception) { errorMessage(error) }
        render()
    }

    private fun render() {
        val selected = peer
        val settings = selected?.let(store::get)
        val busy = selected?.let(SyncRun::running) == true
        folder.text = settings?.let { "Android folder: ${DocumentsContract.getTreeDocumentId(it.tree)}" } ?: "No Android folder selected."
        status.text = feedback ?: when {
            selected == null -> "Pair a Mac before using folder sync."
            busy && settings != null -> "Syncing…"
            settings == null -> "Folder sync is off."
            else -> store.status(selected).let {
                if (it == "Syncing…") "The last sync was interrupted. Tap Sync now to retry." else it
            }
        }
        choose.text = if (settings == null) "Choose Android folder" else "Change Android folder"
        choose.isEnabled = selected != null && !busy
        now.isEnabled = settings != null && !busy
        periodic.text = if (settings?.periodic == true) "Disable periodic Wi-Fi sync" else "Enable periodic Wi-Fi sync"
        periodic.isEnabled = settings != null && !busy
        disable.isEnabled = settings != null
    }

    companion object { private const val PICK_TREE = 5200 }
}
