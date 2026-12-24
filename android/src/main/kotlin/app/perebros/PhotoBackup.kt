package app.perebros

import android.Manifest.permission
import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.BatteryManager
import android.os.CancellationSignal
import android.os.OperationCanceledException
import android.os.SystemClock
import java.io.FileNotFoundException
import java.io.InputStream
import java.io.OutputStream
import java.time.ZoneId
import java.util.concurrent.ConcurrentHashMap

internal object PhotoBackup {
    private val running = ConcurrentHashMap<String, PhotoRun>()

    fun status(pair: String) = running[pair]?.status
    fun stop(pair: String) { running[pair]?.cancel() }

    fun manual(context: Context, peer: Peer) {
        Thread({ execute(context.applicationContext, peer, PhotoRun(), periodic = false) }, "Perebros photo backup").start()
    }

    fun scheduled(context: Context, peer: Peer, run: PhotoRun) = execute(context, peer, run, periodic = true)

    private fun execute(context: Context, peer: Peer, run: PhotoRun, periodic: Boolean) {
        val pair = peer.photoPair()
        val settings = PhotoSettings(context)
        val options = settings.options(pair)
        if (!options.enabled || (periodic && !options.periodic) || running.putIfAbsent(pair, run) != null) return
        val stopped = "Backup stopped. Backed-up items will be skipped next time."
        try {
            run.status = "Checking the media library…"
            Lan.hold(context, run)
            val batch = PhotoBatch(context, peer, pair, run, settings, periodic && options.charging)
            settings.status(pair, batch.backUp())
        } catch (_: OperationCanceledException) {
            settings.status(pair, stopped)
        } catch (error: Exception) {
            settings.status(pair, if (run.cancelled) stopped else "Backup paused. ${errorMessage(error)}")
        } finally {
            Lan.release(run)
            running.remove(pair, run)
        }
    }
}

internal class PhotoRun {
    val signal = CancellationSignal()
    val cancelled get() = signal.isCanceled
    @Volatile var status = "Starting backup…"

    fun cancel() {
        status = "Stopping backup…"
        signal.cancel()
    }
    fun check() = signal.throwIfCanceled()
}

private class PhotoBatch(
    private val context: Context, private val peer: Peer, private val pair: String,
    private val run: PhotoRun, private val settings: PhotoSettings, requiresCharging: Boolean
) {
    private val access = context.photoAccess()
    init {
        if (!access.allowed) throw ProtocolError("Allow access to photos or videos to back them up.")
        if (!context.photoGranted(permission.ACCESS_MEDIA_LOCATION)) {
            throw ProtocolError("Allow original media access to back up files without removing metadata.")
        }
    }

    private val uploads = PhotoUploads(context, peer, run, requiresCharging)
    private val pairing = Pairings(context)
    private val zone = ZoneId.systemDefault()
    private var uploaded = 0
    private var unchanged = 0
    private var skipped = 0
    private var firstProblem: String? = null

    fun backUp(): String {
        PhotoReceipts(context).use { receipts ->
            visitPhotoMedia(context, access, run.signal) { uri, version, revision ->
                backUpItem(receipts, uri, version, revision)
            }
        }
        val summary = "Backed up $uploaded · already backed up $unchanged"
        return if (skipped == 0) "$summary." else "$summary · skipped $skipped. $firstProblem"
    }

    private fun backUpItem(receipts: PhotoReceipts, uri: Uri, version: String, revision: PhotoRevision) {
        val source = uri.toString()
        val stamp = "$version:${revision.stamp}"
        if (receipts.contains(pair, source, stamp)) {
            unchanged++
            return
        }
        val month = revision.month(zone)
        val name = try { safeName(revision.name) } catch (_: ProtocolError) { null }
        if (name == null || month == null) return skip("Some items have an unsupported name or date.")

        if (!settings.options(pair).enabled) throw OperationCanceledException()
        if (pairing.find(peer.pin)?.token != peer.token) throw ProtocolError("This Mac is no longer paired.")
        val status = "Backed up $uploaded · $name · "
        run.status = "${status}connecting…"
        try {
            uploads.send(uri, name, month, revision.size) { progress -> run.status = "$status$progress%" }
        } catch (_: FileNotFoundException) {
            return skip("Some original files are empty or no longer available on this device.")
        } catch (error: HttpError) {
            if (error.status != 413) throw error
            return skip("Some items are larger than the Mac accepts.")
        }
        receipts.record(pair, source, stamp)
        uploaded++
    }

    private fun skip(problem: String) {
        skipped++
        if (firstProblem == null) firstProblem = problem
    }
}

private class PhotoUploads(context: Context, private val peer: Peer, private val run: PhotoRun, requiresCharging: Boolean) {
    private val connectivity = context.getSystemService(ConnectivityManager::class.java)
    private val network = connectivity.activeNetwork?.takeIf(::isWifi) ?: throw ProtocolError("Connect to Wi-Fi before backing up.")
    private val battery = if (requiresCharging) context.getSystemService(BatteryManager::class.java) else null
    private val resolver = context.contentResolver
    private val client = PinnedMac(peer.pin) { network.openConnection(it, java.net.Proxy.NO_PROXY) }
    private var endpoint: Endpoint? = null

    fun send(uri: Uri, name: String, month: String, sizeHint: Long, progress: (Int) -> Unit) {
        val headers = mapOf("X-Filename" to encodedHeader(name))
        endpoint = Lan.contact(peer, first = endpoint) { address ->
            checkRoute()
            resolver.openPhotoOriginal(uri, run.signal).use { asset ->
                val size = asset.length.takeIf { it >= 0 } ?: sizeHint
                if (size <= 0) throw FileNotFoundException()
                asset.createInputStream().use { input ->
                    with(client) {
                        request(address, "/photos/$month", peer.token, post = true, headers = headers,
                            timeout = 90_000, longLength = size, body = { copy(input, it, size, progress) }) { it.expect(204) }
                    }
                }
            }
            address
        }
    }

    private fun copy(input: InputStream, output: OutputStream, size: Long, progress: (Int) -> Unit) {
        var update = 0L
        copyExactly(input, output, size) { sent ->
            run.check()
            val now = SystemClock.elapsedRealtime()
            if (now >= update) {
                update = now + 350
                checkRoute()
                progress(percent(sent, size))
            }
        }
    }

    private fun isWifi(network: Network) =
        connectivity.getNetworkCapabilities(network)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true

    private fun checkRoute() {
        run.check()
        if (connectivity.activeNetwork != network || !isWifi(network)) {
            throw ProtocolError("Wi-Fi changed during backup. Retry on Wi-Fi.")
        }
        if (battery?.isCharging == false) throw ProtocolError("Periodic backup requires charging.")
    }
}
