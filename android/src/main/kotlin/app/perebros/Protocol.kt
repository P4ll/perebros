package app.perebros

import org.json.JSONObject
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.Proxy
import java.net.URL
import java.net.URLEncoder
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLException
import javax.net.ssl.X509TrustManager
import kotlin.math.min

const val CHUNK = 8_000_000
private val PIN = Regex("[0-9a-f]{64}")
private val ID = Regex("[0-9a-f]{32}")
private val SECRET = Regex("[A-Za-z0-9_-]{1,256}")
private val IPV4 = Regex("(?:0|[1-9][0-9]{0,2})(?:\\.(?:0|[1-9][0-9]{0,2})){3}")
private val QR = Regex("perebros://([0-9.]{7,15}):([1-9][0-9]{0,4})/([0-9a-f]{64})/([A-Za-z0-9_-]{1,256})")
private val random = SecureRandom()
private val discard = object : OutputStream() {
    override fun write(value: Int) = Unit
    override fun write(bytes: ByteArray, offset: Int, count: Int) = Unit
}

private fun octets(host: String): List<Int>? = if (IPV4.matches(host)) {
    host.split('.').map(String::toInt).takeIf { it.all { n -> n <= 255 } }
} else null

fun isIpv4(host: String) = octets(host)?.let { it[0] in 1..223 } == true
fun isPrivateIpv4(host: String) = octets(host)?.let {
    it[3] in 1..254 && (it[0] == 10 || it[0] == 172 && it[1] in 16..31 || it[0] == 192 && it[1] == 168)
} == true
fun validPin(pin: String) = PIN.matches(pin)
fun validId(id: String) = ID.matches(id)
fun validSecret(value: String) = SECRET.matches(value)
private fun ByteArray.hex() = joinToString("") { "%02x".format(it) }
fun newId() = ByteArray(16).also(random::nextBytes).hex()

data class Endpoint(val host: String, val port: Int) {
    init { require(isIpv4(host) && port in 1..65535) }
}

class Enrollment(val address: Endpoint, val pin: String, val code: String) {
    companion object {
        fun parse(uri: String): Enrollment? {
            val (_, host, rawPort, pin, code) = QR.matchEntire(uri)?.groupValues ?: return null
            if (!isIpv4(host)) return null
            val port = rawPort.toInt()
            if (port !in 1..65535) return null
            return Enrollment(Endpoint(host, port), pin, code)
        }
    }
}

class Peer(val address: Endpoint, val pin: String, val token: String) {
    init { require(validPin(pin) && validSecret(token)) }
}

fun candidateEndpoints(peer: Peer, hints: Collection<Pair<String, Endpoint>>): List<Endpoint> =
    hints.mapNotNull { (pin, endpoint) -> endpoint.takeIf { pin == peer.pin } }
        .plus(peer.address).distinct()

data class RemoteFile(val id: String, val name: String, val size: Long)
data class Offset(val bytes: Long, val complete: Boolean)
class ProtocolError(val detail: String) : IOException(detail)
class HttpError(val status: Int) : IOException("HTTP $status")

fun safeName(name: String): String {
    if (name.isBlank() || name == "." || name == ".." ||
        name.any { it.isISOControl() || it == '/' || it == '\\' || it == ':' } ||
        name.toByteArray(Charsets.UTF_8).size > 255) {
        throw ProtocolError("The filename is not supported.")
    }
    return name
}

private fun JSONObject.unsigned(key: String): Long = when (val value = get(key)) {
    is Int -> value.toLong()
    is Long -> value
    else -> -1
}.also { wire(it >= 0) }

private fun wire(condition: Boolean) {
    if (!condition) throw ProtocolError("The Mac sent an invalid response.")
}

fun copyExactly(input: InputStream, output: OutputStream, count: Long, progress: (Long) -> Unit = {}) {
    val buffer = ByteArray(min(65_536L, count).toInt())
    var copied = 0L
    while (copied < count) {
        val bytes = input.read(buffer, 0, min(buffer.size.toLong(), count - copied).toInt())
        if (bytes <= 0) throw EOFException()
        output.write(buffer, 0, bytes)
        copied += bytes
        progress(copied)
    }
}

