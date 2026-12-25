package app.perebros

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.SupplicantState
import android.net.wifi.WifiManager
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pGroup
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import java.io.Closeable
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetSocketAddress
import java.net.SocketTimeoutException
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

const val LAN = "LAN"
const val DIRECT = "Direct"
const val AUTO = "Automatic"

fun directPermission(): String = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.NEARBY_WIFI_DEVICES
    else Manifest.permission.ACCESS_FINE_LOCATION

internal class DirectLink(context: Context) : Closeable {
    private val connectivity = context.getSystemService(ConnectivityManager::class.java)
    private val station = context.getSystemService(WifiManager::class.java)
    private val wifi = context.getSystemService(WifiP2pManager::class.java)
        ?: throw DirectFailure("Initialize Android Wi-Fi Direct", "P2P service unavailable")
    private val channel = wifi.initialize(context, Looper.getMainLooper(), null)
        ?: throw DirectFailure("Initialize Android Wi-Fi Direct", "P2P channel unavailable")
    private var groupName: String? = null

    private fun <T> await(future: CompletableFuture<T>, deadline: Long): T {
        val left = deadline - SystemClock.elapsedRealtime()
        return future.get(left.coerceIn(0, 5_000), TimeUnit.MILLISECONDS)
    }

    private fun action(deadline: Long, register: (WifiP2pManager.ActionListener) -> Unit): Int? {
        val result = CompletableFuture<Int?>()
        register(object : WifiP2pManager.ActionListener {
            override fun onSuccess() { result.complete(null) }
            override fun onFailure(reason: Int) { result.complete(reason) }
        })
        return await(result, deadline)
    }

    private fun group(deadline: Long): WifiP2pGroup? {
        val result = CompletableFuture<WifiP2pGroup?>()
        wifi.requestGroupInfo(channel) { result.complete(it) }
        return await(result, deadline)
    }

    private fun owner(deadline: Long): Inet4Address? {
        val result = CompletableFuture<Inet4Address?>()
        wifi.requestConnectionInfo(channel) { info ->
            result.complete(info?.takeIf { it.groupFormed && it.isGroupOwner }?.groupOwnerAddress as? Inet4Address)
        }
        return await(result, deadline)
    }

    private fun ownedGroup(name: String, deadline: Long) =
        group(deadline)?.takeIf { it.isGroupOwner && it.networkName == name }

    private fun waitForGroup(name: String, deadline: Long): Pair<WifiP2pGroup, Inet4Address>? {
        while (SystemClock.elapsedRealtime() < deadline) {
            val group = ownedGroup(name, deadline)
            val owner = if (group != null) owner(deadline)?.takeIf { isPrivateIpv4(it.hostAddress) } else null
            if (group != null && owner != null) return group to owner
            Thread.sleep((deadline - SystemClock.elapsedRealtime()).coerceIn(0, 350))
        }
        return null
    }

    @Suppress("DEPRECATION") // Read the actual Wi-Fi station, not the default Network (which may be a VPN).
    private fun stationMhz(): Int? = try {
        station?.connectionInfo?.takeIf { it.supplicantState == SupplicantState.COMPLETED }?.frequency
    } catch (_: SecurityException) {
        null // No location prompt just to choose a channel.
    }

    private fun groupConfig(name: String, password: String, choice: DirectChannel): WifiP2pConfig {
        val builder = WifiP2pConfig.Builder().setNetworkName(name).setPassphrase(password).enablePersistentMode(false)
        return when (choice) {
            is DirectChannel.Current -> builder.setGroupOperatingFrequency(choice.mhz)
            DirectChannel.Band.FiveGHz -> builder.setGroupOperatingBand(WifiP2pConfig.GROUP_OWNER_BAND_5GHZ)
            DirectChannel.Band.Auto -> builder.setGroupOperatingBand(WifiP2pConfig.GROUP_OWNER_BAND_AUTO)
        }.build()
    }

