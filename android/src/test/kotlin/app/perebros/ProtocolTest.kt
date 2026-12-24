package app.perebros

import com.sun.net.httpserver.HttpExchange
import com.sun.net.httpserver.HttpsConfigurator
import com.sun.net.httpserver.HttpsServer
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import org.junit.Assert.*
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.InetSocketAddress
import java.nio.file.Files
import java.security.KeyStore
import java.security.MessageDigest
import java.util.concurrent.CopyOnWriteArrayList
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext

class ProtocolTest {
    private val id = "e".repeat(32)

    @Test fun enrollmentRejectsAmbiguousAndMalformedLinks() {
        val pin = "a".repeat(64)
        val valid = "perebros://192.168.1.23:65535/$pin/abc123"
        val parsed = requireNotNull(Enrollment.parse(valid))
        assertEquals("192.168.1.23", parsed.address.host)
        assertEquals(65535, parsed.address.port)
        assertEquals(pin, parsed.pin)
        assertEquals("abc123", parsed.code)
        for (link in listOf(valid + "?x=1", valid + "#x", valid + "/", valid.replace("65535", "65536"),
            valid.replace("192.168.1.23", "192.168.01.23"), valid.replace("192.168.1.23", "192.168.1.256"),
            valid.replace("192.168.1.23", "evil@192.168.1.23"), valid.replace(pin, pin.uppercase()),
            valid.replace("abc123", "%0d%0aAuthorization"), "https://192.168.1.23:443/$pin/abc123")) {
            assertNull(link, Enrollment.parse(link))
        }
        assertTrue(isPrivateIpv4("192.168.49.1"))
        assertFalse(isPrivateIpv4("192.168.49.0"))
        assertFalse(isPrivateIpv4("172.32.0.1"))
        for (name in listOf("../secret", "mac:name", "hello\nworld", "..", "x".repeat(256))) {
            assertThrows(ProtocolError::class.java) { safeName(name) }
        }
    }

    @Test fun cameraPrefersPairingAndNeverOpensUnrelatedLinks() {
        val reader = MacQrReader()
        fun scan(vararg links: String): MacQr? {
            val width = 960
            val height = 480
            val pixels = ByteArray(width * height) { -1 }
            for ((i, link) in links.withIndex()) {
                val qr = QRCodeWriter().encode(link, BarcodeFormat.QR_CODE, 360, 360)
                for (y in 0 until qr.height) for (x in 0 until qr.width) {
                    if (qr[x, y]) pixels[(y + 60) * width + i * 480 + x + 60] = 0
                }
            }
            return reader.read(pixels, width, height)
        }
        val host = "192.168.10.108:61552"
        val browser = "http://$host/$id/"
        val pair = "perebros://$host/${"a".repeat(64)}/$id"
        assertNull(scan())
        assertEquals(browser, (scan(browser) as MacQr.Browser).link)
        assertEquals(pair, (scan(pair) as MacQr.Pairing).link)
        assertEquals(pair, (scan(browser, pair) as MacQr.Pairing).link)
        assertEquals(pair, (scan(pair, browser) as MacQr.Pairing).link)
        for (outside in listOf("https://example.org", browser + "?next=elsewhere",
            "http://8.8.8.8:80/$id/", "http://192.168.10.108:65536/$id/", "http://$host/other/")) {
            assertEquals(MacQr.Unknown, scan(outside))
        }
    }

    @Test fun discoveryFindsRestartedMacWithSamePinOnNewPortAndKeepsOldFallback() {
        withServer({ it.answer(200, """{"files":[]}""") }) { newAddress, pin, requests ->
            val oldAddress = Endpoint(newAddress.host, if (newAddress.port == 1) 2 else 1)
            val wrongPin = (if (pin[0] == '0') "1" else "0") + pin.drop(1)
            val peer = Peer(oldAddress, pin, "bearer")
            val choices = candidateEndpoints(peer, listOf(
                wrongPin to Endpoint("127.0.0.2", newAddress.port), pin to newAddress,
                pin to newAddress.copy(), pin to oldAddress
            ))
            assertEquals(listOf(newAddress, oldAddress), choices)
            assertEquals(emptyList<RemoteFile>(), PinnedMac(pin).files(choices.first(), peer.token))
            assertEquals("Bearer bearer", requests.single().authorization)
            assertEquals(listOf(oldAddress), candidateEndpoints(peer, emptyList()))
        }
    }

