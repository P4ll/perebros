package app.perebros

import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Handler
import android.os.Looper
import java.util.concurrent.ConcurrentHashMap

internal object SyncRun {
    private val running = ConcurrentHashMap<String, Thread>()
    fun running(peer: Peer) = peer.pin in running.keys
    fun cancel(peer: Peer) { running[peer.pin]?.interrupt() }

    fun manual(context: Context, peer: Peer) {
        val app = context.applicationContext
        val worker = Thread({ execute(app, peer, periodic = false) }, "Perebros folder sync")
        if (claim(peer, worker)) worker.start()
    }

    fun scheduled(context: Context, peer: Peer) {
        if (claim(peer, Thread.currentThread())) execute(context, peer, periodic = true)
    }

    private fun claim(peer: Peer, thread: Thread) = synchronized(running) {
        running.putIfAbsent(peer.pin, thread) == null
    }

    private fun execute(context: Context, peer: Peer, periodic: Boolean) {
        val thread = Thread.currentThread()
        val store = SyncStore(context)
        var config: SyncSettings? = null
        var outcome: String? = null
        try {
            config = store.get(peer) ?: return
            if (periodic && !config.periodic) return
            store.status(peer, config, "Syncing…")
            Lan.hold(context, thread)
            outcome = syncFolder(context, store, config, peer, periodic)
        } catch (error: Exception) {
            outcome = syncError(error)
        } finally {
            Lan.release(thread)
            synchronized(running) {
                running.remove(peer.pin, thread)
                if (config != null && outcome != null) store.status(peer, config, outcome)
            }
        }
    }

    private fun syncError(error: Exception): String = when ((error as? HttpError)?.status) {
        404 -> "The Mac sync folder or file is missing. Retry; if needed, choose the Android folder again to re-enable sync."
        409 -> "The Mac folder changed during sync or has an incompatible name. Check both folders and retry."
        413 -> "The Mac sync folder exceeds the supported path or index size."
        else -> errorMessage(error)
    }
}

class SyncJobService : JobService() {
    private val main = Handler(Looper.getMainLooper())
    private var worker: Thread? = null

    override fun onStartJob(params: JobParameters): Boolean {
        val app = applicationContext
        worker = Thread({
            val task = Thread.currentThread()
            try {
                val store = SyncStore(app)
                val peers = Pairings(app).all().filter { store.get(it)?.periodic == true }
                if (peers.isEmpty()) getSystemService(JobScheduler::class.java).cancel(JOB_ID)
                for (peer in peers) {
                    if (task.isInterrupted) break
                    SyncRun.scheduled(app, peer)
                }
            } finally {
                main.post {
                    if (worker === task) {
                        worker = null
                        jobFinished(params, false)
                    }
                }
            }
        }, "Perebros Wi-Fi sync").also { it.start() }
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean {
        worker?.interrupt()
        worker = null
        return true
    }

    companion object {
        private const val JOB_ID = 5201

        internal fun schedule(context: Context) {
            val scheduler = context.getSystemService(JobScheduler::class.java)
            val store = SyncStore(context)
            if (Pairings(context).all().none { store.get(it)?.periodic == true }) {
                scheduler.cancel(JOB_ID)
            } else if (scheduler.getPendingJob(JOB_ID) == null) {
                val wifi = NetworkRequest.Builder().addTransportType(NetworkCapabilities.TRANSPORT_WIFI).build()
                val job = JobInfo.Builder(JOB_ID, ComponentName(context, SyncJobService::class.java))
                    .setRequiredNetwork(wifi).setPeriodic(15 * 60_000L).setPersisted(true).build()
                if (scheduler.schedule(job) != JobScheduler.RESULT_SUCCESS) {
                    throw ProtocolError("Android could not schedule periodic Wi-Fi sync.")
                }
            }
        }
    }
}
