package app.perebros

import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import org.junit.Assert.*
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.io.IOException

class ProtocolTest {
    private val id = "e".repeat(32)

    @Test fun enrollmentRejectsAmbiguousAndMalformedLinks() {
        val pin = "a".repeat(64)
        val valid = "perebros://192.168.1.23:65535/$pin/abc123"
        val parsed = requireNotNull(Enrollment.parse(valid))
        assertEquals(Endpoint("192.168.1.23", 65535), parsed.address)
        assertEquals(pin, parsed.pin)
        assertEquals("abc123", parsed.code)
        for (link in listOf(valid + "?x=1", valid + "#x", valid + "/", valid.replace("65535", "65536"),
            valid.replace("192.168.1.23", "192.168.01.23"), valid.replace("192.168.1.23", "192.168.1.256"),
            valid.replace("192.168.1.23", "evil@192.168.1.23"), valid.replace(pin, pin.uppercase()),
            valid.replace("abc123", "%0d%0aAuthorization"), "https://192.168.1.23:443/$pin/abc123")) {
            assertNull(link, Enrollment.parse(link))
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
        val pin = "a".repeat(64)
        val saved = Endpoint("192.168.1.23", 5000)
        val current = saved.copy(port = 5001)
        val peer = Peer(saved, pin, "bearer")
        val hints = listOf(
            wrongPin(pin) to saved.copy(host = "192.168.1.24"),
            pin to current, pin to current.copy(), pin to saved
        )
        assertEquals(listOf(current, saved), candidateEndpoints(peer, hints))
        assertEquals(listOf(saved), candidateEndpoints(peer, emptyList()))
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
        withServer({ request ->
            when (request.requestURI.path) {
                "/pair" -> request.answer(200, """{"token":"test-bearer"}""")
                "/state" -> {
                    request.responseHeaders.add("Location", "/must-not-follow")
                    request.answer(302)
                }
                else -> request.answer(404)
            }
        }) { endpoint, pin, requests ->
            val mac = PinnedMac(pin)
            val token = mac.pair(endpoint, "pair-code")
            assertEquals(302, assertThrows(HttpError::class.java) { mac.files(endpoint, token) }.status)
            assertThrows(IOException::class.java) { PinnedMac(wrongPin(pin)).pair(endpoint, "never-send-this") }
            assertEquals(listOf("POST /pair", "GET /state"), requests.map { "${it.method} ${it.path}" })
            assertEquals(listOf(null, "Bearer test-bearer"), requests.map { it["Authorization"] })
            assertEquals(listOf("pair-code", null), requests.map { it["X-Pair-Code"] })
            assertEquals(listOf("1", null), requests.map { it["X-Transfer"] })
            assertTrue(requests.all { it.body.isEmpty() })
        }
    }

    @Test fun uploadChecksCommittedOffsetAndUsesSameIdForRemainingBytesAndEmptyFile() {
        var offset = 0
        withServer({ req ->
            val range = req.requestHeaders.getFirst("Content-Range")
            when {
                req.requestURI.path == "/uploads/$id" -> req.answer(200, """{"offset":$offset,"complete":${offset == 4}}""")
                req.requestURI.path != "/upload" -> req.answer(404)
                range == "bytes */0" -> req.answer(200, """{"offset":0,"complete":true}""")
                range == "bytes $offset-${offset + 1}/4" -> {
                    offset += 2
                    req.answer(200, """{"offset":$offset,"complete":${offset == 4}}""")
                }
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
            val uploads = requests.filter { it.method == "POST" }
            assertEquals("%C3%A9t%C3%A9%20%2B.jpg", uploads.first()["X-Filename"])
            assertTrue(uploads.all { it["X-Transfer"] == "1" && it["Authorization"] == "Bearer test-bearer" })
            assertEquals(listOf(id, id, id, emptyId), uploads.map { it["X-Upload-Id"] })
            assertEquals(listOf("ab", "xx", "cd", ""), uploads.map { it.body })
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
                corruptRange = false
                req.answer(206, "cd")
            }
        }) { endpoint, pin, requests ->
            val output = ByteArrayOutputStream()
            val mac = PinnedMac(pin)
            assertThrows(IOException::class.java) { mac.download(endpoint, "bearer", id, 0, 4, output) {} }
            assertEquals("ab", output.toString("UTF-8"))
            assertThrows(ProtocolError::class.java) { mac.download(endpoint, "bearer", id, 2, 4, output) {} }
            assertEquals("ab", output.toString("UTF-8"))
            mac.download(endpoint, "bearer", id, 2, 4, output) {}
            assertEquals("abcd", output.toString("UTF-8"))
            assertEquals(listOf(null, "bytes=2-", "bytes=2-"), requests.map { it["Range"] })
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
            fun direct(ssid: String = "DIRECT-PR-Perebros", password: String = "password123", owner: String = "192.168.49.1") =
                mac.direct(endpoint, "bearer", ssid, password, owner)
            assertThrows(IllegalArgumentException::class.java) { direct(ssid = "invalid") }
            assertThrows(IllegalArgumentException::class.java) { direct(password = "xx") }
            for (owner in listOf("192.168.49.0", "172.32.0.1", "8.8.8.8")) {
                assertThrows(IllegalArgumentException::class.java) { direct(owner = owner) }
            }
            direct()
            mac.restore(endpoint, "bearer")
            assertEquals(listOf("/state", "/speed/4000000", "/direct", "/restore"), requests.map { it.path })
            assertEquals(listOf(null, null, "1", "1"), requests.map { it["X-Transfer"] })
        }
    }
}
