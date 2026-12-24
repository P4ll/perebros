package app.perebros

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.net.Inet4Address
import java.util.concurrent.ConcurrentHashMap

@Suppress("DEPRECATION")
object Lan {
    private const val TYPE = "_perebros._tcp."
    private val main = Handler(Looper.getMainLooper())
    private val users = mutableSetOf<Any>()
    private val records = ConcurrentHashMap<String, Pair<String, Endpoint>>()
    private val names = mutableMapOf<String, NsdServiceInfo>()
    private val delayed = mutableMapOf<String, NsdServiceInfo>()
    private var manager: NsdManager? = null
    private var discovery: NsdManager.DiscoveryListener? = null
    private var resolving = false

    fun hold(context: Context, user: Any): Unit = onMain {
        users.add(user)
        if (discovery != null) return@onMain
        manager = context.applicationContext.getSystemService(NsdManager::class.java) ?: return@onMain
        val listener = Discovery(context)
        discovery = listener
        try {
            manager?.discoverServices(TYPE, NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (_: RuntimeException) {
            clear()
        }
    }

    private class Discovery(private val context: Context) : NsdManager.DiscoveryListener {
        override fun onDiscoveryStarted(type: String) = Unit

        override fun onDiscoveryStopped(type: String) = onMain {
            if (discovery != this) return@onMain
            clear()
            if (users.isNotEmpty()) hold(context, users.first())
        }

        override fun onStartDiscoveryFailed(type: String, error: Int) = onMain {
            if (discovery != this) return@onMain
            clear()
            main.postDelayed({
                if (users.isNotEmpty() && discovery == null) hold(context, users.first())
            }, 3000)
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
            if (names[name] === entry) {
                delayed[name] = entry
                main.postDelayed({
                    if (discovery == source && delayed[name] === entry) {
                        delayed.remove(name)
                        resolve(source)
                    }
                }, 5000)
            }
            resolve(source)
        }

        override fun onServiceResolved(service: NsdServiceInfo) = onMain {
            if (discovery != source) return@onMain
            resolving = false
            if (names[name] == entry) {
                val record = service.record()
                if (record == null) names.remove(name) else records[name] = record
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
    fun <T> contact(peer: Peer, first: Endpoint? = null, action: (Endpoint) -> T): T {
        var last: Exception? = null
        for (endpoint in (listOfNotNull(first) + candidates(peer)).distinct()) {
            try { return action(endpoint) }
            catch (error: HttpError) { throw error }
            catch (error: ProtocolError) { throw error }
            catch (error: java.io.IOException) { last = error }
        }
        throw last ?: java.io.IOException()
    }
}
