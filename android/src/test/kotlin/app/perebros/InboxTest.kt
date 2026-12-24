package app.perebros

import org.junit.Assert.*
import org.junit.Test
import java.io.IOException

class InboxTest {
    private val publicId = "1".repeat(32)
    private val ownFile = "2".repeat(32)
    private val otherFile = "3".repeat(32)
    private val ownTarget = "ba7816bf8f01cfea414140de5dae2223"
    private val otherTarget = "f".repeat(32)

    @Test fun authenticatesAddressedStateAndNeverRevealsOtherPhonesItems() {
        withServer({ request ->
            when (request.requestURI.path) {
                "/pair" -> request.answer(200, """{"token":"abc"}""")
                "/state" -> request.answer(200, """{
                    "files":[{"id":"$publicId","name":"public.txt","size":1},
                             {"id":"$ownFile","name":"mine.png","size":9,"target":"$ownTarget"},
                             {"id":"$otherFile","name":"private.txt","size":15,"target":"$otherTarget"}],
                    "messages":[{"id":"$ownFile","text":"private for me","from":"Mac","target":"$ownTarget"},
                                {"id":"$publicId","text":"public","from":"Browser"},
                                {"id":"$otherFile","text":"private for another phone","from":"Mac","target":"$otherTarget"}]
                }""")
                else -> request.answer(404)
            }
        }) { address, pin, requests ->
            val client = PinnedMac(pin)
            val token = client.pair(address, "qr", "Élan +")
            val state = client.state(address, token, "Élan +")
            assertEquals(listOf(RemoteFile(publicId, "public.txt", 1), RemoteFile(ownFile, "mine.png", 9, ownTarget)), state.files)
            assertEquals(listOf(RemoteMessage(ownFile, "private for me", "Mac", ownTarget),
                RemoteMessage(publicId, "public", "Browser", null)), state.messages)
            assertEquals(listOf("%C3%89lan%20%2B", "%C3%89lan%20%2B"), requests.map { it["X-Device-Name"] })
            assertEquals(listOf(null, "Bearer abc"), requests.map { it["Authorization"] })
        }
    }

    @Test fun postsExactTextOnlyToMacAndRejectsInvalidUtf8ByteLengths() {
        withServer({ it.answer(204) }) { address, pin, requests ->
            val client = PinnedMac(pin)
            val maximum = "é".repeat(32_768)
            for (invalid in listOf("", "${maximum}x", "\ud800")) {
                assertThrows(ProtocolError::class.java) { client.sendText(address, "abc", invalid) }
            }
            val message = "  hello 📐\nhttps://example.org/a?q=1  "
            client.sendText(address, "abc", message)
            client.sendText(address, "abc", maximum)
            assertEquals(listOf(message, maximum), requests.map { it.body })
            assertTrue(requests.all { it.method == "POST" && it.path == "/text" &&
                it["Authorization"] == "Bearer abc" && it["X-Transfer"] == "1" && it["X-Target"] == null })
        }
    }

    @Test fun clipboardFetchesFreshPrivateTextAndNeverFallsBackOnDenial() {
        val text = "  Привет\nhttps://example.org  "
        val maximum = "é".repeat(32_768)
        val replies = listOf(text, maximum, "${maximum}x", "  ").iterator()
        withServer({ request ->
            if (replies.hasNext()) request.answer(200, replies.next()) else request.answer(403, "denied")
        }) { address, pin, requests ->
            val client = PinnedMac(pin)
            fun copy() = client.clipboard(address, "abc")
            assertEquals(text, copy())
            assertEquals(maximum, copy())
            assertThrows("oversized", ProtocolError::class.java) { copy() }
            assertThrows("blank", ProtocolError::class.java) { copy() }
            assertEquals(403, assertThrows(HttpError::class.java) { copy() }.status)
            assertTrue(requests.all { it.method == "POST" && it.path == "/clipboard" &&
                it["Authorization"] == "Bearer abc" && it["X-Transfer"] == "1" && it.body.isEmpty() })
        }
    }

    @Test fun previewUsesPinnedClosedRangesAndRejectsWrongRangesAndRedirects() {
        val ranges = listOf("bytes 2-4/9", "bytes 1-3/9").iterator()
        withServer({ request ->
            if (ranges.hasNext()) {
                request.responseHeaders.add("Content-Range", ranges.next())
                request.answer(206, if (ranges.hasNext()) "cat" else "bad")
            } else {
                request.responseHeaders.add("Location", "/not-a-preview")
                request.answer(302)
            }
        }) { address, pin, requests ->
            val client = PinnedMac(pin)
            val bytes = "xxxxx".toByteArray()
            fun preview(mac: PinnedMac = client) = mac.readRange(address, "abc", ownFile, 2, 9, bytes, 1, 3)
            preview()
            assertEquals("xcatx", bytes.decodeToString())
            assertThrows(ProtocolError::class.java) { preview() }
            assertEquals(302, assertThrows(HttpError::class.java) { preview() }.status)
            assertThrows(IOException::class.java) { preview(PinnedMac(wrongPin(pin))) }
            assertEquals(3, requests.size)
            assertTrue(requests.all { it.path == "/files/$ownFile" && it["Range"] == "bytes=2-4" &&
                it["Authorization"] == "Bearer abc" })
            assertEquals("xcatx", bytes.decodeToString())
        }
    }

    @Test fun queuedOrPreviouslySavedAddressedFilesDoNotBlockOtherFiles() {
        val public = RemoteFile(publicId, "public.zip", 12)
        val first = RemoteFile(ownFile, "first.zip", 12, ownTarget)
        val second = RemoteFile(otherFile, "second.zip", 12, ownTarget)
        val unsafe = RemoteFile("4".repeat(32), "../unsafe.zip", 12, ownTarget)
        val offered = listOf(public, unsafe, first, first, second)
        assertEquals(first, nextAutoReceive(offered, emptySet()) { false })
        assertEquals(second, nextAutoReceive(offered, setOf(first.id)) { false })
        val receipts = setOf(first.id, second.id)
        assertNull(nextAutoReceive(offered, emptySet(), receipts::contains))
    }

    @Test fun onlyStandaloneHttpLinksCanBeOpened() {
        assertEquals("HTTPS://example.com/a#b", webLink(" HTTPS://example.com/a#b\n"))
        for (unsafe in listOf("see https://example.com", "https://example.com\nhttps://example.org",
            "javascript:alert(1)", "file:///Downloads/x", "intent://host", "https:example.org",
            "//example.org/", "http://user@example.org")) assertNull(unsafe, webLink(unsafe))
    }

    @Test fun previewsAreLimitedToSupportedMediaNamesAndNonemptyFiles() {
        assertEquals(PreviewType.IMAGE, previewType(RemoteFile(ownFile, "IMAGE.JPEG", 10)))
        assertEquals(PreviewType.VIDEO, previewType(RemoteFile(ownFile, "clip.webm", 10)))
        assertNull(previewType(RemoteFile(ownFile, "picture.png.html", 10)))
        assertNull(previewType(RemoteFile(ownFile, "picture.png", 0)))
    }
}
