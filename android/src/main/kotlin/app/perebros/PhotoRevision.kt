package app.perebros

import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

internal data class PhotoRevision(
    val name: String,
    val size: Long,
    val capturedMillis: Long,
    val modifiedSeconds: Long,
    val generation: Long
) {
    val stamp get() = "$generation:$size:$capturedMillis:$modifiedSeconds:$name"

    fun month(zone: ZoneId): String? {
        fun calendarMonth(instant: Instant): String? = instant.atZone(zone)
            .takeIf { it.year in 1..9999 }?.format(monthFormat)
        if (capturedMillis > 0) calendarMonth(Instant.ofEpochMilli(capturedMillis))?.let { return it }
        return modifiedSeconds.takeIf { it in 1 until latestPhotoSecond }
            ?.let { calendarMonth(Instant.ofEpochSecond(it)) }
    }
}

private val monthFormat = DateTimeFormatter.ofPattern("uuuu-MM", Locale.ROOT)
private val latestPhotoSecond = Instant.parse("+10001-01-01T00:00:00Z").epochSecond
