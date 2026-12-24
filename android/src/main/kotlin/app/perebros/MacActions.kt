package app.perebros

import android.content.Context
import android.content.Intent
import android.os.Build

internal fun Pairings.refreshState(peer: Peer): Pair<Peer, MacState> {
    val (address, state) = contactState(peer)
    return remember(peer, address) to state
}

internal class MacActions(private val context: Context, private val pairings: Pairings) {
    fun pair(enrollment: Enrollment): Peer {
        val token = try {
            PinnedMac(enrollment.pin).pair(enrollment.address, enrollment.code, Build.MODEL)
        } catch (error: HttpError) {
            if (error.status != 403) throw error
            throw ProtocolError("This pairing code expired or was already used. Show a new Android QR on the Mac and scan again.")
        }
        val previous = pairings.get(enrollment.pin)
        if (previous != null && previous.token != token) clearAccess(previous)
        return Peer(enrollment.address, enrollment.pin, token).also(pairings::put)
    }

    fun verifyAddress(peer: Peer, host: String): Pair<Peer, MacState> {
        val candidate = Peer(Endpoint(host, peer.address.port), peer.pin, peer.token)
        val state = PinnedMac(peer.pin).state(candidate.address, peer.token, Build.MODEL)
        pairings.put(candidate)
        return candidate to state
    }

    fun forget(peer: Peer) {
        clearAccess(peer)
        pairings.forget(peer.pin)
    }

    private fun clearAccess(peer: Peer) {
        IncomingSettings(context).autoReceive(peer.pin, false)
        if (DriveService.status.pin == peer.pin) context.stopService(Intent(context, DriveService::class.java))
        val pair = peer.photoPair()
        PhotoBackup.stop(pair)
        PhotoSettings(context).save(pair, PhotoOptions(enabled = false, periodic = false, charging = false))
        SyncRun.cancel(peer)
        SyncStore(context).disable(peer)
        SyncJobService.schedule(context)
        PhotoJobService.schedule(context)
    }

    fun sendText(peer: Peer, text: String): Boolean {
        val (address, _) = contactState(peer)
        PinnedMac(peer.pin).sendText(address, peer.token, text)
        return runCatching {
            TransferHistory(context).record(peer.pin, newId(), "Text message",
                text.toByteArray(Charsets.UTF_8).size.toLong(), received = false)
        }.isSuccess
    }
}
