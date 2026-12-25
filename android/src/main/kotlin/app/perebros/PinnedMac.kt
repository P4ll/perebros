package app.perebros

import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.EOFException
import java.io.OutputStream
import java.net.Proxy
import java.net.Socket
import java.net.URL
import java.net.URLConnection
import javax.net.ssl.HttpsURLConnection

private val discard = object : OutputStream() {
    override fun write(value: Int) = Unit
    override fun write(bytes: ByteArray, offset: Int, count: Int) = Unit
}

private fun deviceHeaders(name: String?) = if (name.isNullOrBlank()) emptyMap()
    else mapOf("X-Device-Name" to encodedHeader(name))

class PinnedMac internal constructor(pin: String, sockets: TransferSockets?, private val connect: (URL) -> URLConnection) {
    constructor(pin: String, connect: (URL) -> URLConnection = { it.openConnection(Proxy.NO_PROXY) }) :
        this(pin, null, connect)

    internal constructor(pin: String, sockets: TransferSockets) :
        this(pin, sockets, { it.openConnection(Proxy.NO_PROXY) })

    private val verifier = PinnedTls(pin)
    internal val tls = verifier.socketFactory
    private val requestTls = sockets?.wrap(tls) ?: tls

    private fun HttpsURLConnection.configure(token: String?, headers: Map<String, String>, timeout: Int) {
        sslSocketFactory = requestTls
        hostnameVerifier = verifier
        instanceFollowRedirects = false
        useCaches = false
        connectTimeout = 2_500
        readTimeout = timeout
        setRequestProperty("Connection", "close")
        setRequestProperty("Accept-Encoding", "identity")
        if (token != null) setRequestProperty("Authorization", "Bearer $token")
        headers.forEach(this::setRequestProperty)
    }

    internal fun <T> request(
        address: Endpoint, path: String, token: String?, post: Boolean = false,
        headers: Map<String, String> = emptyMap(), length: Int = 0, timeout: Int = 10_000,
        longLength: Long? = null, body: ((OutputStream) -> Unit)? = null, response: (HttpsURLConnection) -> T
    ): T {
        val connection = connect(URL("https", address.host, address.port, path)) as HttpsURLConnection
        try {
            connection.configure(token, headers, timeout)
            if (post) {
                connection.requestMethod = "POST"
                connection.setRequestProperty("X-Transfer", "1")
                connection.doOutput = true
                connection.setFixedLengthStreamingMode(longLength ?: length.toLong())
                connection.outputStream.use { body?.invoke(it) }
            }
            return response(connection)
        } finally {
            connection.disconnect()
        }
    }

    internal fun HttpsURLConnection.expect(code: Int) {
        val actual = responseCode
        if (actual != code) throw HttpError(actual)
    }

    internal fun HttpsURLConnection.json(): JSONObject = inputStream.use { input ->
        val output = ByteArrayOutputStream()
        val buffer = ByteArray(8192)
        while (true) {
            val bytes = input.read(buffer)
            if (bytes < 0) break
            wire(output.size() + bytes <= CHUNK)
            output.write(buffer, 0, bytes)
        }
        if (contentLengthLong >= 0 && contentLengthLong != output.size().toLong()) throw EOFException()
        JSONObject(output.toString("UTF-8"))
    }

    fun pair(address: Endpoint, code: String, deviceName: String? = null): String {
        require(validSecret(code))
        val headers = deviceHeaders(deviceName) + ("X-Pair-Code" to code)
        return request(address, "/pair", null, post = true, headers = headers) {
            it.expect(200)
            it.json().getString("token").also { token -> wire(validSecret(token)) }
        }
    }

    fun files(address: Endpoint, token: String, deviceName: String? = null): List<RemoteFile> =
        state(address, token, deviceName).files

    fun state(address: Endpoint, token: String, deviceName: String? = null): MacState =
        request(address, "/state", token, headers = deviceHeaders(deviceName), timeout = 5_000) {
            it.expect(200)
            it.json().macState(deviceId(token))
        }

