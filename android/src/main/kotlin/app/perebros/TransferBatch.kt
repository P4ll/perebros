package app.perebros

import android.content.Context
import android.content.Intent
import android.os.Bundle
import java.io.File
import java.io.FileOutputStream
import kotlin.math.min

internal fun runTransfer(
    context: Context, pin: String, mode: String, intent: Intent, control: TransferControl
): String = try {
    if (intent.getBooleanExtra("discard", false)) {
        discardPending(Jobs(context), pin)
    } else {
        val route = TransferRoute(context, pin, control)
        val automatic = intent.getBooleanExtra("automatic", false)
        if (automatic && !IncomingSettings(context).autoReceive(pin)) {
            "Automatic receiving is off for this Mac."
        } else {
            TransferBatch(Jobs(context), TransferHistory(context), route, control).process(intent, mode, automatic)
        }
    }
} catch (error: Exception) {
    val message = errorMessage(error)
    val pending = runCatching { Jobs(context).read().any { it.pin == pin } }.getOrDefault(false)
    if (pending) "$message Choose Resume to continue." else message
}

private fun discardPending(store: Jobs, pin: String): String {
    val jobs = store.read()
    val iterator = jobs.iterator()
    while (iterator.hasNext()) {
        val job = iterator.next()
        if (job.pin != pin) continue
        store.discard(job)
        iterator.remove()
    }
    store.save(jobs)
    return "Pending transfers discarded."
}

private class TransferBatch(
    private val store: Jobs,
    private val history: TransferHistory,
    private val route: TransferRoute,
    private val control: TransferControl
) {
    private val pin = route.pin
    private val jobs = store.read()

    fun process(intent: Intent, mode: String, automatic: Boolean): String {
        store.cleanOrphans(jobs)
        val download = intent.getBundleExtra("download")
        val addressed = download?.takeIf { it.getBoolean("addressed") }
        // Accepting an addressed file must never resume unrelated transfers.
        if (automatic || addressed != null) {
            val id = addressed?.let { prepareDownload(it, resume = !automatic) } ?: return "No new addressed files."
            return route.onNetwork(mode) { transferPending(skipped = 0, only = id) }
        }

        val skipped = prepareUploads(intent)
        if (download != null) prepareDownload(download, resume = true)
        if (jobs.none { it.pin == pin }) return "No pending transfers for this Mac."
        return route.onNetwork(mode) { transferPending(skipped) }
    }

    private fun prepareUploads(intent: Intent): Int {
        var skipped = 0
        var stagingError: Exception? = null
        for (uri in intent.uriList("uris").orEmpty()) {
            control.checkpoint()
            val job = try {
                store.stage(pin, uri) { name, done, size -> control.progress("Preparing $name", done, size) }
            } catch (error: InterruptedException) {
                throw error
            } catch (error: Exception) {
                skipped++
                stagingError = error
                continue
            }
            enqueue(job)
        }
        intent.data?.let { tree ->
            control.checkpoint()
            enqueue(store.stageFolder(pin, tree) { name, done, size -> control.progress("Packing $name", done, size) })
        }
        if (stagingError != null && jobs.none { it.pin == pin }) throw stagingError
        return skipped
    }

    private fun prepareDownload(file: Bundle, resume: Boolean): String? {
        val remote = file.getString("id").orEmpty()
        val size = file.getLong("size", -1)
        val addressed = file.getBoolean("addressed")
        if (!validId(remote) || size < 0) throw ProtocolError("The selected file is invalid.")
        if (addressed && history.saved(pin, remote)) return null
        jobs.firstOrNull { it.pin == pin && it.remoteId == remote }?.let { return it.id.takeIf { resume } }
        val job = Job(newId(), pin, safeName(file.getString("name").orEmpty()), size, remote, addressed = addressed)
        enqueue(job)
        return job.id
    }

    private fun enqueue(job: Job) {
        jobs.add(job)
        store.save(jobs)
    }

    private fun transferPending(skipped: Int, only: String? = null): String {
        var completed = 0
        var downloaded = false
        val iterator = jobs.iterator()
        while (iterator.hasNext()) {
            val job = iterator.next()
            if (job.pin != pin || only != null && job.id != only) continue
            control.checkpoint()
            if (job.remoteId == null) {
                upload(job)
            } else {
                download(job, job.remoteId)
                downloaded = true
            }
            history.record(pin, job.id, job.name, job.size, job.remoteId != null, job.remoteId.takeIf { job.addressed })
            iterator.remove()
            store.save(jobs)
            store.file(job).delete()
            completed++
        }
        return "Completed $completed ${if (completed == 1) "file" else "files"}." +
            (if (downloaded) " Saved to Downloads/Perebros." else "") +
            (if (skipped > 0) " Could not prepare $skipped shared ${if (skipped == 1) "file" else "files"}; share again." else "")
    }

    private fun upload(job: Job) {
        val file = store.file(job)
        if (!file.isFile || file.length() != job.size) {
            throw ProtocolError("A staged upload is missing. Discard it and share again.")
        }
        route.retry("Reconnecting to resume ${job.name}…") {
            val (endpoint, saved) = route.contact { route.mac.offset(it, route.token, job.id) }
            if (saved.bytes > job.size || saved.complete && saved.bytes != job.size ||
                job.size > 0L && saved.bytes == job.size && !saved.complete) {
                throw ProtocolError("The Mac reported an invalid upload position.")
            }
            if (saved.complete) return@retry
            sendChunks(job, endpoint, saved, file)
        }
    }

    private fun sendChunks(job: Job, endpoint: Endpoint, saved: Offset, file: File) {
        val message = "Sending ${job.name}"
        control.progress(message, saved.bytes, job.size)
        file.inputStream().use { input ->
            input.channel.position(saved.bytes)
            val rate = CopyRate(saved.bytes)
            var offset = saved
            while (!offset.complete) {
                control.checkpoint()
                val start = offset.bytes
                val length = min(CHUNK.toLong(), job.size - start).toInt()
                offset = route.mac.upload(endpoint, route.token, job.id, job.name, start, job.size, length) { output ->
                    copyExactly(input, output, length.toLong()) {
                        control.progress(message, start + it, job.size, rate)
                    }
                }
            }
        }
    }

    private fun download(job: Job, id: String) {
        val part = store.file(job)
        route.retry<Unit>("Reconnecting to resume ${job.name}…") {
            if (part.length() == job.size && job.size != 0L) return@retry
            route.contact { endpoint -> receiveBytes(job, id, endpoint, part) }
        }
        control.update("Saving ${job.name} to Downloads…")
        store.publish(job, { store.save(jobs) }, control::checkpoint)
    }

    private fun receiveBytes(job: Job, id: String, endpoint: Endpoint, part: File) {
        val start = part.length()
        if (start > job.size) throw ProtocolError("The saved download is larger than the shared file.")
        val message = "Receiving ${job.name}"
        control.progress(message, start, job.size)
        var rate: CopyRate? = null
        FileOutputStream(part, start != 0L).use { output ->
            route.mac.download(endpoint, route.token, id, start, job.size, output) {
                if (rate == null) rate = CopyRate(start)
                control.progress(message, it, job.size, rate)
            }
        }
        control.progress(message, job.size, job.size)
    }
}
