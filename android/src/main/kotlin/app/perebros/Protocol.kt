package app.perebros

import org.json.JSONArray
import org.json.JSONObject
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.URI
import java.net.URLEncoder
import java.nio.charset.CharacterCodingException
import java.security.MessageDigest
import java.security.SecureRandom
import javax.net.ssl.SSLException
import kotlin.math.min

const val CHUNK = 8_000_000
internal const val MAX_TEXT_BYTES = 65_536
private val PIN = Regex("[0-9a-f]{64}")
private val ID = Regex("[0-9a-f]{32}")
private val SECRET = Regex("[A-Za-z0-9_-]{1,256}")
private val IPV4 = Regex("(?:0|[1-9][0-9]{0,2})(?:\\.(?:0|[1-9][0-9]{0,2})){3}")
private val QR = Regex("perebros://([0-9.]{7,15}):([1-9][0-9]{0,4})/([0-9a-f]{64})/([A-Za-z0-9_-]{1,256})")
private val random = SecureRandom()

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
internal fun ByteArray.hex() = joinToString("") { "%02x".format(it) }
internal fun deviceId(token: String) =
    MessageDigest.getInstance("SHA-256").digest(token.toByteArray(Charsets.UTF_8)).copyOf(16).hex()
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

fun candidateEndpoints(peer: Peer, hints: Collection<Pair<String, Endpoint>>): List<Endpoint> {
    val candidates = linkedSetOf<Endpoint>()
    for ((pin, endpoint) in hints) if (pin == peer.pin) candidates.add(endpoint)
    candidates.add(peer.address)
    return candidates.toList()
}

data class RemoteFile(val id: String, val name: String, val size: Long, val target: String? = null)
data class RemoteMessage(val id: String, val text: String, val from: String, val target: String?)
data class MacState(val files: List<RemoteFile>, val messages: List<RemoteMessage>, val directHandoff: Boolean = false)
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

internal fun wire(condition: Boolean) {
    if (!condition) throw ProtocolError("The Mac sent an invalid response.")
}

internal fun JSONObject.offset() = Offset(unsigned("offset"), getBoolean("complete"))

private inline fun <T : Any> JSONArray.visibleTo(device: String, decode: JSONObject.(String, String?) -> T): List<T> =
    (0 until length()).mapNotNull { index ->
        val item = getJSONObject(index)
        val target = if (item.isNull("target")) null else item.getString("target").also { wire(validId(it)) }
        if (target != null && target != device) return@mapNotNull null
        val id = item.getString("id").also { wire(validId(it)) }
        item.decode(id, target)
    }

internal fun JSONObject.macState(device: String): MacState {
    val files = getJSONArray("files").visibleTo(device) { id, target ->
        RemoteFile(id, getString("name"), unsigned("size"), target)
    }
    val messages = optJSONArray("messages")?.visibleTo(device) { id, target ->
        RemoteMessage(id, getString("text"), getString("from"), target)
    }
    return MacState(files, messages.orEmpty(), optBoolean("directHandoff"))
}

internal fun encodedHeader(value: String) = URLEncoder.encode(value, "UTF-8").replace("+", "%20")

fun textBytes(text: String): ByteArray {
    fun invalid(): Nothing = throw ProtocolError("Send 1–65,536 bytes of UTF-8 text.")
    if (text.length !in 1..MAX_TEXT_BYTES) invalid()
    val bytes = try {
        text.encodeToByteArray(throwOnInvalidSequence = true)
    } catch (_: CharacterCodingException) {
        invalid()
    }
    if (bytes.size > MAX_TEXT_BYTES) invalid()
    return bytes
}

fun webLink(text: String): String? {
    val value = text.trim()
    val uri = try { URI(value) } catch (_: java.net.URISyntaxException) { return null }
    return value.takeIf { (uri.scheme.equals("https", true) || uri.scheme.equals("http", true)) &&
        !uri.host.isNullOrEmpty() && uri.rawUserInfo == null }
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