    fun clipboard(address: Endpoint, token: String): String =
        request(address, "/clipboard", token, post = true, timeout = 2_500) { response ->
            response.expect(200)
            val size = response.contentLengthLong
            wire(size in 1L..MAX_TEXT_BYTES.toLong())
            val bytes = ByteArray(size.toInt())
            response.inputStream.use { DataInputStream(it).readFully(bytes) }
            bytes.decodeToString(throwOnInvalidSequence = true).also { wire(it.isNotBlank()) }
        }

    fun sendText(address: Endpoint, token: String, text: String) {
        val bytes = textBytes(text)
        request(address, "/text", token, post = true,
            headers = mapOf("Content-Type" to "text/plain; charset=utf-8"), length = bytes.size,
            body = { it.write(bytes) }) { it.expect(204) }
    }

    fun readRange(address: Endpoint, token: String, id: String, start: Long, size: Long,
                  buffer: ByteArray, offset: Int, count: Int) {
        require(validId(id) && start >= 0 && start < size && count > 0 && count.toLong() <= size - start &&
            offset >= 0 && offset <= buffer.size && count <= buffer.size - offset)
        val end = start + count - 1L
        request(address, "/files/$id", token, headers = mapOf("Range" to "bytes=$start-$end")) {
            it.expect(206)
            wire(it.getHeaderField("Content-Length")?.toLongOrNull() == count.toLong())
            wire(it.getHeaderField("Content-Range") == "bytes $start-$end/$size")
            it.inputStream.use { input -> DataInputStream(input).readFully(buffer, offset, count) }
        }
    }

    fun offset(address: Endpoint, token: String, id: String): Offset {
        require(validId(id))
        return request(address, "/uploads/$id", token) {
            it.expect(200)
            it.json().offset()
        }
    }

    fun upload(address: Endpoint, token: String, id: String, name: String, start: Long, total: Long,
               length: Int, body: (OutputStream) -> Unit): Offset {
        require(validId(id) && total >= 0 && start in 0..total && length in 0..CHUNK &&
            length.toLong() <= total - start && (length > 0 || total == 0L))
        val range = if (total == 0L) "bytes */0" else "bytes $start-${start + length - 1}/$total"
        val headers = mapOf("X-Filename" to encodedHeader(safeName(name)), "X-Upload-Id" to id, "Content-Range" to range)
        return request(address, "/upload", token, post = true, headers = headers, length = length,
            timeout = 35_000, body = body) {
            it.expect(200)
            val next = it.json().offset()
            wire(next.bytes == start + length && next.complete == (next.bytes == total))
            next
        }
    }

    fun download(address: Endpoint, token: String, id: String, start: Long, size: Long,
                 output: OutputStream, jobId: String? = null, progress: (Long) -> Unit) {
        require(validId(id) && start >= 0 && (start < size || start == 0L && size == 0L))
        val headers = buildMap {
            if (start != 0L) put("Range", "bytes=$start-")
            if (jobId != null) {
                require(validId(jobId))
                put("X-Download-Id", jobId)
            }
        }
        request(address, "/files/$id", token, headers = headers) {
            it.expect(if (start == 0L) 200 else 206)
            wire(it.getHeaderField("Content-Length")?.toLongOrNull() == size - start)
            if (start > 0) wire(it.getHeaderField("Content-Range") == "bytes $start-${size - 1}/$size")
            it.inputStream.use { input ->
                progress(start)
                copyExactly(input, output, size - start) { progress(start + it) }
            }
        }
    }

    fun speed(address: Endpoint, token: String): Double {
        val size = 4_000_000L
        val start = System.nanoTime()
        request(address, "/speed/$size", token, timeout = 15_000) {
            it.expect(200)
            wire(it.getHeaderField("Content-Length")?.toLongOrNull() == size)
            it.inputStream.use { input -> copyExactly(input, discard, size) }
        }
        return size * 1e9 / (System.nanoTime() - start).coerceAtLeast(1)
    }

    internal fun directSocket(
        sockets: TransferSockets, address: Endpoint, leg: String = "LAN", bind: ((Socket) -> Unit)? = null
    ): DirectSocket = DirectSocket(tls, sockets, address, leg, bind)
}