class PinnedMac(pin: String) {
    init { require(validPin(pin)) }
    private val expected = ByteArray(32) { pin.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
    private fun verify(cert: X509Certificate) {
        cert.checkValidity()
        val actual = MessageDigest.getInstance("SHA-256").digest(cert.encoded)
        if (!MessageDigest.isEqual(actual, expected)) throw CertificateException("Mac certificate does not match")
    }
    private val tls = SSLContext.getInstance("TLS").apply {
        init(null, arrayOf(object : X509TrustManager {
            override fun getAcceptedIssuers() = emptyArray<X509Certificate>()
            override fun checkClientTrusted(chain: Array<X509Certificate>?, authType: String?) {
                throw CertificateException("No client certificates")
            }
            override fun checkServerTrusted(chain: Array<X509Certificate>?, authType: String?) {
                verify(chain?.firstOrNull() ?: throw CertificateException("No server certificate"))
            }
        }), null)
    }.socketFactory

    private fun HttpsURLConnection.configure(token: String?, headers: Map<String, String>, timeout: Int) {
        sslSocketFactory = tls
        // The QR authenticates the leaf; the Mac's IPv4 address can change.
        hostnameVerifier = javax.net.ssl.HostnameVerifier { _, session ->
            try {
                verify(session.peerCertificates.first() as X509Certificate)
                true
            } catch (_: Exception) {
                false
            }
        }
        instanceFollowRedirects = false
        useCaches = false
        connectTimeout = 2_500
        readTimeout = timeout
        setRequestProperty("Connection", "close")
        setRequestProperty("Accept-Encoding", "identity")
        if (token != null) setRequestProperty("Authorization", "Bearer $token")
        headers.forEach(this::setRequestProperty)
    }

    private fun <T> request(
        address: Endpoint, path: String, token: String?, post: Boolean = false,
        headers: Map<String, String> = emptyMap(), length: Int = 0, timeout: Int = 10_000,
        body: ((OutputStream) -> Unit)? = null, response: (HttpsURLConnection) -> T
    ): T {
        val connection = URL("https", address.host, address.port, path).openConnection(Proxy.NO_PROXY) as HttpsURLConnection
        try {
            connection.configure(token, headers, timeout)
            if (post) {
                connection.requestMethod = "POST"
                connection.setRequestProperty("X-Transfer", "1")
                connection.doOutput = true
                connection.setFixedLengthStreamingMode(length)
                connection.outputStream.use { body?.invoke(it) }
            }
            return response(connection)
        } finally {
            connection.disconnect()
        }
    }

    private fun HttpsURLConnection.expect(code: Int) {
        val actual = responseCode
        if (actual != code) throw HttpError(actual)
    }

    private fun HttpsURLConnection.json(): JSONObject = inputStream.use {
        val output = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(8192)
        while (true) {
            val bytes = it.read(buffer)
            if (bytes < 0) break
            wire(output.size() + bytes <= CHUNK)
            output.write(buffer, 0, bytes)
        }
        JSONObject(String(output.toByteArray(), Charsets.UTF_8))
    }

    fun pair(address: Endpoint, code: String): String {
        require(validSecret(code))
        return request(address, "/pair", null, true, mapOf("X-Pair-Code" to code)) {
            it.expect(200)
            it.json().getString("token").also { token -> wire(validSecret(token)) }
        }
    }

    fun files(address: Endpoint, token: String): List<RemoteFile> = request(address, "/state", token) {
        it.expect(200)
        val files = it.json().getJSONArray("files")
        List(files.length()) { i ->
            val file = files.getJSONObject(i)
            val id = file.getString("id")
            wire(validId(id))
            RemoteFile(id, file.getString("name"), file.unsigned("size"))
        }
    }

    fun offset(address: Endpoint, token: String, id: String): Offset {
        require(validId(id))
        return request(address, "/uploads/$id", token) {
            it.expect(200)
            it.json().offset()
        }
    }

    private fun JSONObject.offset() = Offset(unsigned("offset"), getBoolean("complete"))

    fun upload(address: Endpoint, token: String, id: String, name: String, start: Long, total: Long,
               length: Int, body: (OutputStream) -> Unit): Offset {
        require(validId(id) && total >= 0 && start in 0..total && length in 0..CHUNK &&
            length.toLong() <= total - start && (length > 0 || total == 0L))
        val range = if (total == 0L) "bytes */0" else "bytes $start-${start + length - 1}/$total"
        val encoded = URLEncoder.encode(safeName(name), "UTF-8").replace("+", "%20")
        return request(address, "/upload", token, true, mapOf("X-Filename" to encoded,
            "X-Upload-Id" to id, "Content-Range" to range), length, timeout = 35_000, body = body) {
            it.expect(200)
            it.json().offset().also { next -> wire(next.bytes == start + length && next.complete == (next.bytes == total)) }
        }
    }

    fun download(address: Endpoint, token: String, id: String, start: Long, size: Long,
                 output: OutputStream, progress: (Long) -> Unit) {
        require(validId(id) && start >= 0 && (start < size || start == 0L && size == 0L))
        val headers = if (start == 0L) emptyMap() else mapOf("Range" to "bytes=$start-")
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

    fun direct(address: Endpoint, token: String, ssid: String, password: String, owner: String) {
        require(Regex("DIRECT-[A-Za-z0-9_-]{2,25}").matches(ssid) &&
            Regex("[A-Za-z0-9]{8,63}").matches(password) && isPrivateIpv4(owner))
        request(address, "/direct", token, true, mapOf("X-Network" to ssid,
            "X-Passphrase" to password, "X-Owner" to owner), timeout = 120_000) { it.expect(202) }
    }

    fun restore(address: Endpoint, token: String) = request(address, "/restore", token, true) { it.expect(202) }
}

fun errorMessage(error: Exception): String = when (error) {
    is ProtocolError -> error.detail
    is SSLException -> "Could not verify the Mac’s TLS connection. Check the address and pairing."
    is HttpError -> when (error.status) {
        401, 403 -> "The Mac refused the request. Check pairing or approval on the Mac."
        404 -> "That item is no longer shared by the Mac."
        416 -> "The Mac no longer serves the expected file range."
        else -> "The Mac returned HTTP ${error.status}."
    }
    is InterruptedException -> "Transfer paused."
    is IOException -> "Connection or storage unavailable. Check Wi-Fi and retry."
    is SecurityException -> "Android denied access. Check app permissions or share the file again."
    else -> "The operation could not be completed."
}
