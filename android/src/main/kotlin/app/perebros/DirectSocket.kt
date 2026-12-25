package app.perebros

import java.io.BufferedInputStream
import java.io.EOFException
import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory

internal class DirectFailure(phase: String, reason: String, cause: Exception? = null) :
    IOException("$phase: $reason", cause)

internal fun Exception.directCode(): String = when (this) {
    is HttpError -> "HTTP $status"
    else -> javaClass.simpleName
}

internal inline fun <T> directPhase(name: String, action: () -> T): T = try {
    action()
} catch (error: Exception) {
    if (error is DirectFailure || error is InterruptedException) throw error
    throw DirectFailure(name, error.directCode(), error)
}

private val directTimeouts = ScheduledThreadPoolExecutor(1) { task ->
    Thread(task, "Perebros Direct deadline").apply { isDaemon = true }
}.apply { removeOnCancelPolicy = true }

// SO_TIMEOUT does not bound an entire TLS exchange or writes.
internal fun <T> Socket.withDirectDeadline(milliseconds: Long, action: () -> T): T {
    val ended = AtomicBoolean()
    val timer = directTimeouts.schedule({
        if (ended.compareAndSet(false, true)) runCatching { close() }
    }, milliseconds, TimeUnit.MILLISECONDS)
    try {
        return action()
    } finally {
        if (!ended.compareAndSet(false, true)) throw SocketTimeoutException()
        timer.cancel(false)
    }
}

// Close the underlying TCP socket: closing TLS from another thread can wait for a blocked TLS read.
internal class TransferSockets : AutoCloseable {
    private var active: Socket? = null
    private var closed = false

    @Synchronized fun track(socket: Socket): Socket {
        if (closed) {
            socket.close()
            throw IOException("Transfer socket closed.")
        }
        active = socket
        return socket
    }

    override fun close() {
        val socket = synchronized(this) {
            closed = true
            active.also { active = null }
        }
        runCatching { socket?.close() }
    }

    fun wrap(tls: SSLSocketFactory): SSLSocketFactory = object : SSLSocketFactory() {
        override fun getDefaultCipherSuites() = tls.defaultCipherSuites
        override fun getSupportedCipherSuites() = tls.supportedCipherSuites
        override fun createSocket() = track(tls.createSocket())
        override fun createSocket(s: Socket, host: String, port: Int, autoClose: Boolean) =
            tls.createSocket(track(s), host, port, autoClose)
        override fun createSocket(host: String, port: Int) = track(tls.createSocket(host, port))
        override fun createSocket(host: InetAddress, port: Int) = track(tls.createSocket(host, port))
        override fun createSocket(host: String, port: Int, local: InetAddress, localPort: Int) =
            track(tls.createSocket(host, port, local, localPort))
        override fun createSocket(host: InetAddress, port: Int, local: InetAddress, localPort: Int) =
            track(tls.createSocket(host, port, local, localPort))
    }
}

internal class DirectSocket(
    tls: SSLSocketFactory, sockets: TransferSockets, private val address: Endpoint, leg: String, bind: ((Socket) -> Unit)?
) : AutoCloseable {
    private val tcp = directPhase("$leg TCP connect") { sockets.track(Socket()) }
    private val socket: SSLSocket
    private val input: BufferedInputStream

    init {
        try {
            if (bind != null) directPhase("$leg TCP bind") { bind(tcp) }
            directPhase("$leg TCP connect") {
                tcp.connect(InetSocketAddress(address.host, address.port), 2_500)
                tcp.tcpNoDelay = true
            }
            socket = directPhase("$leg TLS handshake") {
                tcp.withDirectDeadline(5_000) {
                    (tls.createSocket(tcp, address.host, address.port, true) as SSLSocket).apply {
                        soTimeout = 5_000
                        startHandshake()
                    }
                }
            }
            input = socket.inputStream.buffered()
        } catch (error: Exception) {
            runCatching { tcp.close() }
            throw error
        }
    }

    fun prepare(token: String, ssid: String, password: String, owner: String) {
        exchange("Send Mac consent request", 5_000) {
            require(Regex("DIRECT-[A-Za-z0-9_-]{2,25}").matches(ssid) &&
                Regex("[A-Za-z0-9]{8,63}").matches(password) && isPrivateIpv4(owner))
            post("direct/prepare", token, ssid, "Content-Length: 1\r\nExpect: 100-continue\r\n" +
                "Connection: close\r\nX-Passphrase: $password\r\nX-Owner: $owner\r\n")
        }
        exchange("Wait for Mac consent", 95_000) { expect(100) }
    }

    fun commit() {
        exchange("Commit Direct handoff", 3_000) {
            send("1")
            expect(202)
        }
    }

    fun lease(token: String, ssid: String) {
        exchange("Claim Direct lease", 3_000) {
            require(Regex("DIRECT-[A-Za-z0-9_-]{2,25}").matches(ssid))
            post("direct/lease", token, ssid, "Content-Length: 0\r\nConnection: Upgrade\r\nUpgrade: perebros-direct\r\n")
            expect(101)
        }
    }

    fun ping() = exchange("Direct heartbeat", 3_000) {
        send("1")
        if (input.read() != '1'.code) throw EOFException()
    }

    private fun <T> exchange(phase: String, milliseconds: Long, action: () -> T): T = directPhase(phase) {
        socket.soTimeout = milliseconds.toInt()
        tcp.withDirectDeadline(milliseconds, action)
    }

    private fun post(path: String, token: String, ssid: String, headers: String) {
        require(validSecret(token))
        send("POST /$path HTTP/1.1\r\nHost: ${address.host}:${address.port}\r\n" +
            "Authorization: Bearer $token\r\nX-Transfer: 1\r\nX-Network: $ssid\r\n$headers\r\n")
    }

    private fun send(value: String) = socket.outputStream.apply {
        write(value.toByteArray(Charsets.US_ASCII))
        flush()
    }

    private fun expect(code: Int) {
        var remaining = 8_192
        fun line(): String = buildString {
            while (remaining-- > 0) {
                val byte = input.read()
                if (byte == '\r'.code && input.read() == '\n'.code) return@buildString
                if (byte !in 32..126) throw EOFException()
                append(byte.toChar())
            }
            throw ProtocolError("Invalid Wi-Fi Direct response from the Mac.")
        }
        val status = line().split(' ', limit = 3)
        wire(status.size == 3 && status[0] == "HTTP/1.1")
        val actual = status[1].toIntOrNull()
        wire(status[1].length == 3 && actual != null && actual in 100..599)
        if (actual != code) throw HttpError(checkNotNull(actual))
        while (line().isNotEmpty()) { }
    }

    override fun close() = tcp.close()
}
