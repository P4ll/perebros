package app.perebros

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.View
import java.util.concurrent.Executors

@Suppress("DEPRECATION")
class MainActivity : Activity() {
    private val io = Executors.newSingleThreadExecutor()
    private lateinit var pairings: Pairings
    private lateinit var screen: MainScreen
    private lateinit var dialogs: MainDialogs
    private var selected: Peer? = null
    private lateinit var pending: ArrayList<Uri>
    private var files = emptyList<RemoteFile>()
    private var mode = LAN
    private var feedback = ""
    private var loading = false
    private var requestedPermission: (() -> Unit)? = null
    private var permissionDenied: (() -> Unit)? = null
    private var wasRunning = false
    private val changes: (TransferService.Status) -> Unit = { state ->
        if (wasRunning != state.running) render() else screen.showStatus(state, feedback, loading)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        pairings = Pairings(this)
        val selectionPin = savedInstanceState?.getString("peer")
        mode = savedInstanceState?.getString("mode") ?: LAN
        pending = savedInstanceState?.getParcelableArrayList<Uri>("shares") ?: arrayListOf()
        screen = MainScreen(this, TransferService.Companion::pause, TransferService.Companion::choose)
        dialogs = MainDialogs(this)
        setContentView(screen.root)
        val peers = pairings.all()
        select(peers.firstOrNull { it.pin == selectionPin } ?: peers.firstOrNull())
        render()
        if (savedInstanceState == null) consume(intent) else refresh()
    }

    override fun onStart() {
        super.onStart()
        Lan.hold(applicationContext, this)
        TransferService.observe(changes)
    }

    override fun onStop() {
        TransferService.unobserve(changes)
        Lan.release(this)
        super.onStop()
    }

    override fun onDestroy() {
        io.shutdownNow()
        super.onDestroy()
    }

    override fun onSaveInstanceState(state: Bundle) {
        state.putString("peer", selected?.pin)
        state.putString("mode", mode)
        state.putParcelableArrayList("shares", pending)
        super.onSaveInstanceState(state)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        consume(intent)
    }

    private fun consume(incoming: Intent?) {
        when (incoming?.action) {
            Intent.ACTION_VIEW -> offerPair(incoming.dataString.orEmpty())
            Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE -> receiveShares(sharedUris(incoming))
            else -> refresh()
        }
        // The single-use code is not retained in the activity Intent or saved state.
        intent = Intent(this, MainActivity::class.java)
    }

    private fun sharedUris(incoming: Intent): List<Uri> = try {
        val extra = if (incoming.action == Intent.ACTION_SEND) {
            listOfNotNull(incoming.getParcelableExtra<Uri>(Intent.EXTRA_STREAM))
        } else incoming.uriList(Intent.EXTRA_STREAM).orEmpty()
        val clips = incoming.clipData?.let { clip ->
            (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri }
        }.orEmpty()
        (extra + clips).filter { it.scheme == "content" }.distinct()
    } catch (_: RuntimeException) {
        emptyList()
    }

    private fun receiveShares(uris: List<Uri>) {
        if (uris.isEmpty()) {
            feedback = "No files were shared. Share files from an Android file or photo app."
        } else {
            pending.addAll(uris.filterNot { it in pending })
            feedback = if (selected == null) "Pair a Mac first, then send the shared files." else "Ready to send shared files."
        }
        render()
    }

    private fun render() {
        val state = TransferService.status
        wasRunning = state.running
        screen.reset(state.running)
        if (!state.running) renderActions()
        screen.showStatus(state, feedback, loading)
    }

