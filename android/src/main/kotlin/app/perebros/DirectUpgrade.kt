package app.perebros

import android.content.Context
import android.net.Network
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutionException
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

private val directWorker = Executors.newSingleThreadExecutor { task ->
    Thread(task, "Perebros Wi-Fi Direct").apply { isDaemon = true }
}

internal data class DirectPath(val endpoint: Endpoint, val network: Network?)

internal class DirectUpgrade(
    context: Context, peer: Peer, val lan: Endpoint, private val control: TransferControl
) : AutoCloseable {
    private val sockets = TransferSockets()
    private val leaseSockets = TransferSockets()
    private val commit = CountDownLatch(1)
    private val stopped = CountDownLatch(1)
    private val address = CompletableFuture<DirectPath>()
    @Volatile private var hasLease = false
    @Volatile var approved = false
        private set
    @Volatile var failure: Exception? = null
        private set
    @Volatile var subnet: String? = null
    @Volatile var cleanedUp = false
        private set

    init {
        directWorker.execute {
            try {
                checkpoint()
                val mac = PinnedMac(peer.pin)
                publish("Opening the Wi-Fi Direct consent connection on LAN…")
                mac.directSocket(sockets, lan).use { consent ->
                    checkpoint()
                    directPhase("Initialize Android Wi-Fi Direct") { DirectLink(context) }.use {
                        it.handoff(this, mac, consent, leaseSockets, peer, lan)
                    }
                }
            } catch (error: Exception) {
                failure = error
                address.completeExceptionally(error)
            } finally {
                sockets.close()
                leaseSockets.close()
                cleanedUp = true
            }
        }
    }

    fun publish(message: String) {
        if (stopped.count != 0L) control.update(message)
    }

    fun checkpoint() {
        control.checkpoint()
        if (stopped.count == 0L) throw InterruptedException()
    }

    fun awaitCommit() {
        checkpoint()
        approved = true
        commit.await()
        checkpoint()
    }

    fun connect(): DirectPath {
        control.checkpoint()
        commit.countDown()
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(45)
        while (System.nanoTime() < deadline) {
            control.checkpoint()
            try {
                return address.get(250, TimeUnit.MILLISECONDS)
            } catch (_: TimeoutException) {
                // Pause remains responsive while the Mac associates or acquires an address.
            } catch (error: ExecutionException) {
                throw error.cause as Exception
            }
        }
        throw DirectFailure("Wait for Direct link", "TimeoutException")
    }

    fun keepLease(path: DirectPath, lease: DirectSocket) {
        checkpoint()
        hasLease = true
        address.complete(path)
        while (!stopped.await(1, TimeUnit.SECONDS)) lease.ping()
    }

    override fun close() {
        stopped.countDown()
        sockets.close()
        // An established lease stays open while the worker removes the group.
        if (!hasLease) leaseSockets.close()
        commit.countDown()
    }
}