    private fun createGroup(publish: (String) -> Unit, checkpoint: () -> Unit): Pair<WifiP2pGroup, Inet4Address> {
        val phase = "Create Android P2P group"
        // The Mac starts its 60-second HTTP header deadline at the earlier TLS handshake.
        val deadline = SystemClock.elapsedRealtime() + 38_000
        if (group(deadline) != null) throw DirectFailure(phase, "Another group is already active")
        val name = "DIRECT-PR-Perebros-${newId().take(6)}"
        val password = newId()
        var failure = "Group or private owner address timed out"
        for (choice in directChannels(stationMhz())) {
            checkpoint()
            val now = SystemClock.elapsedRealtime()
            if (now >= deadline) throw DirectFailure(phase, "Setup deadline expired")
            val attemptDeadline = choice.deadline(now, deadline)
            val label = when (choice) {
                is DirectChannel.Current -> "current Wi-Fi channel (${choice.mhz} MHz)"
                DirectChannel.Band.FiveGHz -> "5 GHz band"
                DirectChannel.Band.Auto -> "automatic band"
            }
            publish("Opening Wi-Fi Direct on the $label…")
            failure = "Group or private owner address timed out"
            val ready = try {
                val config = groupConfig(name, password, choice)
                groupName = name
                val reason = action(attemptDeadline) { wifi.createGroup(channel, config, it) }
                if (reason == null) {
                    waitForGroup(name, minOf(attemptDeadline, SystemClock.elapsedRealtime() + 12_000))
                } else {
                    failure = "Android P2P reason $reason"
                    null
                }
            } catch (late: TimeoutException) {
                // The group may form even when Android has not delivered the action callback.
                waitForGroup(name, attemptDeadline) ?: throw late
            } catch (unsupported: IllegalArgumentException) {
                if (choice !is DirectChannel.Current) throw unsupported
                failure = "Android rejected the current Wi-Fi frequency"
                null
            }
            if (ready != null) {
                if (SystemClock.elapsedRealtime() >= deadline) throw DirectFailure(phase, "Setup deadline expired")
                val actual = ready.first.frequency
                if (choice.accepts(actual)) {
                    Log.i("PerebrosDirect", "P2P group on $actual MHz (requested $label)")
                    return ready
                }
                failure = "Android formed the group on $actual MHz despite requesting the $label"
            }
            Log.i("PerebrosDirect", "P2P $label unavailable: $failure")
            removeOwnGroup(deadline)
        }
        throw DirectFailure(phase, failure)
    }

    fun handoff(
        upgrade: DirectUpgrade,
        mac: PinnedMac,
        consent: DirectSocket,
        leaseSockets: TransferSockets,
        peer: Peer,
        lan: Endpoint
    ) {
        val phase = "Create Android P2P group"
        val (current, owner) = directPhase(phase) { createGroup(upgrade::publish, upgrade::checkpoint) }
        upgrade.checkpoint()
        val ssid = current.networkName
        val passphrase = current.passphrase ?: throw DirectFailure(phase, "No group passphrase")
        val host = owner.hostAddress
        val prefix = host.substringBeforeLast('.') + "."
        if (lan.host.startsWith(prefix)) throw DirectFailure(phase, "LAN and Direct subnets overlap")
        upgrade.subnet = prefix
        val network = findNetwork(current.`interface`, owner)
        val announcements = openAnnouncements(owner, network)
        val listener = announcements.getOrNull()
        try {
            upgrade.publish("Approve the temporary Wi-Fi switch on your Mac.")
            consent.prepare(peer.token, ssid, passphrase, host)
            upgrade.awaitCommit()
            val lostAck = try {
                consent.commit()
                null
            } catch (error: DirectFailure) {
                val cause = error.cause
                if (cause !is IOException || cause is HttpError || cause is ProtocolError) throw error
                // The Mac may have received the commit just before its LAN socket broke.
                error
            }
            val discovery = Discovery(ssid, owner, lan.port, network ?: findNetwork(current.`interface`, owner), announcements)
            awaitLease(upgrade, mac, leaseSockets, peer.token, discovery, lostAck)
                .use { (path, lease) ->
                    consent.close()
                    listener?.close()
                    try {
                        upgrade.keepLease(path, lease)
                    } finally {
                        removeOwnGroup()
                    }
                }
        } finally {
            listener?.close()
        }
    }

    @Suppress("DEPRECATION") // One snapshot of a group that already exists; some Android builds expose no Network for GO.
    private fun findNetwork(interfaceName: String?, owner: Inet4Address): Network? {
        if (interfaceName.isNullOrBlank()) return null
        val manager = connectivity ?: return null
        return manager.allNetworks.firstOrNull { network ->
            val link = manager.getLinkProperties(network)
            link != null && link.interfaceName == interfaceName && link.linkAddresses.any { it.address == owner }
        }
    }

    private fun openAnnouncements(owner: Inet4Address, network: Network?): Result<DatagramSocket> = runCatching {
        val listener = DatagramSocket(null)
        try {
            network?.bindSocket(listener)
            listener.bind(InetSocketAddress(owner, 45_437))
            listener.soTimeout = 250
            listener
        } catch (error: Exception) {
            listener.close()
            throw error
        }
    }

    private class Discovery(
        val ssid: String, val owner: Inet4Address, port: Int, val network: Network?, announcements: Result<DatagramSocket>
    ) {
        val hints = DirectHints(owner, port)
        val listener = announcements.getOrNull()
        val packet = DatagramPacket(ByteArray(64), 64)
        var udpIssue = (announcements.exceptionOrNull() as? Exception)?.directCode()
        var sawClients = false
        var groupIssue: String? = null

        fun receive(): Endpoint? {
            val socket = listener?.takeUnless { it.isClosed }
            if (socket == null) {
                Thread.sleep(250)
                return null
            }
            packet.length = packet.data.size
            return try {
                socket.receive(packet)
                hints.announcement(packet)
            } catch (_: SocketTimeoutException) {
                null
            } catch (error: IOException) {
                udpIssue = error.directCode()
                socket.close()
                null
            }
        }
    }