    private fun renderActions() {
        val peer = selected
        val count = if (peer == null) 0 else runCatching {
            Jobs(this).read().count { it.pin == peer.pin }
        }.getOrDefault(0)
        if (peer == null) {
            screen.pairing(::scan, ::paste)
        } else {
            screen.device(peer, mode, manage = { manageMac(it, peer, count) }, chooseMode = ::chooseMode)
        }
        if (pending.isNotEmpty()) {
            screen.sharedSelection(pending.size, peer,
                send = { begin(it, shares = ArrayList(pending)) },
                clear = { pending.clear(); render() })
        }
        if (peer == null) return
        if (count > 0) {
            screen.resumeTransfers(count,
                resume = { begin(peer) },
                discard = { dialogs.confirmDiscard { begin(peer, discard = true) } })
        }
        screen.sharedFiles(files, ::refresh) { begin(peer, file = it) }
        if (pending.isEmpty()) screen.sendInstructions()
    }

    private fun show(text: String) {
        feedback = text
        screen.showStatus(TransferService.status, feedback, loading)
    }

    private fun select(peer: Peer?) {
        selected = peer
        files = emptyList()
        feedback = ""
    }

    private fun switchMac(peer: Peer?) {
        select(peer)
        render()
        refresh()
    }

    private fun manageMac(anchor: View, peer: Peer, countPending: Int) {
        dialogs.manageMac(anchor,
            choose = if (pairings.all().size > 1) ::chooseMac else null,
            scan = ::scan,
            paste = ::paste,
            manual = { manual(peer) },
            forget = { forget(peer, countPending) })
    }

    private fun chooseMac() {
        dialogs.chooseMac(pairings.all(), ::switchMac)
    }

    private fun forget(peer: Peer, countPending: Int) {
        if (countPending > 0) {
            show("Resume or discard pending transfers before forgetting this Mac.")
            return
        }
        dialogs.confirmForget {
            pairings.forget(peer.pin)
            switchMac(pairings.all().firstOrNull())
        }
    }

    private fun chooseMode() {
        dialogs.chooseMode(mode) { selectedMode, dialog ->
            mode = selectedMode
            dialog.dismiss()
            render()
        }
    }

    private fun manual(peer: Peer) {
        dialogs.textDialog("Mac’s LAN IPv4 address", peer.address.host, "The saved port and TLS pin still apply.") { host ->
            if (!isIpv4(host)) {
                show("Enter a valid IPv4 address, for example 192.168.1.10.")
                return@textDialog
            }
            verifyAddress(peer, host)
        }
    }

    private fun verifyAddress(peer: Peer, host: String) {
        val candidate = Peer(Endpoint(host, peer.address.port), peer.pin, peer.token)
        launch("Checking the Mac’s identity…", work = {
            val result = PinnedMac(peer.pin).files(candidate.address, peer.token)
            pairings.put(candidate)
            result
        }) { result ->
            select(candidate)
            files = result
            show("Verified pinned Mac at $host.")
        }
    }

    private fun paste() {
        dialogs.textDialog("Paste pairing link", "", "Paste the perebros:// link shown on the Mac.", ::offerPair)
    }