    @Test fun resumedSpeedCountsOnlyNewBytesAndEstimatesRemainingFile() {
        val resumed = CopyRate(offset = 4_000_000, started = 10_000_000_000)
        assertNull(resumed.sample(4_000_000, 12_000_000, now = 10_200_000_000))
        assertNull(resumed.sample(5_000_000, 12_000_000, now = 10_000_000_000))
        val measured = requireNotNull(resumed.sample(6_000_000, 12_000_000, now = 11_000_000_000))
        assertEquals(2_000_000.0, measured.bytesPerSecond, 0.001)
        assertEquals(3L, measured.secondsLeft)
        assertEquals("2.00 MB/s · ~3s left", measured.label())
        assertNull(resumed.sample(12_000_000, 12_000_000, now = 14_000_000_000))

        val nextBlock = CopyRate(offset = 8_000_000, started = 15_000_000_000)
        val slower = requireNotNull(nextBlock.sample(8_500_000, 12_000_000, now = 16_000_000_000))
        assertEquals(500_000.0, slower.bytesPerSecond, 0.001)
        assertEquals(7L, slower.secondsLeft)
    }

    @Test fun correctLeafPairsAndAuthenticatesButWrongPinAndRedirectCannotSendCredentials() {
        withServer({ req -> when (req.requestURI.path) {
            "/pair" -> req.answer(200, "{\"token\":\"test-bearer\"}")
            "/state" -> { req.responseHeaders.add("Location", "/must-not-follow"); req.answer(302) }
            else -> req.answer(404)
        } }) { endpoint, pin, requests ->
            val mac = PinnedMac(pin)
            assertEquals("test-bearer", mac.pair(endpoint, "pair-code"))
            assertEquals(302, assertThrows(HttpError::class.java) { mac.files(endpoint, "test-bearer") }.status)
            val changed = (if (pin[0] == '0') "1" else "0") + pin.drop(1)
            assertThrows(IOException::class.java) { PinnedMac(changed).pair(endpoint, "never-send-this") }
            assertEquals(listOf(
                Request("POST", "/pair", null, "1", "pair-code", null, null, null, ""),
                Request("GET", "/state", "Bearer test-bearer", null, null, null, null, null, "")
            ), requests)
        }
    }

    @Test fun uploadChecksCommittedOffsetAndUsesSameIdForRemainingBytesAndEmptyFile() {
        var offset = 0
        withServer({ req ->
            val range = req.requestHeaders.getFirst("Content-Range")
            when {
                req.requestURI.path == "/uploads/$id" -> req.answer(200, "{\"offset\":$offset,\"complete\":${offset == 4}}")
                range == "bytes 0-1/4" -> { offset = 2; req.answer(200, "{\"offset\":2,\"complete\":false}") }
                range == "bytes 2-3/4" -> { offset = 4; req.answer(200, "{\"offset\":4,\"complete\":true}") }
                range == "bytes */0" -> req.answer(200, "{\"offset\":0,\"complete\":true}")
                else -> req.answer(409)
            }
        }) { endpoint, pin, requests ->
            val mac = PinnedMac(pin)
            val token = "test-bearer"
            val name = "été +.jpg"
            assertEquals(Offset(0, false), mac.offset(endpoint, token, id))
            assertEquals(Offset(2, false), mac.upload(endpoint, token, id, name, 0, 4, 2) { it.write("ab".toByteArray()) })
            val resumed = PinnedMac(pin).offset(endpoint, token, id)
            assertEquals(Offset(2, false), resumed)
            val conflict = assertThrows(HttpError::class.java) {
                mac.upload(endpoint, token, id, name, 1, 4, 2) { it.write("xx".toByteArray()) }
            }
            assertEquals(409, conflict.status)
            assertEquals(Offset(4, true), mac.upload(endpoint, token, id, name, resumed.bytes, 4, 2) { it.write("cd".toByteArray()) })
            val emptyId = "f".repeat(32)
            assertEquals(Offset(0, true), mac.upload(endpoint, token, emptyId, "empty", 0, 0, 0) {})
            val first = requests.first { it.method == "POST" }
            assertEquals("%C3%A9t%C3%A9%20%2B.jpg", first.filename)
            assertEquals("1", first.transfer)
            assertEquals("Bearer test-bearer", first.authorization)
            assertEquals(listOf(id, id, id, emptyId), requests.filter { it.method == "POST" }.map { it.uploadId })
            assertEquals(listOf("ab", "xx", "cd", ""), requests.filter { it.method == "POST" }.map { it.body })
        }
    }

    @Test fun downloadResumesAfterShortReadAndNeverAppendsWrongRange() {
        var corruptRange = true
        withServer({ req ->
            if (req.requestHeaders.getFirst("Range") == null) {
                req.sendResponseHeaders(200, 4)
                req.responseBody.write("ab".toByteArray())
            } else {
                req.responseHeaders.add("Content-Range", if (corruptRange) "bytes 1-2/4" else "bytes 2-3/4")
                req.answer(206, "cd")
            }
        }) { endpoint, pin, requests ->
            val output = ByteArrayOutputStream()
            val mac = PinnedMac(pin)
            assertThrows(IOException::class.java) { mac.download(endpoint, "bearer", id, 0, 4, output) {} }
            assertEquals("ab", output.toString("UTF-8"))
            assertThrows(ProtocolError::class.java) { mac.download(endpoint, "bearer", id, 2, 4, output) {} }
            assertEquals("ab", output.toString("UTF-8"))
            corruptRange = false
            mac.download(endpoint, "bearer", id, 2, 4, output) {}
            assertEquals("abcd", output.toString("UTF-8"))
            assertEquals(listOf(null, "bytes=2-", "bytes=2-"), requests.map { it.range })
        }
    }

