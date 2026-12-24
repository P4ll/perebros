package app.perebros

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.util.AtomicFile
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileNotFoundException

internal data class SyncSettings(val id: String, val device: String, val tree: Uri, val active: Boolean, val periodic: Boolean)

internal class SyncStore(private val context: Context) {
    val prefs = context.getSharedPreferences("sync", Context.MODE_PRIVATE)

    private fun saved(pin: String): SyncSettings? = prefs.getString(pin, null)?.let { value ->
        val json = JSONObject(value)
        SyncSettings(json.getString("id"), json.getString("device"), Uri.parse(json.getString("tree")),
            json.getBoolean("active"), json.getBoolean("periodic"))
    }

    fun get(peer: Peer): SyncSettings? = saved(peer.pin)?.takeIf { it.device == deviceId(peer.token) }

    fun configure(peer: Peer, tree: Uri, flags: Int) = synchronized(lock) {
        if (tree.scheme != "content" || !DocumentsContract.isTreeUri(tree) || flags and access != access) {
            throw ProtocolError("Choose an Android folder with read and write access.")
        }
        val others = prefs.all.keys.filter { it != peer.pin && validPin(it) }.mapNotNull(::saved)
        if (others.any { it.tree == tree }) throw ProtocolError("This Android folder is already synced to another Mac.")
        val previous = saved(peer.pin)
        val resolver = context.contentResolver
        val alreadyGranted = resolver.persistedUriPermissions.any { it.uri == tree && it.isReadPermission && it.isWritePermission }
        resolver.takePersistableUriPermission(tree, access)
        val next = SyncSettings(newId(), deviceId(peer.token), tree, active = false, periodic = false)
        try {
            val document = tree.documentUri()
            for (other in others.filter { it.tree.authority == tree.authority }) {
                val prior = other.tree.documentUri()
                if (prior == document || DocumentsContract.isChildDocument(resolver, prior, document) ||
                    DocumentsContract.isChildDocument(resolver, document, prior)) {
                    throw ProtocolError("This Android folder overlaps a folder synced to another Mac.")
                }
            }
            save(peer.pin, next, "Ready. Tap Sync now to create the Mac folder and start syncing.")
        } catch (error: Exception) {
            if (!alreadyGranted) release(tree)
            throw error
        }
        if (previous != null) {
            baselineFile(previous).delete()
            if (previous.tree != tree) release(previous.tree)
        }
    }

    fun disable(peer: Peer) = synchronized(lock) {
        val old = saved(peer.pin) ?: return@synchronized
        if (!prefs.edit().remove(peer.pin).remove(statusKey(peer.pin)).commit()) {
            throw ProtocolError("Could not disable folder sync.")
        }
        baselineFile(old).delete()
        release(old.tree)
    }

    private fun Uri.documentUri(): Uri = DocumentsContract.buildDocumentUriUsingTree(this, DocumentsContract.getTreeDocumentId(this))

    private fun release(tree: Uri) {
        runCatching { context.contentResolver.releasePersistableUriPermission(tree, access) }
    }

    fun update(peer: Peer, expected: SyncSettings, next: SyncSettings) = synchronized(lock) {
        if (get(peer) != expected) throw InterruptedException()
        save(peer.pin, next)
    }

    private fun save(pin: String, value: SyncSettings, status: String? = null) {
        val json = JSONObject().put("id", value.id).put("tree", value.tree.toString()).put("device", value.device)
            .put("active", value.active).put("periodic", value.periodic)
        val edit = prefs.edit().putString(pin, json.toString())
        if (status != null) edit.putString(statusKey(pin), status)
        if (!edit.commit()) throw ProtocolError("Could not save folder sync settings.")
    }

    fun status(peer: Peer): String = prefs.getString(statusKey(peer.pin), null).orEmpty()

    fun status(peer: Peer, expected: SyncSettings, value: String) = synchronized(lock) {
        if (get(peer)?.id == expected.id) prefs.edit().putString(statusKey(peer.pin), value).apply()
    }

    fun baseline(value: SyncSettings): Map<String, SyncContent> {
        val bytes = try { baselineFile(value).readFully() } catch (_: FileNotFoundException) { return emptyMap() }
        val entries = JSONObject(bytes.toString(Charsets.UTF_8))
        return entries.keys().asSequence().associateWith {
            val file = entries.getJSONArray(it)
            SyncContent(file.getLong(0), file.getString(1))
        }
    }

    fun baseline(peer: Peer, expected: SyncSettings, files: Map<String, SyncContent?>) = synchronized(lock) {
        if (get(peer)?.id != expected.id) throw InterruptedException()
        val values = JSONObject()
        files.forEach { (path, content) ->
            if (content != null) values.put(path, JSONArray().put(content.size).put(content.hash))
        }
        val file = baselineFile(expected)
        val pending = file.startWrite()
        try {
            pending.write(values.toString().toByteArray(Charsets.UTF_8))
            file.finishWrite(pending)
        } catch (error: Exception) {
            file.failWrite(pending)
            throw error
        }
    }

    private fun baselineFile(value: SyncSettings) = AtomicFile(File(context.noBackupFilesDir, "sync-${value.id}.json"))
    private fun statusKey(pin: String) = "$pin/status"

    companion object {
        private val lock = Any()
        private const val access = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
    }
}
