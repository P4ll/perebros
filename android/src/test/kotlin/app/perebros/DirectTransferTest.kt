package app.perebros

import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.DatagramPacket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.net.SocketTimeoutException
import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutionException
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import javax.net.ssl.SSLException
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLSocket

class DirectTransferTest {
    private val id = "a".repeat(32)
    private val remote = "b".repeat(32)
    private val token = "test-bearer"
    private val network = "DIRECT-PR-Perebros"
    private class Switch : RuntimeException()

    @Test fun pinnedLanSocketCanWaitForGroupWithoutSendingHeadersOrPrematureCommit() {
        for (commit in listOf(false, true)) {
            val idle = CountDownLatch(1)
            withRawMac({ socket ->
                socket.startHandshake()
                val input = socket.inputStream.buffered()
                socket.soTimeout = 100
                assertThrows(SocketTimeoutException::class.java) { input.read() }
                socket.soTimeout = 3_000
                idle.countDown()
                val head = input.head()
                assertTrue(head.startsWith("POST /direct/prepare HTTP/1.1\r\n"))
                assertTrue(head.contains("Authorization: Bearer $token\r\n"))
                assertTrue(head.contains("Expect: 100-continue\r\n"))
                assertTrue(head.contains("X-Network: $network\r\n"))
                assertTrue(head.contains("Content-Length: 1\r\n"))
                socket.soTimeout = 100
                assertThrows(SocketTimeoutException::class.java) { input.read() }
                socket.soTimeout = 3_000
                socket.send("HTTP/1.1 100 Continue\r\n\r\n")
                if (commit) {
                    assertEquals('1'.code, input.read())
                    socket.send("HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                } else {
                    assertEquals(-1, input.closedByte())
                }
            }) { address, pin ->
                TransferSockets().use { sockets ->
                    PinnedMac(pin).directSocket(sockets, address).use {
                        assertTrue("The pinned connection must be idle before group readiness", idle.await(2, TimeUnit.SECONDS))
                        it.prepare(token, network, "password123", "192.168.49.1")
                        if (commit) it.commit()
                    }
                }
            }
        }
    }

    @Test fun rejectionAndOldMacNeverGetACommit() {
        for (status in listOf(403, 404)) {
            withRawMac({ socket ->
                val input = socket.inputStream.buffered()
                assertTrue(input.head().startsWith("POST /direct/prepare "))
                socket.send("HTTP/1.1 $status Rejected\r\nContent-Length: 0\r\n\r\n")
                assertEquals(-1, input.closedByte())
            }) { address, pin ->
                TransferSockets().use { sockets ->
                    PinnedMac(pin).directSocket(sockets, address).use {
                        val error = assertThrows(DirectFailure::class.java) {
                            it.prepare(token, network, "password123", "192.168.49.1")
                        }
                        assertEquals("Wait for Mac consent: HTTP $status", error.message)
                    }
                }
            }
        }
    }

    @Test fun wrongMacPinFailsBeforeConsentAndReportsOnlyTlsPhase() {
        withRawMac({ socket ->
            assertThrows(IOException::class.java) { socket.startHandshake() }
        }) { address, pin ->
            TransferSockets().use { sockets ->
                val failure = assertThrows(DirectFailure::class.java) {
                    PinnedMac(wrongPin(pin)).directSocket(sockets, address)
                }
                assertEquals("LAN TLS handshake: SSLHandshakeException", failure.message)
                assertTrue(failure.cause is SSLHandshakeException)
            }
        }
    }

    @Test fun cancellingBeforeTheGroupIsReadyClosesIdleTlsWithoutSendingConsent() {
        withRawMac({ socket ->
            socket.startHandshake()
            assertEquals(-1, socket.inputStream.closedByte())
        }) { address, pin ->
            TransferSockets().use { sockets ->
                PinnedMac(pin).directSocket(sockets, address).use {
                    sockets.close()
                    val error = assertThrows(DirectFailure::class.java) {
                        it.prepare(token, network, "password123", "192.168.49.1")
                    }
                    assertTrue(error.message!!.startsWith("Send Mac consent request: "))
                }
            }
        }
    }

    @Test fun deadlineClosesTheUnderlyingSocketEvenWithoutAnOsReadTimeout() {
        val loopback = InetAddress.getLoopbackAddress()
        ServerSocket(0, 1, loopback).use { listener ->
            Socket(loopback, listener.localPort).use { client ->
                listener.accept().use { server ->
                    server.soTimeout = 2_000
                    val work = FutureTask { client.withDirectDeadline(150) { client.getInputStream().read() } }
                    Thread(work).apply { isDaemon = true; start() }
                    assertEquals(-1, server.getInputStream().read())
                    val error = assertThrows(ExecutionException::class.java) { work.get(2, TimeUnit.SECONDS) }
                    assertTrue(error.cause is SocketTimeoutException)
                }
            }
        }
    }

    @Test fun clientIpv4IsUsableWithoutUdpAndUnrelatedAddressesAreNotProbed() {
        val owner = InetAddress.getByName("192.168.49.1") as Inet4Address
        val candidate = InetAddress.getByName("192.168.49.38")
        val hints = DirectHints(owner, 7123)
        val expected = Endpoint("192.168.49.38", 7123)
        assertEquals(expected, hints.client(candidate))
        for (address in listOf(null, owner, InetAddress.getByName("192.168.50.38"), InetAddress.getByName("fe80::17"))) {
            assertNull(hints.client(address))
        }
        fun packet(body: String, from: InetAddress = candidate): DatagramPacket {
            val bytes = "--$body".toByteArray()
            return DatagramPacket(bytes, 2, bytes.size - 2, from, 4242)
        }
        assertEquals(expected, hints.announcement(packet("Perebros/1 7123")))
        assertNull(hints.announcement(packet("Perebros/1 7124")))
        assertNull(hints.announcement(packet("Perebros/1 7123", owner)))
    }

    @Test fun closingThePinnedDirectLeaseStopsHeartbeats() {
        withRawMac({ socket ->
            val input = socket.inputStream.buffered()
            val head = input.head()
            assertTrue(head.startsWith("POST /direct/lease HTTP/1.1\r\n"))
            assertTrue(head.contains("Upgrade: perebros-direct\r\n"))
            assertTrue(head.contains("X-Network: $network\r\n"))
            socket.send("HTTP/1.1 101 Switching Protocols\r\nUpgrade: perebros-direct\r\n\r\n")
            assertEquals('1'.code, input.read())
            socket.send("1")
            assertEquals(-1, input.closedByte())
        }) { address, pin ->
            TransferSockets().use { sockets ->
                var bound = false
                PinnedMac(pin).directSocket(sockets, address, "Direct") { raw ->
                    assertFalse(raw.isConnected)
                    raw.bind(InetSocketAddress(InetAddress.getByName(address.host), 0))
                    bound = true
                }.use {
                    it.lease(token, network)
                    it.ping()
                    assertTrue(bound)
                    sockets.close()
                }
            }
        }
    }

    @Test fun pauseClosesPendingConsentAndBlockedDownloadWithoutWaitingForResponse() {
        for (request in listOf("POST /direct/prepare", "GET /files/$remote")) {
            val seen = CountDownLatch(1)
            withRawMac({ socket ->
                val input = socket.inputStream.buffered()
                assertTrue(input.head().startsWith(request))
                seen.countDown()
                assertEquals(-1, input.closedByte())
            }) { address, pin ->
                TransferSockets().use { sockets ->
                    val mac = PinnedMac(pin, sockets)
                    val call = FutureTask {
                        if (request.startsWith("POST")) mac.directSocket(sockets, address).use {
                            it.prepare(token, network, "password123", "192.168.49.1")
                        } else mac.download(address, token, remote, 0, 9, java.io.ByteArrayOutputStream()) {}
                    }
                    Thread(call).apply { isDaemon = true; start() }
                    assertTrue(seen.await(2, TimeUnit.SECONDS))
                    sockets.close()
                    val failure = assertThrows(ExecutionException::class.java) { call.get(2, TimeUnit.SECONDS) }
                    assertTrue("${failure.cause}", failure.cause is IOException)
                }
            }
        }
    }

    @Test fun uploadHandoffUsesAckAndLostFinalResponseDoesNotUploadTwice() = withPart { file ->
        val data = ByteArray(CHUNK + 2) { if (it < CHUNK) 'a'.code.toByte() else 'z'.code.toByte() }
        file.writeBytes(data)
        val committed = AtomicInteger()
        fun body(request: com.sun.net.httpserver.HttpExchange, lostAck: Boolean) {
            if (request.requestMethod == "GET") {
                val offset = committed.get()
                request.answer(200, """{"offset":$offset,"complete":${offset == data.size}}""")
                return
            }
            val offset = committed.addAndGet(request.requestHeaders.getFirst("Content-Length").toInt())
            if (lostAck) {
                request.sendResponseHeaders(200, 64)
                request.responseBody.write('{'.code)
            } else request.answer(200, """{"offset":$offset,"complete":false}""")
        }
        withServer({ body(it, false) }) { lan, pin, lanRequests ->
            val job = Job(id, pin, "upload.bin", data.size.toLong(), null)
            val mac = PinnedMac(pin)
            var preparations = 0
            fun send(address: Endpoint, handoff: () -> Unit) {
                val saved = mac.offset(address, token, id)
                var progress = saved.bytes
                sendUpload(mac, address, token, job, saved, file, {}, {
                    assertEquals(lan, it)
                    assertTrue(progress > saved.bytes)
                    preparations++
                }, handoff) { done, _ -> progress = done }
            }
            assertThrows(Switch::class.java) { send(lan) { throw Switch() } }
            assertEquals(1, preparations)
            val tail = withServer({ body(it, true) }) { direct, _, directRequests ->
                assertThrows(IOException::class.java) { send(direct) { fail("Final chunk cannot switch") } }
                val sent = directRequests.last()
                assertEquals("bytes $CHUNK-${CHUNK + 1}/${data.size}", sent["Content-Range"])
                assertEquals(id, sent["X-Upload-Id"])
                sent.body
            }
            send(lan) { fail("A completed upload cannot switch") }
            assertEquals(listOf("GET", "POST", "GET"), lanRequests.map { it.method })
            assertEquals(CHUNK, lanRequests[1].body.length)
            assertTrue(data.contentEquals((lanRequests[1].body + tail).toByteArray()))
        }
    }

    @Test fun downloadHandsOffSavedPrefixAndUsesNewLanAddressAfterDirectDrops() = withPart { part ->
        withServer({ req ->
            req.sendResponseHeaders(200, 6)
            req.responseBody.write("ab".toByteArray())
        }) { lan, pin, lanRequests ->
            val job = Job(id, pin, "download.bin", 6, remote)
            val mac = PinnedMac(pin)
            fun receive(address: Endpoint, prepare: (Endpoint) -> Unit = {}, handoff: () -> Unit) {
                receiveDownload(mac, address, token, job, remote, part, prepare, handoff) { _, _ -> }
            }
            var prepared = false
            assertThrows(Switch::class.java) {
                receive(lan, { endpoint ->
                    assertEquals(lan, endpoint)
                    assertEquals("ab", part.readText())
                    prepared = true
                }) { throw Switch() }
            }
            assertTrue(prepared)
            assertEquals("ab", part.readText())
            withServer({ req ->
                req.responseHeaders.add("Content-Range", "bytes 2-5/6")
                req.sendResponseHeaders(206, 4)
                req.responseBody.write("cd".toByteArray())
            }) { direct, _, requests ->
                assertThrows(IOException::class.java) { receive(direct) {} }
                assertEquals("bytes=2-", requests.single()["Range"])
                assertEquals(id, requests.single()["X-Download-Id"])
            }
            assertEquals("abcd", part.readText())
            withServer({ req ->
                req.responseHeaders.add("Content-Range", "bytes 4-5/6")
                req.answer(206, "ef")
            }) { restored, _, requests ->
                receive(restored, { fail("Last bytes must not prepare Direct") }) { fail("Last bytes must not open a Direct link") }
                receive(restored, { fail("A completed download cannot prepare Direct") }) { fail("A completed download cannot switch") }
                assertEquals("bytes=4-", requests.single()["Range"])
                assertEquals(id, requests.single()["X-Download-Id"])
            }
            assertEquals(null, lanRequests.single()["Range"])
            assertEquals("abcdef", part.readText())
        }
    }

    private fun withPart(run: (File) -> Unit) {
        val file = Files.createTempFile("perebros-transfer", ".part").toFile()
        try { run(file) } finally { file.delete() }
    }

    private fun SSLSocket.send(value: String) = outputStream.run { write(value.toByteArray()); flush() }

    private fun InputStream.head(): String = buildString {
        while (!endsWith("\r\n\r\n")) {
            val byte = read()
            check(byte >= 0 && length < 8_192)
            append(byte.toChar())
        }
    }

    private fun InputStream.closedByte() = try { read() } catch (_: SSLException) { -1 } catch (_: SocketException) { -1 }
}
