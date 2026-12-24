package app.perebros

import org.json.JSONArray
import org.json.JSONObject
import java.io.InputStream
import java.io.OutputStream

private const val SYNC_TIMEOUT = 60_000
private val syncHash = Regex("[0-9a-f]{64}")

internal fun syncCancelled() { if (Thread.currentThread().isInterrupted) throw InterruptedException() }

internal class SyncRemote(private val peer: Peer) {
    private val client = PinnedMac(peer.pin)
    private var endpoint = peer.address

    fun enable() = Lan.contact(peer) { address ->
        with(client) {
            request(address, "/sync/enable", peer.token, post = true) { it.expect(204) }
        }
    }

    fun manifest(): Map<String, SyncContent?> = Lan.contact(peer) { address ->
        with(client) {
            request(address, "/sync/manifest", peer.token, timeout = SYNC_TIMEOUT) { response ->
                response.expect(200)
                val result = parseManifest(response.json().getJSONArray("entries"))
                endpoint = address
                result
            }
        }
    }

    private fun parseManifest(entries: JSONArray): Map<String, SyncContent?> {
        val result = mutableMapOf<String, SyncContent?>()
        for (index in 0 until entries.length()) {
            val row = entries.getJSONObject(index)
            val path = syncPath(row.getString("path"))
            if (path in result) invalidManifest()
            result[path] = content(row)
        }
        for (path in result.keys) {
            val parent = path.substringBeforeLast('/', "")
            if (parent.isNotEmpty() && (parent !in result || result[parent] != null)) invalidManifest()
        }
        return result
    }

    private fun content(row: JSONObject): SyncContent? {
        if (!row.has("hash") && !row.has("size")) return null
        val hash = row.get("hash") as? String ?: invalidManifest()
        val size = when (val n = row.get("size")) {
            is Int -> n.toLong()
            is Long -> n
            else -> invalidManifest()
        }
        if (!syncHash.matches(hash) || size < 0) invalidManifest()
        return SyncContent(size, hash)
    }

    fun mkdir(path: String) = with(client) {
        request(endpoint, "/sync/dir", peer.token, post = true, headers = headers(path)) { it.expect(204) }
    }

    fun upload(path: String, content: SyncContent, prior: SyncContent?, input: InputStream) = with(client) {
        val fields = headers(path) + mapOf("X-Sync-Hash" to content.hash, "X-Sync-Prior" to (prior?.hash ?: "new"))
        request(endpoint, "/sync/file", peer.token, post = true, headers = fields, timeout = SYNC_TIMEOUT,
            longLength = content.size, body = { copyExactly(input, it, content.size) { syncCancelled() } }) { it.expect(204) }
    }

    fun download(path: String, content: SyncContent, output: OutputStream) = with(client) {
        request(endpoint, "/sync/file", peer.token, headers = headers(path) + ("X-Sync-Hash" to content.hash),
            timeout = SYNC_TIMEOUT) {
            it.expect(200)
            if (it.getHeaderField("Content-Length")?.toLongOrNull() != content.size) invalidManifest()
            it.inputStream.use { input -> copyExactly(input, output, content.size) { syncCancelled() } }
        }
    }

    private fun headers(path: String) = mapOf("X-Sync-Path" to encodedHeader(syncPath(path)))
    private fun invalidManifest(): Nothing = throw ProtocolError("The Mac sent invalid sync data.")
}
