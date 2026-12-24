package app.perebros

import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ComponentName
import android.content.Context
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.BatteryManager

class PhotoJobService : JobService() {
    private var run: PhotoRun? = null

    override fun onStartJob(params: JobParameters): Boolean {
        val task = PhotoRun()
        run = task
        Thread({
            try {
                val settings = PhotoSettings(this)
                val battery = getSystemService(BatteryManager::class.java)
                val peers = Pairings(this).all()
                if (peers.none { settings.options(it.photoPair()).let { opt -> opt.enabled && opt.periodic } }) {
                    mainExecutor.execute { runCatching { schedule(this) } }
                }
                for (peer in peers) {
                    if (task.cancelled) break
                    val options = settings.options(peer.photoPair())
                    if (!options.enabled || !options.periodic || (options.charging && !battery.isCharging)) continue
                    PhotoBackup.scheduled(this, peer, task)
                }
            } finally {
                mainExecutor.execute {
                    if (run === task) {
                        run = null
                        jobFinished(params, false)
                    }
                }
            }
        }, "Perebros scheduled photo backup").start()
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean {
        run?.cancel()
        run = null
        return true
    }

    companion object {
        private const val JOB_ID = 5202

        internal fun schedule(context: Context) {
            val scheduler = context.getSystemService(JobScheduler::class.java)
            val store = PhotoSettings(context)
            val enabled = Pairings(context).all().map { store.options(it.photoPair()) }.filter { it.enabled && it.periodic }
            if (enabled.isEmpty()) {
                scheduler.cancel(JOB_ID)
                return
            }
            val charging = enabled.all { it.charging }
            if (scheduler.getPendingJob(JOB_ID)?.isRequireCharging == charging) return
            val wifi = NetworkRequest.Builder().addTransportType(NetworkCapabilities.TRANSPORT_WIFI).build()
            val job = JobInfo.Builder(JOB_ID, ComponentName(context, PhotoJobService::class.java))
                .setRequiredNetwork(wifi).setRequiresCharging(charging).setPeriodic(15 * 60_000L).setPersisted(true).build()
            if (scheduler.schedule(job) != JobScheduler.RESULT_SUCCESS) {
                throw ProtocolError("Android could not schedule periodic photo backup.")
            }
        }
    }
}
