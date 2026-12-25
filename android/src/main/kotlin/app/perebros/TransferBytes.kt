package app.perebros

import java.io.File
import java.io.FileOutputStream
import kotlin.math.min

internal fun sendUpload(
    mac: PinnedMac, endpoint: Endpoint, token: String, job: Job, saved: Offset, file: File,
    checkpoint: () -> Unit, prepare: (Endpoint) -> Unit, handoff: () -> Unit, progress: (Long, CopyRate) -> Unit
) {
    if (saved.bytes > job.size || saved.complete && saved.bytes != job.size ||
        job.size > 0L && saved.bytes == job.size && !saved.complete) {
        throw ProtocolError("The Mac reported an invalid upload position.")
    }
    if (saved.complete) return
    val rate = CopyRate(saved.bytes)
    progress(saved.bytes, rate)
    file.inputStream().use { input ->
        input.channel.position(saved.bytes)
        var offset = saved
        var started = false
        while (!offset.complete) {
            checkpoint()
            val start = offset.bytes
            val length = min(CHUNK.toLong(), job.size - start).toInt()
            offset = mac.upload(endpoint, token, job.id, job.name, start, job.size, length) { output ->
                copyExactly(input, output, length.toLong()) {
                    val done = start + it
                    progress(done, rate)
                    if (!started && done < job.size) {
                        started = true
                        prepare(endpoint)
                    }
                }
            }
            // Starting on the next link never discards an acknowledged byte or races a final commit.
            if (!offset.complete) handoff()
        }
    }
}

internal fun receiveDownload(
    mac: PinnedMac, endpoint: Endpoint, token: String, job: Job, id: String, part: File,
    prepare: (Endpoint) -> Unit, handoff: () -> Unit, progress: (Long, CopyRate) -> Unit
) {
    val start = part.length()
    if (start > job.size) throw ProtocolError("The saved download is larger than the shared file.")
    if (start == job.size && job.size != 0L) return
    val rate = CopyRate(start)
    var started = false
    FileOutputStream(part, start != 0L).use { output ->
        mac.download(endpoint, token, id, start, job.size, output, job.id) { done ->
            progress(done, rate)
            if (done > start && done < job.size) {
                if (!started) {
                    started = true
                    prepare(endpoint)
                }
                handoff()
            }
        }
    }
}
