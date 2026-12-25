package app.perebros

import android.os.SystemClock
import app.perebros.TransferService.Status
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

internal class TransferControl(private val dispatch: (Status) -> Unit) {
    val sockets = TransferSockets()
    @Volatile private var paused = false
    @Volatile private var decision: CompletableFuture<Boolean>? = null
    private var lastProgress = 0L

    fun pause() {
        paused = true
        sockets.close()
        choose(false)
    }

    fun choose(direct: Boolean) {
        decision?.complete(direct)
    }

    fun checkpoint() {
        if (paused || Thread.currentThread().isInterrupted) throw InterruptedException()
    }

    fun prompt(message: String): Boolean {
        val answer = CompletableFuture<Boolean>()
        decision = answer
        try {
            checkpoint()
            dispatch(Status(message, running = true, decision = true))
            val chosen = try {
                answer.get(30, TimeUnit.SECONDS)
            } catch (_: TimeoutException) {
                false
            }
            checkpoint()
            return chosen
        } finally {
            decision = null
        }
    }

    fun update(message: String) = dispatch(Status(message, running = true))

    fun progress(message: String, done: Long, size: Long, rate: CopyRate? = null) {
        checkpoint()
        val now = SystemClock.elapsedRealtime()
        if (now - lastProgress >= 250 || done == size) {
            lastProgress = now
            dispatch(Status(message, running = true, done = done, size = size, metrics = rate?.sample(done, size)))
        }
    }
}
