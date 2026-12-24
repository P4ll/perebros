package app.perebros

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.util.AtomicFile
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileNotFoundException
import java.io.FileOutputStream
import java.io.FilterOutputStream

class Job(
    val id: String, val pin: String, val name: String, val size: Long, val remoteId: String?,
    var published: String? = null, val addressed: Boolean = false
) {
    fun json() = JSONObject().put("id", id).put("pin", pin).put("name", name).put("size", size)
        .put("remote", remoteId).put("published", published).put("addressed", addressed)

    companion object {
        fun parse(json: JSONObject) = Job(json.getString("id"), json.getString("pin"), json.getString("name"),
            json.getLong("size"), if (json.has("remote")) json.getString("remote") else null,
            if (json.has("published")) json.getString("published") else null, json.optBoolean("addressed"))
    }
}

class Jobs(private val context: Context) {
    private val dir = File(context.noBackupFilesDir, "transfers").apply { mkdirs() }
    private val queue = AtomicFile(File(dir, "queue.json"))
    private val resolver = context.contentResolver

    fun read(): MutableList<Job> = synchronized(Jobs::class.java) {
        val bytes = try { queue.readFully() } catch (_: FileNotFoundException) { return@synchronized mutableListOf() }
        val array = JSONArray(String(bytes, Charsets.UTF_8))
        MutableList(array.length()) { Job.parse(array.getJSONObject(it)) }
    }

    fun save(jobs: List<Job>) = synchronized(Jobs::class.java) {
        val array = JSONArray()
        jobs.forEach { array.put(it.json()) }
        val stream = queue.startWrite()
        try {
            stream.write(array.toString().toByteArray(Charsets.UTF_8))
            queue.finishWrite(stream)
        } catch (error: Exception) {
            queue.failWrite(stream)
            throw error
        }
    }

    fun file(job: Job): File = File(dir, job.id)

    fun stage(pin: String, uri: Uri, report: (String, Long, Long) -> Unit): Job {
        if (uri.scheme != "content") throw ProtocolError("Share a file from an Android app using a content link.")
        val metadata = sharedMetadata(uri)
        val id = newId()
        val name = safeName(metadata?.first ?: "Shared-${id.take(8)}")
        val size = metadata?.second ?: -1L
        return stageUpload(id, pin, name) { destination ->
            copySharedFile(uri, destination) { report(name, it, size) }
        }
    }

    internal fun stageFolder(pin: String, tree: Uri, report: (String, Long, Long) -> Unit): Job {
        val folder = DocumentFolder(resolver, tree)
        val id = newId()
        val root = safeName(folder.root.name)
        val name = if (root.toByteArray(Charsets.UTF_8).size <= 251) "$root.zip" else "Folder-${id.take(8)}.zip"
        return stageUpload(id, pin, name) { destination ->
            FileOutputStream(destination).use { output ->
                // Closing the ZIP must leave the file open for sync.
                folder.zip(object : FilterOutputStream(output) {
                    override fun close() = flush()
                    override fun write(bytes: ByteArray, offset: Int, count: Int) = out.write(bytes, offset, count)
                }) { report(name, it, -1) }
                output.fd.sync()
            }
            destination.length()
        }
    }

    private inline fun stageUpload(id: String, pin: String, name: String, write: (File) -> Long): Job {
        val destination = File(dir, id)
        try {
            return Job(id, pin, name, write(destination), null)
        } catch (error: Exception) {
            destination.delete()
            throw error
        }
    }

    private fun sharedMetadata(uri: Uri): Pair<String?, Long>? {
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return resolver.query(uri, columns, null, null, null)?.use { cursor ->
            if (!cursor.moveToFirst()) return@use null
            val name = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            val size = cursor.getColumnIndex(OpenableColumns.SIZE)
            val displayName = if (name < 0) null else cursor.getString(name)
            val length = if (size < 0 || cursor.isNull(size)) -1L else cursor.getLong(size)
            displayName to length
        }
    }

    private fun copySharedFile(uri: Uri, destination: File, report: (Long) -> Unit): Long {
        val input = resolver.openInputStream(uri) ?: throw ProtocolError("Could not open the shared file.")
        var copied = 0L
        input.use {
            FileOutputStream(destination).use { output ->
                val buffer = ByteArray(65_536)
                report(0)
                while (true) {
                    val bytes = input.read(buffer)
                    if (bytes < 0) break
                    output.write(buffer, 0, bytes)
                    copied += bytes
                    report(copied)
                }
                output.fd.sync()
            }
        }
        return copied
    }

    fun publish(job: Job, save: () -> Unit, checkpoint: () -> Unit) {
        var existing = job.published?.let(Uri::parse)
        if (existing != null) {
            when (pending(existing)) {
                0 -> return
                null -> {
                    job.published = null
                    existing = null
                }
            }
        }
        val uri = existing ?: createDownload(job, save)
        val output = resolver.openOutputStream(uri, "wt") ?: throw ProtocolError("Could not open the Android download.")
        output.use { stream ->
            file(job).inputStream().use { input ->
                copyExactly(input, stream, job.size) { checkpoint() }
            }
        }
        checkpoint()
        val values = ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }
        if (resolver.update(uri, values, null, null) != 1) throw ProtocolError("Could not finish saving the download.")
    }

    private fun pending(uri: Uri): Int? {
        val columns = arrayOf(MediaStore.Downloads.IS_PENDING)
        return resolver.query(uri, columns, null, null, null)?.use {
            if (it.moveToFirst()) it.getInt(0) else null
        }
    }

    private fun createDownload(job: Job, save: () -> Unit): Uri {
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, job.name)
            put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/Perebros")
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            ?: throw ProtocolError("Could not create the download in Android Downloads.")
        job.published = uri.toString()
        try {
            save()
        } catch (error: Exception) {
            resolver.delete(uri, null, null)
            job.published = null
            throw error
        }
        return uri
    }

    fun discard(job: Job) {
        val uri = job.published?.let(Uri::parse)
        if (uri != null && pending(uri) == 1) resolver.delete(uri, null, null)
        file(job).delete()
    }

    fun cleanOrphans(jobs: List<Job>) {
        val ids = jobs.mapTo(mutableSetOf()) { it.id }
        dir.listFiles()?.forEach { file -> if (validId(file.name) && file.name !in ids) file.delete() }
    }
}
