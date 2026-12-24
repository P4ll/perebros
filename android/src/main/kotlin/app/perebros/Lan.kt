package app.perebros

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.io.IOException
import java.net.Inet4Address
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit

@Suppress("DEPRECATION")
object Lan {
    private const val TYPE = "_perebros._tcp."
    private val main = Handler(Looper.getMainLooper())
    private val users = mutableSetOf<Any>()
    private val records = ConcurrentHashMap<String, Pair<String, Endpoint>>()
    private val resolved = Object()
    private val names = mutableMapOf<String, NsdServiceInfo>()
    private val delayed = mutableMapOf<String, NsdServiceInfo>()
    private var manager: NsdManager? = null
    private var discovery: NsdManager.DiscoveryListener? = null
    private var resolving = false

    fun hold(context: Context, user: Any) = onMain {
        users.add(user)
        startDiscovery(context.applicationContext)
    }

    private fun startDiscovery(context: Context) {
        if (users.isEmpty() || discovery != null) return
        val nsd = context.getSystemService(NsdManager::class.java) ?: return
        manager = nsd
        val listener = Discovery(context)
        discovery = listener
        try {
            nsd.discoverServices(TYPE, NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (_: RuntimeException) {
            clear()
        }
    }

    private class Discovery(private val context: Context) : NsdManager.DiscoveryListener {
        override fun onDiscoveryStarted(type: String) = Unit

        override fun onDiscoveryStopped(type: String) = onMain {
            if (discovery != this) return@onMain
            clear()
            startDiscovery(context)
        }

        override fun onStartDiscoveryFailed(type: String, error: Int) = onMain {
            if (discovery != this) return@onMain
            clear()
            main.postDelayed({ startDiscovery(context) }, 3_000)
        }

        override fun onStopDiscoveryFailed(type: String, error: Int) = onDiscoveryStopped(type)

        override fun onServiceFound(service: NsdServiceInfo) = onMain {
            if (discovery != this || service.serviceType.trimEnd('.') != TYPE.trimEnd('.')) return@onMain
            val name = service.serviceName
            names[name] = service
            delayed.remove(name)
            records.remove(name)
            resolve(this)
        }

        override fun onServiceLost(service: NsdServiceInfo) = onMain {
            if (discovery != this) return@onMain
            val name = service.serviceName
            names.remove(name)
            delayed.remove(name)
            records.remove(name)
        }
    }

    fun release(user: Any) = onMain {
        users.remove(user)
        if (users.isEmpty()) {
            val current = discovery
            clear()
            if (current != null) try { manager?.stopServiceDiscovery(current) } catch (_: RuntimeException) { }
        }
    }

    private fun clear() {
        discovery = null
        names.clear()
        delayed.clear()
        records.clear()
        resolving = false
    }

    private fun onMain(task: () -> Unit) {
        if (Looper.myLooper() == main.looper) task() else main.post(task)
    }

    private fun resolve(source: NsdManager.DiscoveryListener) {
        if (resolving) return
        val entry = names.values.firstOrNull {
            !records.containsKey(it.serviceName) && it.serviceName !in delayed
        } ?: return
        resolving = true
        try {
            manager?.resolveService(entry, Resolution(source, entry))
        } catch (_: RuntimeException) {
            resolving = false
            names.remove(entry.serviceName)
        }
    }

    private class Resolution(
        private val source: NsdManager.DiscoveryListener,
        private val entry: NsdServiceInfo
    ) : NsdManager.ResolveListener {
        private val name = entry.serviceName

        override fun onResolveFailed(service: NsdServiceInfo, error: Int) = onMain {
            if (discovery != source) return@onMain
            resolving = false
            if (names[name] === entry) retryLater()
            resolve(source)
        }

        private fun retryLater() {
            delayed[name] = entry
            main.postDelayed({
                if (discovery != source || delayed[name] !== entry) return@postDelayed
                delayed.remove(name)
                resolve(source)
            }, 5_000)
        }

        override fun onServiceResolved(service: NsdServiceInfo) = onMain {
            if (discovery != source) return@onMain
            resolving = false
            if (names[name] == entry) {
                val record = service.record()
                if (record == null) names.remove(name) else synchronized(resolved) {
                    records[name] = record
                    resolved.notifyAll()
                }
            }
            resolve(source)
        }
    }

    private fun NsdServiceInfo.record(): Pair<String, Endpoint>? {
        val pin = attributes["pin"]?.toString(Charsets.US_ASCII)
        val ip = if (Build.VERSION.SDK_INT >= 34) {
            hostAddresses.firstNotNullOfOrNull { (it as? Inet4Address)?.hostAddress }
        } else (host as? Inet4Address)?.hostAddress
        if (pin == null || !validPin(pin) || ip == null || !isIpv4(ip) || port !in 1..65535) return null
        return pin to Endpoint(ip, port)
    }

    fun candidates(peer: Peer): List<Endpoint> = candidateEndpoints(peer, records.values)

    // TXT is only a discovery hint; callers authenticate each candidate by its pinned leaf.
    fun <T> contact(peer: Peer, first: Endpoint? = null, awaitDiscovery: Boolean = false, action: (Endpoint) -> T): T {
        val known = candidates(peer)
        val endpoints = if (first == null) known else (listOf(first) + known).distinct()
        var last: IOException? = null
        for (endpoint in endpoints) {
            try {
                return action(endpoint)
            } catch (error: IOException) {
                if (error is HttpError || error is ProtocolError) throw error
                last = error
            }
        }
        if (awaitDiscovery) awaitNewEndpoint(peer, endpoints)?.let { return action(it) }
        throw checkNotNull(last) // The saved address is always a candidate.
    }

    // A cold widget can hit yesterday's port before Bonjour resolves the current one.
    private fun awaitNewEndpoint(peer: Peer, tried: List<Endpoint>): Endpoint? {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(2)
        synchronized(resolved) {
            while (true) {
                for ((pin, endpoint) in records.values) {
                    if (pin == peer.pin && endpoint !in tried) return endpoint
                }
                val remaining = deadline - System.nanoTime()
                if (remaining <= 0) return null
                TimeUnit.NANOSECONDS.timedWait(resolved, remaining)
            }
        }
    }
}