    private fun scan() {
        permitted(Manifest.permission.CAMERA, denied = { show("Camera permission denied. You can paste the pairing link.") }) {
            startActivityForResult(Intent(this, ScanActivity::class.java), 2)
        }
    }

    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        super.onActivityResult(request, result, data)
        if (request == 2 && result == RESULT_OK) offerPair(data?.getStringExtra("link").orEmpty())
    }

    private fun offerPair(link: String) {
        if (TransferService.status.running || loading) {
            show("Wait for the current operation, then open the pairing link again.")
            return
        }
        val enrollment = Enrollment.parse(link)
        if (enrollment == null) {
            show("Invalid Perebros pairing link.")
            return
        }
        dialogs.confirmPair(enrollment) { pair(enrollment) }
    }

    private fun pair(enrollment: Enrollment) {
        val address = enrollment.address
        launch("Pairing with ${address.host}…", work = {
            val token = try {
                PinnedMac(enrollment.pin).pair(address, enrollment.code)
            } catch (error: HttpError) {
                if (error.status != 403) throw error
                throw ProtocolError("This pairing code expired or was already used. Show a new Android QR on the Mac and scan again.")
            }
            Peer(address, enrollment.pin, token).also(pairings::put)
        }) { peer ->
            select(peer)
            show("Paired with ${address.host}.")
        }
    }

    private fun refresh() {
        val peer = selected ?: return
        launch("Looking for the paired Mac…", work = {
            val client = PinnedMac(peer.pin)
            val (address, result) = Lan.contact(peer) { it to client.files(it, peer.token) }
            pairings.remember(peer, address) to result
        }) { (updated, result) ->
            selected = updated
            files = result
            show(if (result.isEmpty()) "The Mac is not sharing files yet." else "Connected to the paired Mac.")
        }
    }

    private fun <T> launch(waiting: String, work: () -> T, success: (T) -> Unit) {
        if (loading || TransferService.status.running) return
        loading = true
        show(waiting)
        io.execute {
            val result = try {
                work()
            } catch (error: Exception) {
                complete { show(errorMessage(error)) }
                return@execute
            }
            complete { success(result) }
        }
    }

    private fun complete(update: () -> Unit) {
        runOnUiThread {
            if (isDestroyed) return@runOnUiThread
            loading = false
            update()
            render()
        }
    }

    private fun begin(peer: Peer, shares: ArrayList<Uri>? = null, file: RemoteFile? = null, discard: Boolean = false) {
        if (loading || TransferService.status.running) return
        chooseConnection(discard) { connection ->
            requestNotifications { startTransfer(peer, connection, shares, file, discard) }
        }
    }

    private fun chooseConnection(discard: Boolean, start: (String) -> Unit) {
        when {
            mode == LAN || discard -> start(LAN)
            !directAvailable(this) -> {
                show("Wi-Fi Direct is unavailable; using LAN.")
                start(LAN)
            }
            else -> dialogs.confirmDirect(mode == AUTO, useLan = { start(LAN) }) {
                permitted(directPermission(), denied = { start(LAN) }) { start(mode) }
            }
        }
    }

    private fun requestNotifications(start: () -> Unit) {
        if (Build.VERSION.SDK_INT >= 33) {
            val preferences = getPreferences(MODE_PRIVATE)
            if (!preferences.getBoolean("asked-for-notifications", false)) {
                preferences.edit().putBoolean("asked-for-notifications", true).apply()
                permitted(Manifest.permission.POST_NOTIFICATIONS, denied = start, allowed = start)
                return
            }
        }
        start()
    }

    private fun startTransfer(peer: Peer, connection: String, shares: ArrayList<Uri>?, file: RemoteFile?, discard: Boolean) {
        val transfer = Intent(this, TransferService::class.java)
            .putExtra("pin", peer.pin)
            .putExtra("mode", connection)
            .putExtra("discard", discard)
        if (shares != null) {
            transfer.putParcelableArrayListExtra("uris", shares)
            transfer.clipData = ClipData.newRawUri("Shared files", shares.first()).also { clip ->
                for (i in 1 until shares.size) clip.addItem(ClipData.Item(shares[i]))
            }
            transfer.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        if (file != null) transfer.putExtra("file", file.id).putExtra("name", file.name).putExtra("size", file.size)
        try {
            feedback = ""
            startForegroundService(transfer)
            if (shares != null) pending.removeAll(shares.toSet())
        } catch (error: Exception) {
            show(errorMessage(error))
        }
    }

    private fun permitted(permission: String, denied: () -> Unit, allowed: () -> Unit) {
        if (checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED) {
            allowed()
            return
        }
        permissionDenied = denied
        requestedPermission = allowed
        requestPermissions(arrayOf(permission), 1)
    }

    override fun onRequestPermissionsResult(request: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(request, permissions, results)
        if (request != 1) return
        val action = if (results.firstOrNull() == PackageManager.PERMISSION_GRANTED) requestedPermission else permissionDenied
        requestedPermission = null
        permissionDenied = null
        action?.invoke()
    }
}
