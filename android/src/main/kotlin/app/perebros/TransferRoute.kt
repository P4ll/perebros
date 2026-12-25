package app.perebros

import android.content.Context
import android.os.Build
import android.os.SystemClock
import java.io.IOException
import java.net.Proxy
import java.util.Locale

internal class TransferRoute(
    private val context: Context,
    val pin: String,
    private val control: TransferControl
) {
    private val pairings = Pairings(context)
    private var peer = pairings.get(pin) ?: throw ProtocolError("Pair this Mac before transferring files.")
    private val lanMac = PinnedMac(pin, control.sockets)
    private var directMac: PinnedMac? = null
    val mac get() = directMac ?: lanMac
    val token get() = peer.token

    private var upgrade: DirectUpgrade? = null
    private var direct: Endpoint? = null
    private var automatic = false
    private var canPrepare = false
    private var retiring: DirectUpgrade? = null
    private var note = ""

    fun <T> contact(action: (Endpoint) -> T): Pair<Endpoint, T> {
        direct?.let { return it to action(it) }
        return Lan.contact(peer) {
            val subnet = (upgrade ?: retiring)?.takeUnless { it.cleanedUp }?.subnet
            if (subnet != null && it.host.startsWith(subnet)) throw IOException("Wi-Fi Direct is no longer selected.")
            it to action(it)
        }.also {
            peer = pairings.remember(peer, it.first)
        }
    }

    fun onNetwork(mode: String, transfer: () -> String): String {
        val (_, state) = retry("Finding the paired Mac…") {
            contact { mac.state(it, token, Build.MODEL) }
        }
        automatic = mode == AUTO
        if (mode == DIRECT || automatic) {
            canPrepare = state.directHandoff
            if (!canPrepare) note = " This Mac does not support Wi-Fi Direct handoff; used ordinary LAN."
        }
        val result = try {
            transfer()
        } finally {
            dataFinished()
        }
        return result + note
    }

    fun prepare(lan: Endpoint) {
        val attempt = upgrade
        if (direct == null && attempt != null && attempt.lan != lan) {
            note = " The Mac’s LAN address changed; resumed over ordinary LAN."
            dataFinished()
        }
        if (!canPrepare) return
        control.checkpoint()
        canPrepare = false
        upgrade = DirectUpgrade(context.applicationContext, peer, lan, control)
    }

    fun handoffPoint() {
        control.checkpoint()
        if (direct == null && upgrade?.approved == true) throw Cutover
    }

    fun dataFinished() {
        val attempt = upgrade ?: return
        if (direct == null && note.isEmpty()) attempt.failure?.let { note = unavailable(it) }
        retiring = attempt
        attempt.close()
        direct = null
        directMac = null
        upgrade = null
    }

    private fun switch() {
        val attempt = checkNotNull(upgrade)
        try {
            // Compare the same probe without competing with the file that just yielded the route.
            val lanSpeed = if (automatic) {
                control.update("Measuring the existing LAN connection…")
                directPhase("Measure LAN speed") { mac.speed(attempt.lan, token) }
            } else null
            val (address, network) = attempt.connect()
            val routedMac = network?.let {
                PinnedMac(pin, control.sockets) { url -> it.openConnection(url, Proxy.NO_PROXY) }
            } ?: lanMac
            if (lanSpeed == null || preferDirect(lanSpeed, address, routedMac)) {
                direct = address
                directMac = routedMac
            } else {
                dataFinished()
            }
        } catch (error: Exception) {
            control.checkpoint()
            note = unavailable(error)
            dataFinished()
        }
    }

    private fun preferDirect(lanSpeed: Double, address: Endpoint, mac: PinnedMac): Boolean {
        control.update("Measuring Wi-Fi Direct…")
        val directSpeed = directPhase("Measure Direct speed") { mac.speed(address, token) }
        val lanRate = rate(lanSpeed)
        val directRate = rate(directSpeed)
        if (directSpeed >= lanSpeed * 1.20 && control.prompt("Wi-Fi Direct: $directRate; LAN: $lanRate. Use Wi-Fi Direct?")) return true

        note = " Used ordinary LAN ($lanRate vs $directRate on Wi-Fi Direct)."
        return false
    }

    private fun rate(value: Double) = String.format(Locale.US, "%.1f MB/s", value / 1_000_000)

    private fun unavailable(error: Exception) =
        " Wi-Fi Direct unavailable; used ordinary LAN. " +
            (if (error is DirectFailure) error.message else error.directCode())

    fun <T> retry(message: String, action: () -> T): T {
        var deadline = 0L
        while (true) {
            control.checkpoint()
            try {
                return action()
            } catch (_: Cutover) {
                switch()
                deadline = 0L
            } catch (error: IOException) {
                control.checkpoint()
                if (error is ProtocolError || error is HttpError && error.status != 409) throw error
                if (direct != null && error !is HttpError) {
                    note = " Wi-Fi Direct transfer lost (${error.directCode()}); resumed over ordinary LAN."
                    dataFinished()
                    deadline = 0L
                } else if (error !is HttpError && upgrade != null) {
                    note = unavailable(upgrade?.failure ?: DirectFailure("LAN transfer during Direct setup", error.directCode()))
                    dataFinished()
                }
                val now = SystemClock.elapsedRealtime()
                if (deadline == 0L) deadline = now + 38_000
                if (now >= deadline) throw error
                control.update(message)
                repeat(8) {
                    Thread.sleep(250)
                    control.checkpoint()
                }
            }
        }
    }

    private object Cutover : RuntimeException(null, null, false, false)
}
