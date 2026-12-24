package app.perebros

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.io.OutputStream

class DriveTunnelTest {
    @Test fun onlyThePairedMacLoopbackCapabilityCanBeShown() {
        val secret = "a".repeat(32)
        val good = "http://127.0.0.1:65535/$secret/"
        fun reply(url: String, tail: String = "") = ByteArrayInputStream(
            ("HTTP/1.1 101 Switching Protocols\r\nUpgrade: perebros-drive\r\nX-Drive-URL: $url\r\n$tail\r\n").toByteArray())
        assertEquals(good, readDriveUpgrade(reply(good)))
        for (invalid in listOf(good.replace("127.0.0.1", "192.168.1.10"), good.replace("65535", "65536"),
            good.dropLast(1), "$good?token=secret", good.replace("http:", "https:"))) {
            assertThrows(invalid, ProtocolError::class.java) { readDriveUpgrade(reply(invalid)) }
        }
        assertThrows(ProtocolError::class.java) { readDriveUpgrade(reply(good, "X-Drive-URL: $good\r\n")) }
    }

    @Test fun driveNamesAreNormalizedAndCannotEscapeTheirFolder() {
        assertEquals("café.txt", driveName("cafe\u0301.txt"))
        for (name in listOf("..", ".", "a/b", "a\\b", "a:b", "bad\n", "x".repeat(256))) {
            assertEquals(400, assertThrows(name, DriveFailure::class.java) { driveName(name) }.status)
        }
    }

    @Test fun driveRangesStayWithinTheSelectedDocument() {
        assertEquals(4L..8L, driveRange("bytes=4-999", 9L))
        assertEquals(6L..8L, driveRange("bytes=-3", 9L))
        assertEquals(4L..8L, driveRange("bytes=4-", 9L))
        assertEquals(0L..Long.MAX_VALUE - 1, driveRange("bytes=-${Long.MAX_VALUE}", Long.MAX_VALUE))
        for (range in listOf("bytes=9-", "bytes=8-7", "bytes=-0", "bytes=1-2,4-5", "bytes=+1-2", "bytes=99999999999999999999-")) {
            assertNull(range, driveRange(range, 9L))
        }
    }

    private fun uploadWire(body: DataOutputStream.() -> Unit): DriveWire {
        val bytes = ByteArrayOutputStream()
        DataOutputStream(bytes).apply {
            body()
            val request = "{\"op\":\"head\"}"
            writeInt(request.length)
            writeBytes(request)
        }
        val input = DataInputStream(ByteArrayInputStream(bytes.toByteArray()))
        return DriveWire(input, DataOutputStream(ByteArrayOutputStream()))
    }

    @Test fun abortAndBodyEndAreDistinctAndLeaveTheNextRequestAligned() {
        val wire = uploadWire {
            writeInt(3); writeBytes("abc"); writeInt(-1)
            writeInt(2); writeBytes("de"); writeInt(0)
        }
        assertFalse(wire.upload(ByteArrayOutputStream()))
        val complete = ByteArrayOutputStream()
        assertTrue(wire.upload(complete))
        assertEquals("de", complete.toString("UTF-8"))
        assertEquals("head", wire.request()?.getString("op"))
        assertNull(wire.request())
    }

    @Test fun failedWriteDrainsRemainingBlocksBeforeTheNextRequest() {
        val wire = uploadWire {
            writeInt(3); writeBytes("abc")
            writeInt(2); writeBytes("de")
            writeInt(0)
        }
        val full = object : OutputStream() {
            override fun write(value: Int): Unit = throw IOException("No space left")
        }
        val failure = assertThrows(DriveFailure::class.java) { wire.upload(full) }
        assertEquals(507, failure.status)
        assertEquals("head", wire.request()?.getString("op"))
    }
}