    @Test fun endpointsMeasureAndControlDirectOnlyWithValidatedHeaders() {
        withServer({ req ->
            when (req.requestURI.path) {
                "/state" -> req.answer(200, """{"files":[{"id":"$id","name":"latest.txt","size":4}]}""")
                "/speed/4000000" -> {
                    req.sendResponseHeaders(200, 4_000_000)
                    val block = ByteArray(8000)
                    repeat(500) { req.responseBody.write(block) }
                }
                "/direct" -> {
                    val valid = req.requestHeaders.getFirst("X-Network") == "DIRECT-PR-Perebros" &&
                        req.requestHeaders.getFirst("X-Passphrase") == "password123" &&
                        req.requestHeaders.getFirst("X-Owner") == "192.168.49.1"
                    req.answer(if (valid) 202 else 400)
                }
                "/restore" -> req.answer(202)
                else -> req.answer(404)
            }
        }) { endpoint, pin, requests ->
            val mac = PinnedMac(pin)
            assertEquals(listOf(RemoteFile(id, "latest.txt", 4)), mac.files(endpoint, "bearer"))
            assertTrue(mac.speed(endpoint, "bearer") > 0.0)
            assertThrows(IllegalArgumentException::class.java) { mac.direct(endpoint, "bearer", "invalid", "xx", "8.8.8.8") }
            mac.direct(endpoint, "bearer", "DIRECT-PR-Perebros", "password123", "192.168.49.1")
            mac.restore(endpoint, "bearer")
            assertEquals(listOf("/state", "/speed/4000000", "/direct", "/restore"), requests.map { it.path })
            assertEquals(listOf(null, null, "1", "1"), requests.map { it.transfer })
        }
    }

    private data class Request(val method: String, val path: String, val authorization: String?, val transfer: String?,
                               val pairCode: String?, val uploadId: String?, val filename: String?, val range: String?, val body: String)

    private fun withServer(handler: (HttpExchange) -> Unit, run: (Endpoint, String, List<Request>) -> Unit) {
        val (tls, pin) = fixture
        val server = HttpsServer.create(InetSocketAddress("127.0.0.1", 0), 0)
        server.httpsConfigurator = HttpsConfigurator(tls)
        val requests = CopyOnWriteArrayList<Request>()
        server.createContext("/") { req ->
            req.use {
                val headers = it.requestHeaders
                requests.add(Request(it.requestMethod, it.requestURI.path, headers.getFirst("Authorization"),
                    headers.getFirst("X-Transfer"), headers.getFirst("X-Pair-Code"), headers.getFirst("X-Upload-Id"),
                    headers.getFirst("X-Filename"), headers.getFirst("Range"), String(it.requestBody.readBytes(), Charsets.UTF_8)))
                handler(it)
            }
        }
        server.start()
        try { run(Endpoint("127.0.0.1", server.address.port), pin, requests) } finally { server.stop(0) }
    }

    private fun HttpExchange.answer(status: Int, message: String = "") {
        val data = message.toByteArray()
        sendResponseHeaders(status, if (data.isEmpty()) -1 else data.size.toLong())
        if (data.isNotEmpty()) responseBody.write(data)
    }

    companion object {
        private val fixture: Pair<SSLContext, String> by lazy {
            val directory = Files.createTempDirectory("perebros-protocol-test").toFile()
            val keystore = directory.resolve("tls.p12")
            try {
                val password = "fixturepass".toCharArray()
                val keytool = java.io.File(System.getProperty("java.home"), "bin/keytool")
                val generate = ProcessBuilder(keytool.path, "-genkeypair", "-alias", "mac", "-keyalg", "EC",
                    "-dname", "CN=localhost.invalid", "-keystore", keystore.path, "-storepass", String(password),
                    "-validity", "2").redirectErrorStream(true).start()
                val message = String(generate.inputStream.readBytes())
                check(generate.waitFor() == 0) { message }
                val store = KeyStore.getInstance(keystore, password)
                val keys = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply { init(store, password) }
                val pin = MessageDigest.getInstance("SHA-256").digest(store.getCertificate("mac").encoded)
                    .joinToString("") { "%02x".format(it) }
                SSLContext.getInstance("TLS").apply { init(keys.keyManagers, null, null) } to pin
            } finally { directory.deleteRecursively() }
        }
    }
}