    private fun awaitLease(
        upgrade: DirectUpgrade, mac: PinnedMac, sockets: TransferSockets,
        token: String, discovery: Discovery, lostAck: DirectFailure?
    ): DirectLease {
        upgrade.publish("Waiting for the Mac to join Wi-Fi Direct…")
        val deadline = SystemClock.elapsedRealtime() + 34_000
        var nextPoll = 0L
        var lastFailure: DirectFailure? = null
        val retriedAt = mutableMapOf<Endpoint, Long>()
        fun tryClient(endpoint: Endpoint, source: String): DirectLease? {
            upgrade.checkpoint()
            val now = SystemClock.elapsedRealtime()
            if (now >= deadline || retriedAt[endpoint]?.let { now - it < 1_000 } == true) return null
            retriedAt[endpoint] = now
            return try {
                val socket = acquire(mac, sockets, endpoint, token, discovery)
                Log.i("PerebrosDirect", "Authenticated Direct lease via $source")
                DirectLease(DirectPath(endpoint, discovery.network), socket)
            } catch (error: DirectFailure) {
                lastFailure = error
                null
            }
        }
        while (SystemClock.elapsedRealtime() < deadline) {
            upgrade.checkpoint()
            if (Build.VERSION.SDK_INT >= 35 && SystemClock.elapsedRealtime() >= nextPoll) {
                // DHCP can populate the client IP after AP_STA_CONNECTED. Read only this owned group.
                val clients = try {
                    ownedGroup(discovery.ssid, deadline)?.clientList
                } catch (error: Exception) {
                    if (error is InterruptedException) throw error
                    discovery.groupIssue = error.directCode()
                    null
                }
                if (!clients.isNullOrEmpty()) {
                    discovery.sawClients = true
                    for (client in clients) {
                        val endpoint = discovery.hints.client(client.ipAddress) ?: continue
                        tryClient(endpoint, "Android P2P client IPv4")?.let { return it }
                    }
                }
                nextPoll = SystemClock.elapsedRealtime() + 750
            }
            discovery.receive()?.let { tryClient(it, "UDP announcement")?.let { lease -> return lease } }
        }
        lastFailure?.let { throw it }
        val clients = when {
            Build.VERSION.SDK_INT < 35 -> "Android client IP API unavailable"
            discovery.groupIssue != null -> "Android client list unavailable (${discovery.groupIssue})"
            discovery.sawClients -> "P2P clients reported without an on-link IPv4 address"
            else -> "No P2P clients reported by Android"
        }
        val udp = discovery.udpIssue?.let { "UDP unavailable ($it)" } ?: "no valid UDP announcement"
        throw DirectFailure("Discover Mac on Direct", "$clients; $udp" + (lostAck?.let { " (${it.message})" } ?: ""))
    }

    private data class DirectLease(val path: DirectPath, val socket: DirectSocket) : AutoCloseable {
        override fun close() = socket.close()
    }

    private fun acquire(
        mac: PinnedMac, sockets: TransferSockets, endpoint: Endpoint, token: String, discovery: Discovery
    ): DirectSocket {
        // Neither DHCP nor UDP authenticates the Mac.
        val socket = mac.directSocket(sockets, endpoint, "Direct") {
            discovery.network?.bindSocket(it)
            it.bind(InetSocketAddress(discovery.owner, 0))
        }
        try {
            socket.lease(token, discovery.ssid)
            socket.ping()
            return socket
        } catch (error: Exception) {
            runCatching { socket.close() }
            throw error
        }
    }

    private fun removeOwnGroup(setupDeadline: Long = Long.MAX_VALUE) {
        val name = groupName ?: return
        directPhase("Remove Android P2P group") {
            val now = SystemClock.elapsedRealtime()
            val deadline = minOf(setupDeadline, now + 10_000)
            if (now >= deadline) throw DirectFailure("Remove Android P2P group", "Setup deadline expired")
            if (ownedGroup(name, deadline) != null) {
                action(deadline) { wifi.removeGroup(channel, it) }?.let {
                    throw DirectFailure("Remove Android P2P group", "Android P2P reason $it")
                }
                while (SystemClock.elapsedRealtime() < deadline) {
                    if (ownedGroup(name, deadline) == null) return@directPhase
                    Thread.sleep((deadline - SystemClock.elapsedRealtime()).coerceIn(0, 200))
                }
                throw DirectFailure("Remove Android P2P group", "Group still present at cleanup timeout")
            }
        }
        groupName = null
    }

    override fun close() {
        try {
            removeOwnGroup()
        } finally {
            channel.close()
        }
    }
}

fun directAvailable(context: Context): Boolean = context.packageManager.hasSystemFeature(PackageManager.FEATURE_WIFI_DIRECT)
