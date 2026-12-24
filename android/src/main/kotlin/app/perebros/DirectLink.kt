package app.perebros

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pGroup
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Looper
import android.os.SystemClock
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

class DirectLink(context: Context) : Closeable {
    private val wifi = context.getSystemService(WifiP2pManager::class.java)
        ?: throw ProtocolError("Wi-Fi Direct is not available on this phone.")
    private val channel = wifi.initialize(context, Looper.getMainLooper(), null)
        ?: throw ProtocolError("Could not open Wi-Fi Direct.")
    private var groupName: String? = null

    private fun <T> await(future: CompletableFuture<T>, seconds: Long = 5): T = try {
        future.get(seconds, TimeUnit.SECONDS)
    } catch (_: TimeoutException) { throw ProtocolError("Wi-Fi Direct did not respond.") }

    private fun action(register: (WifiP2pManager.ActionListener) -> Unit): Boolean {
        val result = CompletableFuture<Boolean>()
        register(object : WifiP2pManager.ActionListener {
            override fun onSuccess() { result.complete(true) }
            override fun onFailure(reason: Int) { result.complete(false) }
        })
        return await(result)
    }

    private fun group(): WifiP2pGroup? {
        val result = CompletableFuture<WifiP2pGroup?>()
        wifi.requestGroupInfo(channel) { result.complete(it) }
        return await(result)
    }

    private fun owner(): String? {
        val result = CompletableFuture<String?>()
        wifi.requestConnectionInfo(channel) { info ->
            result.complete(info?.takeIf { it.groupFormed && it.isGroupOwner }?.groupOwnerAddress?.hostAddress)
        }
        return await(result)
    }

    private fun ownedGroup(name: String) = group()?.takeIf { it.isGroupOwner && it.networkName == name }

    private fun waitForGroup(name: String, checkpoint: () -> Unit): Boolean {
        val deadline = SystemClock.elapsedRealtime() + 10_000
        do {
            checkpoint()
            if (ownedGroup(name) != null && owner()?.let(::isPrivateIpv4) == true) return true
            Thread.sleep(350)
        } while (SystemClock.elapsedRealtime() < deadline)
        return false
    }

    private fun createGroup(publish: (String) -> Unit, checkpoint: () -> Unit): WifiP2pGroup {
        if (group() != null) throw ProtocolError("A Wi-Fi Direct group already exists. Perebros will not disconnect it.")
        val name = "DIRECT-PR-Perebros-${newId().take(6)}"
        val password = newId()
        for (band in listOf(WifiP2pConfig.GROUP_OWNER_BAND_5GHZ, WifiP2pConfig.GROUP_OWNER_BAND_AUTO)) {
            checkpoint()
            publish(if (band == WifiP2pConfig.GROUP_OWNER_BAND_5GHZ) "Opening a 5 GHz Wi-Fi Direct group…"
                else "5 GHz Wi-Fi Direct unavailable. Trying the available band…")
            val config = WifiP2pConfig.Builder().setNetworkName(name).setPassphrase(password)
                .setGroupOperatingBand(band).enablePersistentMode(false).build()
            groupName = name
            if (action { wifi.createGroup(channel, config, it) } && waitForGroup(name, checkpoint)) {
                return ownedGroup(name) ?: throw ProtocolError("The Wi-Fi Direct group disappeared.")
            }
            removeOwnGroup()
        }
        throw ProtocolError("This phone could not create a Wi-Fi Direct group.")
    }

    fun switch(
        mac: PinnedMac, peer: Peer, lan: Endpoint, publish: (String) -> Unit, checkpoint: () -> Unit
    ): DirectSession {
        val current = createGroup(publish, checkpoint)
        val owner = owner()?.takeIf(::isPrivateIpv4) ?: throw ProtocolError("No private Wi-Fi Direct address.")
        val ssid = current.networkName
        val passphrase = current.passphrase ?: throw ProtocolError("Android did not provide Wi-Fi Direct credentials.")
        var candidate: Endpoint? = null
        var mayHaveSwitched = false
        try {
            DatagramSocket(null).use { listener ->
                listener.bind(InetSocketAddress(45_437))
                listener.soTimeout = 500
                checkpoint()
                publish("Approve the temporary Wi-Fi switch on your Mac.")
                mayHaveSwitched = true
                try {
                    mac.direct(lan, peer.token, ssid, passphrase, owner)
                } catch (error: HttpError) {
                    mayHaveSwitched = false
                    throw error
                } catch (_: IOException) {
                    // The old route can close just after the Mac accepts.
                }
                publish("Waiting for the Mac to join Wi-Fi Direct…")
                val buffer = ByteArray(64)
                val packet = DatagramPacket(buffer, buffer.size)
                val deadline = SystemClock.elapsedRealtime() + 32_000
                val prefix = owner.substringBeforeLast('.') + "."
                while (SystemClock.elapsedRealtime() < deadline) {
                    checkpoint()
                    val endpoint = listener.receiveCandidate(packet, owner, prefix, lan.port) ?: continue
                    candidate = endpoint
                    try {
                        mac.files(endpoint, peer.token, Build.MODEL)
                        return DirectSession(endpoint)
                    } catch (_: IOException) { /* An unauthenticated hint can never select the Mac. */ }
                }
                throw ProtocolError("The Mac did not appear on Wi-Fi Direct.")
            }
        } catch (error: Exception) {
            if (mayHaveSwitched) {
                publish("Wi-Fi Direct failed. Returning to the Mac’s original network…")
                restore(mac, peer, candidate, lan)
            }
            throw error
        }
    }

    private fun DatagramSocket.receiveCandidate(
        packet: DatagramPacket, owner: String, prefix: String, port: Int
    ): Endpoint? {
        packet.length = packet.data.size
        try {
            receive(packet)
        } catch (_: SocketTimeoutException) {
            return null
        }
        val sender = (packet.address as? Inet4Address)?.hostAddress ?: return null
        if (!sender.startsWith(prefix) || sender == owner || !isPrivateIpv4(sender)) return null
        if (String(packet.data, 0, packet.length, Charsets.US_ASCII) != "Perebros/1 $port") return null
        return Endpoint(sender, port)
    }

    fun restore(mac: PinnedMac, peer: Peer, direct: Endpoint?, lan: Endpoint): Boolean {
        // Do not follow another unauthenticated datagram or restore a different Mac.
        for (address in (listOfNotNull(direct, lan) + Lan.candidates(peer)).distinct()) {
            try { mac.restore(address, peer.token); return true } catch (_: IOException) { }
        }
        return false
    }

    private fun removeOwnGroup() {
        val name = groupName ?: return
        if (ownedGroup(name) != null && !action { wifi.removeGroup(channel, it) }) {
            throw ProtocolError("Android could not close the Perebros Wi-Fi Direct group.")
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

class DirectSession(val address: Endpoint)

fun directAvailable(context: Context): Boolean = context.packageManager.hasSystemFeature(PackageManager.FEATURE_WIFI_DIRECT)
