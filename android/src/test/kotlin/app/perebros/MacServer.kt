package app.perebros

import com.sun.net.httpserver.HttpExchange
import com.sun.net.httpserver.HttpsConfigurator
import com.sun.net.httpserver.HttpsServer
import java.io.File
import java.net.InetSocketAddress
import java.nio.file.Files
import java.security.KeyStore
import java.security.MessageDigest
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket

internal class RecordedRequest(exchange: HttpExchange) {
    val method = exchange.requestMethod
    val path = exchange.requestURI.path
    val body = exchange.requestBody.readBytes().decodeToString()
    private val headers = exchange.requestHeaders

    operator fun get(header: String): String? = headers.getFirst(header)
}

internal fun <T> withServer(handler: (HttpExchange) -> Unit, run: (Endpoint, String, List<RecordedRequest>) -> T): T {
    val (tls, pin) = certificate
    val server = HttpsServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    val requests = CopyOnWriteArrayList<RecordedRequest>()
    server.httpsConfigurator = HttpsConfigurator(tls)
    server.createContext("/") { exchange ->
        exchange.use {
            requests.add(RecordedRequest(it))
            handler(it)
        }
    }
    server.start()
    try {
        return run(Endpoint("127.0.0.1", server.address.port), pin, requests)
    } finally {
        server.stop(0)
    }
}

internal fun HttpExchange.answer(status: Int, message: String = "") {
    val data = message.toByteArray()
    sendResponseHeaders(status, if (data.isEmpty()) -1 else data.size.toLong())
    if (data.isNotEmpty()) responseBody.write(data)
}

internal fun wrongPin(pin: String) = (if (pin[0] == '0') "1" else "0") + pin.drop(1)

internal fun withRawMac(serve: (SSLSocket) -> Unit, run: (Endpoint, String) -> Unit) {
    val (tls, pin) = certificate
    tls.serverSocketFactory.createServerSocket().use { server ->
        server.bind(InetSocketAddress("127.0.0.1", 0))
        server.soTimeout = 3_000
        val task = FutureTask {
            (server.accept() as SSLSocket).use { socket ->
                socket.soTimeout = 3_000
                serve(socket)
            }
        }
        Thread(task, "Pinned Mac test server").apply { isDaemon = true; start() }
        run(Endpoint("127.0.0.1", server.localPort), pin)
        task.get(4, TimeUnit.SECONDS)
    }
}

// Reuse the key, not the server or request history, across tests.
private val certificate by lazy {
    val directory = Files.createTempDirectory("perebros-protocol-test").toFile()
    try {
        val password = "fixturepass"
        val store = generateCertificate(directory.resolve("tls.p12"), password)
        val keys = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
        keys.init(store, password.toCharArray())
        val pin = MessageDigest.getInstance("SHA-256").digest(store.getCertificate("mac").encoded)
            .joinToString("") { "%02x".format(it) }
        SSLContext.getInstance("TLS").apply { init(keys.keyManagers, null, null) } to pin
    } finally {
        directory.deleteRecursively()
    }
}

private fun generateCertificate(file: File, password: String): KeyStore {
    val keytool = File(System.getProperty("java.home"), "bin/keytool")
    val process = ProcessBuilder(keytool.path, "-genkeypair", "-alias", "mac", "-keyalg", "EC",
        "-dname", "CN=localhost.invalid", "-keystore", file.path, "-storepass", password,
        "-validity", "2").redirectErrorStream(true).start()
    val message = process.inputStream.bufferedReader().use { it.readText() }
    check(process.waitFor() == 0) { message }
    return KeyStore.getInstance(file, password.toCharArray())
}
