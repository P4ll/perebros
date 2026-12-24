package app.perebros

import java.util.Locale
import kotlin.math.ceil

data class CopyMetrics(val bytesPerSecond: Double, val secondsLeft: Long) {
    fun label(): String {
        val time = when {
            secondsLeft >= 3600 -> "${secondsLeft / 3600}h ${secondsLeft % 3600 / 60}m"
            secondsLeft >= 60 -> "${secondsLeft / 60}m ${secondsLeft % 60}s"
            else -> "${secondsLeft}s"
        }
        return String.format(Locale.US, "%.2f MB/s · ~%s left", bytesPerSecond / 1_000_000, time)
    }
}

// A window spans consecutive chunks, but excludes bytes committed before a reconnect.
class CopyRate(private val offset: Long, private val started: Long = System.nanoTime()) {
    fun sample(done: Long, size: Long, now: Long = System.nanoTime()): CopyMetrics? {
        val elapsed = now - started
        if (elapsed <= 0 || done <= offset || done >= size) return null
        val speed = (done - offset) * 1e9 / elapsed
        return CopyMetrics(speed, ceil((size - done) / speed).toLong())
    }
}
