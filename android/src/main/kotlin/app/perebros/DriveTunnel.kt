package app.perebros

import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.text.Normalizer
import javax.net.ssl.SSLSocket

private const val DRIVE_FRAME = 4 * 1024 * 1024
private const val DRIVE_BLOCK = 64 * 1024
private val driveUrl = Regex("http://127\\.0\\.0\\.1:([1-9][0-9]{0,4})/[0-9a-f]{32}/")

internal fun validDriveUrl(value: String): Boolean =
    driveUrl.matchEntire(value)?.groupValues?.get(1)?.toIntOrNull()?.let { it in 1..65535 } == true

internal fun driveName(value: String): String {
    if (value.isBlank() || value == "." || value == ".." || value.any {
            it.isISOControl() || it in "/\\:\uFFFE\uFFFF"
        } || !Charsets.UTF_8.newEncoder().canEncode(value) || value.toByteArray().size > 255) {
        throw DriveFailure(400)
    }
    return Normalizer.normalize(value, Normalizer.Form.NFC)
}

internal fun driveRange(value: String, size: Long): LongRange? {
    if (size <= 0 || !value.startsWith("bytes=")) return null
    val (first, last) = value.substring(6).split('-', limit = 2).takeIf { it.size == 2 } ?: return null
    fun number(text: String) = text.takeIf { it.isNotEmpty() && it.all { ch -> ch in '0'..'9' } }?.toLongOrNull()
    if (first.isEmpty()) {
        val suffix = number(last)?.takeIf { it != 0L } ?: return null
        return (size - suffix).coerceAtLeast(0)..size - 1
    }
    val start = number(first)?.takeIf { it < size } ?: return null
    val end = if (last.isEmpty()) size - 1 else number(last)?.coerceAtMost(size - 1) ?: return null
    return (start..end).takeUnless { it.isEmpty() }
}

internal class DriveFailure(val status: Int) : IOException()

internal class DriveWire(val input: DataInputStream, val output: DataOutputStream) {
    fun request(): JSONObject? {
        val first = input.read()
        if (first < 0) return null
        val size = (first shl 24) or (input.readUnsignedByte() shl 16) or input.readUnsignedShort()
        if (size !in 1..DRIVE_FRAME) throw DriveFailure(502)
        val bytes = ByteArray(size).also(input::readFully)
        return JSONObject(Charsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(bytes)).toString())
    }

    fun reply(status: Int, payload: JSONObject = JSONObject()) {
        val encoded = payload.put("status", status).toString().toByteArray()
        val bytes = if (encoded.size <= DRIVE_FRAME) encoded else "{\"status\":507}".toByteArray()
        output.writeInt(bytes.size)
        output.write(bytes)
        output.flush()
    }

    fun upload(target: OutputStream?): Boolean {
        val buffer = ByteArray(DRIVE_BLOCK)
        var sink = target
        var failure: IOException? = null
        while (true) {
            val size = input.readInt()
            if (size == -1) return false
            if (size == 0) {
                failure?.let { throw DriveFailure(507) }
                return true
            }
            if (size !in 1..buffer.size) throw DriveFailure(502)
            input.readFully(buffer, 0, size)
            try { sink?.write(buffer, 0, size) } catch (error: IOException) {
                failure = error
                sink = null // Drain the rest of the upload so a failed write doesn't kill the mount.
            }
        }
    }
}

internal fun JSONArray.drivePath(): List<String> {
    if (length() > 64) throw DriveFailure(400)
    return (0 until length()).map { getString(it).also(::driveName) }
}

internal class DriveTunnel(pin: String) : AutoCloseable {
    private val factory = PinnedMac(pin).tls
    private var socket: SSLSocket? = null
    @Volatile private var stopped = false

    private fun connect(address: Endpoint, token: String, writable: Boolean): Pair<String, DriveWire> {
        val client = synchronized(this) {
            if (stopped) throw ProtocolError("Drive stopped.")
            (factory.createSocket() as SSLSocket).also { socket = it }
        }
        try {
            client.connect(InetSocketAddress(address.host, address.port), 2500)
            client.tcpNoDelay = true
            client.soTimeout = 10_000
            client.startHandshake()
            val output = DataOutputStream(BufferedOutputStream(client.outputStream))
            val input = DataInputStream(BufferedInputStream(client.inputStream))
            output.writeBytes("POST /drive/start HTTP/1.1\r\nHost: ${address.host}:${address.port}\r\n" +
                "Authorization: Bearer $token\r\nX-Transfer: 1\r\nX-Drive-Writable: ${if (writable) 1 else 0}\r\n" +
                "Connection: Upgrade\r\nUpgrade: perebros-drive\r\nContent-Length: 0\r\n\r\n")
            output.flush()
            val url = readDriveUpgrade(input)
            client.soTimeout = 45_000
            return url to DriveWire(input, output)
        } catch (error: Exception) {
            runCatching { client.close() }
            throw error
        }
    }

    fun serve(peer: Peer, writable: Boolean, ready: (String) -> Unit, operation: (JSONObject, DriveWire) -> Unit) {
        val (url, wire) = Lan.contact(peer) { connect(it, peer.token, writable) }
        ready(url)
        while (!stopped) {
            val request = wire.request() ?: break
            operation(request, wire)
        }
    }

    fun requireActive() { if (stopped) throw ProtocolError("Drive stopped.") }

    override fun close() {
        val current = synchronized(this) {
            stopped = true
            socket.also { socket = null }
        }
        runCatching { current?.close() }
    }
}

internal fun readDriveUpgrade(input: InputStream): String {
    var remaining = 8192
    fun line(): String = buildString {
        while (remaining-- > 0) {
            val byte = input.read()
            if (byte == '\r'.code && input.read() == '\n'.code) return@buildString
            if (byte !in 32..126) throw EOFException()
            append(byte.toChar())
        }
        throw ProtocolError("Invalid drive response from the Mac.")
    }
    val status = line().split(' ', limit = 3)
    if (status.size != 3 || status[0] != "HTTP/1.1") throw ProtocolError("Invalid drive response from the Mac.")
    val code = status[1].toIntOrNull() ?: throw ProtocolError("Invalid drive response from the Mac.")
    if (code != 101) throw HttpError(code)
    var url: String? = null
    var upgrade = false
    while (true) {
        val header = line()
        if (header.isEmpty()) break
        val field = header.substringBefore(':')
        val value = header.substringAfter(':', "").trim()
        when {
            field.equals("Upgrade", true) -> upgrade = value == "perebros-drive"
            field.equals("X-Drive-URL", true) -> {
                if (url != null || !validDriveUrl(value)) throw ProtocolError("Invalid drive URL from the Mac.")
                url = value
            }
        }
    }
    return url?.takeIf { upgrade } ?: throw ProtocolError("Invalid drive response from the Mac.")
}
