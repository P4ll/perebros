package app.perebros

import android.content.Context
import android.content.Intent
import java.io.FileInputStream
import java.io.FileOutputStream
import kotlin.math.min

internal fun runTransfer(
    context: Context, pin: String, mode: String, intent: Intent, control: TransferControl
): String = try {
    if (intent.getBooleanExtra("discard", false)) {
        discardPending(Jobs(context), pin)
    } else {
        val route = TransferRoute(context, pin, control)
        TransferBatch(Jobs(context), route, control).process(intent, mode)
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
    private val route: TransferRoute,
    private val control: TransferControl
) {
    private val pin = route.pin
    private val jobs = store.read()

    fun process(intent: Intent, mode: String): String {
        store.cleanOrphans(jobs)
        val skipped = prepare(intent)
        if (jobs.none { it.pin == pin }) return "No pending transfers for this Mac."
        return route.onNetwork(mode) { transferPending(skipped) }
    }

    private fun prepare(intent: Intent): Int {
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
        intent.getStringExtra("file")?.let { prepareDownload(it, intent) }
        if (stagingError != null && jobs.none { it.pin == pin }) throw stagingError
        return skipped
    }

    private fun prepareDownload(remote: String, intent: Intent) {
        val size = intent.getLongExtra("size", -1)
        if (!validId(remote) || size < 0) throw ProtocolError("The selected file is invalid.")
        if (jobs.none { it.pin == pin && it.remoteId == remote }) {
            enqueue(Job(newId(), pin, safeName(intent.getStringExtra("name").orEmpty()), size, remote))
        }
    }

    private fun enqueue(job: Job) {
        jobs.add(job)
        store.save(jobs)
    }

    private fun transferPending(skipped: Int): String {
        var completed = 0
        var downloaded = 0
        val iterator = jobs.iterator()
        while (iterator.hasNext()) {
            val job = iterator.next()
            if (job.pin != pin) continue
            control.checkpoint()
            if (job.remoteId == null) {
                upload(job)
            } else {
                download(job, job.remoteId)
                control.update("Saving ${job.name} to Downloads…")
                store.publish(job, { store.save(jobs) }, control::checkpoint)
                downloaded++
            }
            iterator.remove()
            store.save(jobs)
            store.file(job).delete()
            completed++
        }
        return "Completed $completed ${if (completed == 1) "file" else "files"}." +
            (if (downloaded > 0) " Saved to Downloads/Perebros." else "") +
            (if (skipped > 0) " Could not prepare $skipped shared ${if (skipped == 1) "file" else "files"}; share again." else "")
    }

    private fun upload(job: Job) {
        val file = store.file(job)
        if (!file.isFile || file.length() != job.size) {
            throw ProtocolError("A staged upload is missing. Discard it and share again.")
        }
        val message = "Sending ${job.name}"
        route.retry("Reconnecting to resume ${job.name}…") {
            val token = route.token
            val (endpoint, saved) = route.contact { route.mac.offset(it, token, job.id) }
            if (saved.bytes > job.size || saved.complete && saved.bytes != job.size ||
                job.size > 0L && saved.bytes == job.size && !saved.complete) {
                throw ProtocolError("The Mac reported an invalid upload position.")
            }
            if (saved.complete) return@retry
            control.progress(message, saved.bytes, job.size)
            FileInputStream(file).use { input ->
                input.channel.position(saved.bytes)
                val rate = CopyRate(saved.bytes)
                var offset = saved
                while (!offset.complete) {
                    control.checkpoint()
                    val start = offset.bytes
                    val length = min(CHUNK.toLong(), job.size - start).toInt()
                    offset = route.mac.upload(endpoint, token, job.id, job.name, start, job.size, length) { output ->
                        copyExactly(input, output, length.toLong()) {
                            control.progress(message, start + it, job.size, rate)
                        }
                    }
                }
            }
        }
    }

    private fun download(job: Job, id: String) {
        val part = store.file(job)
        val message = "Receiving ${job.name}"
        route.retry<Unit>("Reconnecting to resume ${job.name}…") {
            if (part.length() == job.size && job.size != 0L) return@retry
            route.contact { endpoint ->
                val start = part.length()
                if (start > job.size) throw ProtocolError("The saved download is larger than the shared file.")
                val token = route.token
                control.progress(message, start, job.size)
                var rate: CopyRate? = null
                FileOutputStream(part, start != 0L).use { output ->
                    route.mac.download(endpoint, token, id, start, job.size, output) {
                        if (rate == null) rate = CopyRate(start)
                        control.progress(message, it, job.size, rate)
                    }
                }
                control.progress(message, job.size, job.size)
            }
        }
    }
}
