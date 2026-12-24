package app.perebros

import android.content.Context
import android.os.Build
import android.os.SystemClock
import java.io.IOException
import java.util.Locale

internal class TransferRoute(
    private val context: Context,
    val pin: String,
    private val control: TransferControl
) {
    private val pairings = Pairings(context)
    private var peer = pairings.get(pin) ?: throw ProtocolError("Pair this Mac before transferring files.")
    val mac = PinnedMac(pin)
    val token get() = peer.token

    private var link: DirectLink? = null
    private var direct: Endpoint? = null
    private var note = ""

    fun <T> contact(action: (Endpoint) -> T): Pair<Endpoint, T> {
        val result = Lan.contact(peer, direct) { it to action(it) }
        if (result.first != direct) peer = pairings.remember(peer, result.first)
        return result
    }

    fun onNetwork(mode: String, transfer: () -> String): String {
        val lan = retry("Finding the paired Mac…") {
            contact { mac.files(it, token, Build.MODEL) }.first
        }
        val result = try {
            if (mode == DIRECT || mode == AUTO) tryDirect(lan, mode == AUTO)
            transfer()
        } finally {
            restore(lan)
        }
        return result + note
    }

    private fun tryDirect(lan: Endpoint, automatic: Boolean) {
        try {
            val lanSpeed = if (automatic) {
                control.update("Measuring the existing LAN connection…")
                mac.speed(lan, token)
            } else null
            control.checkpoint()
            val group = DirectLink(context.applicationContext)
            link = group
            val address = group.switch(mac, peer, lan, control::update, control::checkpoint).address
            direct = address
            if (lanSpeed != null) compareLinks(lan, lanSpeed, address)
        } catch (error: InterruptedException) {
            throw error
        } catch (error: Exception) {
            restore(lan)
            note = " Wi-Fi Direct unavailable; used ordinary LAN. ${errorMessage(error)}$note"
        }
    }

    private fun compareLinks(lan: Endpoint, lanSpeed: Double, address: Endpoint) {
        control.update("Measuring Wi-Fi Direct…")
        val directSpeed = mac.speed(address, token)
        val lanRate = rate(lanSpeed)
        val directRate = rate(directSpeed)
        if (directSpeed >= lanSpeed * 1.20 && control.prompt("Wi-Fi Direct: $directRate; LAN: $lanRate. Use Wi-Fi Direct?")) return

        restore(lan)
        note = " Used ordinary LAN ($lanRate vs $directRate on Wi-Fi Direct).$note"
    }

    private fun rate(value: Double) = String.format(Locale.US, "%.1f MB/s", value / 1_000_000)

    private fun restore(lan: Endpoint) {
        val group = link ?: return
        try {
            val address = direct ?: return
            control.update("Restoring the Mac’s original network…")
            if (!group.restore(mac, peer, address, lan)) note = " The Mac did not confirm restore; check its Wi-Fi."
        } finally {
            try {
                group.close()
            } catch (_: Exception) {
                note += " Android did not confirm closing Wi-Fi Direct."
            }
            direct = null
            link = null
        }
    }

    fun <T> retry(message: String, action: () -> T): T {
        var deadline = 0L
        while (true) {
            control.checkpoint()
            try {
                return action()
            } catch (error: IOException) {
                val now = SystemClock.elapsedRealtime()
                if (deadline == 0L) deadline = now + 38_000
                if (error is ProtocolError || error is HttpError && error.status != 409 || now >= deadline) throw error
                control.update(message)
                repeat(8) {
                    Thread.sleep(250)
                    control.checkpoint()
                }
            }
        }
    }
}
