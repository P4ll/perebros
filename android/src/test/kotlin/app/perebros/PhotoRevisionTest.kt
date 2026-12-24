package app.perebros

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset

class PhotoRevisionTest {
    private val video = PhotoRevision(
        "旅行 01.mp4", 4_294_967_296L,
        Instant.parse("2024-02-01T01:00:00Z").toEpochMilli(),
        Instant.parse("2024-12-10T12:00:00Z").epochSecond, 71
    )

    @Test fun usesCaptureMonthInDeviceZoneEvenIfModifiedLater() {
        assertEquals("2024-02", video.month(ZoneOffset.UTC))
        assertEquals("2024-01", video.month(ZoneId.of("America/Los_Angeles")))
    }

    @Test fun fallsBackToModifiedMonthAndRejectsUnknownOrUnrepresentableDates() {
        assertEquals("2024-12", video.copy(capturedMillis = 0).month(ZoneOffset.UTC))
        assertEquals("2024-12", video.copy(capturedMillis = Long.MAX_VALUE).month(ZoneOffset.UTC))
        assertNull(video.copy(capturedMillis = 0, modifiedSeconds = 0).month(ZoneOffset.UTC))
        assertNull(video.copy(capturedMillis = 0, modifiedSeconds = Long.MAX_VALUE).month(ZoneOffset.UTC))
    }

    @Test fun receivesTheSameRevisionOnRestartButRetriesChangedMedia() {
        val receipt = video.stamp
        assertEquals(receipt, video.copy().stamp)
        for (changed in listOf(
            video.copy(generation = 72),
            video.copy(name = "renamed.mp4"),
            video.copy(size = 0),
            video.copy(modifiedSeconds = video.modifiedSeconds + 1),
            video.copy(capturedMillis = 0)
        )) assertNotEquals(changed.toString(), receipt, changed.stamp)
    }
}
