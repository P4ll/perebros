package app.perebros

import android.content.Context
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.File
import java.io.FileNotFoundException
import java.io.InputStream
import java.io.IOException

internal class DriveDocuments(
    context: Context, private val tree: Uri, private val writable: Boolean, private val active: () -> Unit
) {
    private val cache = context.cacheDir
    private val resolver = context.contentResolver
    private val root = uri(DocumentsContract.getTreeDocumentId(tree))
    private val placeholders = mutableMapOf<List<String>, Entry>()
    private val columns = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME,
        Document.COLUMN_MIME_TYPE, Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED)

    private data class Entry(val uri: Uri, val name: String, val directory: Boolean, val size: Long, val modified: Long) {
        fun visibleName() = runCatching { driveName(name) }.getOrNull()

        fun json() = JSONObject().put("name", name).put("directory", directory)
            .put("size", size.coerceAtLeast(0)).put("modified", modified.coerceAtLeast(0))
    }

    private fun uri(id: String): Uri = DocumentsContract.buildDocumentUriUsingTree(tree, id)

    private fun query(target: Uri, limit: Int = 8192): List<Entry> =
        resolver.query(target, columns, null, null, null)?.use { cursor ->
            buildList {
                while (cursor.moveToNext()) {
                    val name = cursor.getString(1) ?: continue
                    val id = cursor.getString(0) ?: continue
                    if (size == limit) throw DriveFailure(507)
                    add(Entry(uri(id), name, cursor.getString(2) == Document.MIME_TYPE_DIR,
                        if (cursor.isNull(3)) -1 else cursor.getLong(3), cursor.getLong(4)))
                }
            }
        } ?: throw DriveFailure(404)

    private fun children(directory: Entry): List<Entry> {
        if (!directory.directory) throw DriveFailure(409)
        return query(DocumentsContract.buildChildDocumentsUriUsingTree(tree, DocumentsContract.getDocumentId(directory.uri)))
    }

    private fun child(directory: Entry, name: String): Entry? {
        val normalized = driveName(name)
        var match: Entry? = null
        for (entry in children(directory)) {
            if (entry.visibleName() != normalized) continue
            if (match != null) throw DriveFailure(409)
            match = entry
        }
        return match
    }

    private fun resolve(path: List<String>): Entry = path.fold(query(root, 1).firstOrNull() ?: throw DriveFailure(404)) {
        parent, name -> child(parent, name) ?: throw DriveFailure(404)
    }

    fun check() { if (!resolve(emptyList()).directory) throw DriveFailure(403) }

    fun perform(request: JSONObject, wire: DriveWire) {
        val op: String
        val path: List<String>
        try {
            op = request.getString("op")
            path = request.getJSONArray("path").drivePath()
        } catch (error: DriveFailure) { wire.reply(error.status); return }
        catch (_: JSONException) { wire.reply(400); return }
        // Streaming operations own their reply: an error mid-stream must close the tunnel.
        when (op) {
            "get", "head" -> download(path, request.optString("range").ifEmpty { null }, op == "head", wire)
            "put", "fill" -> upload(path, op == "fill", wire)
            else -> {
                val (status, payload) = storage { metadata(op, path) }
                wire.reply(status, payload)
            }
        }
    }

    private fun metadata(op: String, path: List<String>): Pair<Int, JSONObject> = when (op) {
        "stat", "list" -> {
            val item = resolve(path)
            val items = JSONArray().put(item.json())
            if (op == "list" && item.directory) {
                for (entry in children(item)) if (entry.visibleName() != null) items.put(entry.json())
            }
            200 to JSONObject().put("items", items)
        }
        "mkdir" -> {
            create(path, Document.MIME_TYPE_DIR)
            201 to JSONObject()
        }
        "reserve" -> {
            val item = create(path, "application/octet-stream")
            // Keep only recent reservations; a new upload must not reopen an old empty file.
            if (placeholders.size >= 1024) placeholders.remove(placeholders.keys.first())
            placeholders[path.map(::driveName)] = item
            201 to JSONObject()
        }
        "ping" -> 204 to JSONObject()
        else -> throw DriveFailure(405)
    }

    private fun writablePath(path: List<String>): Pair<Entry, String> {
        if (!writable || path.isEmpty()) throw DriveFailure(403)
        val parent = resolve(path.dropLast(1))
        val name = driveName(path.last())
        if (child(parent, name) != null) throw DriveFailure(412)
        return parent to name
    }

    private fun create(path: List<String>, type: String): Entry {
        val (parent, name) = writablePath(path)
        active()
        val created = DocumentsContract.createDocument(resolver, parent.uri, type, name) ?: throw DriveFailure(507)
        try {
            val actual = query(created, 1).firstOrNull() ?: throw DriveFailure(507)
            if (driveName(actual.name) != name) throw DriveFailure(412)
            return actual
        } catch (error: Exception) {
            runCatching { DocumentsContract.deleteDocument(resolver, created) }
            throw error
        }
    }

    private fun fill(path: List<String>, original: Entry, stage: File) {
        active()
        val current = resolve(path)
        if (current.uri != original.uri || current.size != 0L || current.modified != original.modified) throw DriveFailure(412)
        val fd = resolver.openFileDescriptor(current.uri, "wa") ?: throw DriveFailure(507)
        // Only fill a verified empty document created by this session. Append, never truncate:
        // a phone-side writer racing the copy must not have its bytes silently overwritten.
        ParcelFileDescriptor.AutoCloseOutputStream(fd).use { out ->
            if (fd.statSize != 0L) throw DriveFailure(412)
            val length = stage.length()
            stage.inputStream().use { copyExactly(it, out, length) }
            if (fd.statSize != length) throw DriveFailure(409)
        }
    }

    private fun download(path: List<String>, range: String?, head: Boolean, wire: DriveWire) {
        var input: InputStream? = null
        val result = storage {
            val item = resolve(path)
            if (item.directory || item.size < 0) throw DriveFailure(415)
            val span = range?.let { driveRange(it, item.size) ?: return@storage 416 to JSONObject().put("size", item.size) }
            val start = span?.first ?: 0L
            val length = if (span == null) item.size else span.last - start + 1
            if (!head) {
                val stream = resolver.openInputStream(item.uri) ?: throw DriveFailure(404)
                input = stream
                stream.skipTo(start)
            }
            (if (span == null) 200 else 206) to JSONObject().put("size", item.size).put("start", start).put("length", length)
        }
        input.use { stream ->
            wire.reply(result.first, result.second)
            if (stream != null && result.first in 200..206) {
                copyExactly(stream, wire.output, result.second.getLong("length"))
                wire.output.flush()
            }
        }
    }

    private fun InputStream.skipTo(start: Long) {
        var left = start
        while (left > 0) {
            val skipped = skip(left)
            if (skipped > 0) left -= skipped
            else if (read() == -1) throw DriveFailure(409)
            else left--
        }
    }

    private fun upload(path: List<String>, filling: Boolean, wire: DriveWire) {
        var stage: File? = null
        val key = path.map(::driveName)
        val empty = if (filling && writable) placeholders[key] else null
        val (ready, payload) = storage {
            if (empty == null) writablePath(path)
            stage = File.createTempFile("drive-", ".part", cache)
            100 to JSONObject()
        }
        try {
            wire.reply(ready, payload)
            val temporary = stage ?: return
            if (!receiveUpload(temporary, wire)) return
            val (status, result) = storage {
                if (empty == null) {
                    createFile(path, temporary)
                    201 to JSONObject()
                } else {
                    if (temporary.length() != 0L) {
                        placeholders.remove(key)
                        fill(path, empty, temporary)
                    }
                    204 to JSONObject()
                }
            }
            wire.reply(status, result)
        } finally {
            stage?.delete()
        }
    }

    private fun receiveUpload(stage: File, wire: DriveWire): Boolean {
        // Even if opening the file fails, drain the body before replying on this tunnel.
        val sink = runCatching { stage.outputStream() }.getOrNull()
        val complete = try {
            sink.use { wire.upload(it) }
        } catch (error: DriveFailure) {
            if (error.status != 507) throw error
            wire.reply(507)
            return false
        }
        if (sink != null && complete) return true
        wire.reply(if (sink == null) 507 else 400)
        return false
    }

    private fun createFile(path: List<String>, stage: File) {
        val target = create(path, "application/octet-stream").uri
        try {
            val output = resolver.openOutputStream(target, "w") ?: throw DriveFailure(507)
            output.use { out ->
                stage.inputStream().use { copyExactly(it, out, stage.length()) { active() } }
            }
        } catch (error: Exception) {
            runCatching { DocumentsContract.deleteDocument(resolver, target) }
            throw error
        }
    }

    private inline fun storage(block: () -> Pair<Int, JSONObject>): Pair<Int, JSONObject> = try { block() }
        catch (error: DriveFailure) { error.status to JSONObject() }
        catch (_: FileNotFoundException) { 404 to JSONObject() }
        catch (_: SecurityException) { 403 to JSONObject() }
        catch (_: IllegalArgumentException) { 409 to JSONObject() }
        catch (_: IOException) { 507 to JSONObject() }
}
