package app.perebros

import android.Manifest
import android.app.Activity
import android.app.NotificationManager
import android.content.ClipboardManager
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
    private lateinit var macs: MacActions
    private lateinit var history: TransferHistory
    private lateinit var incomingSettings: IncomingSettings
    private lateinit var screen: MainScreen
    private lateinit var dialogs: MainDialogs
    private var selected: Peer? = null
    private lateinit var pending: ArrayList<Uri>
    private var pendingText: String? = null
    private var folderPin: String? = null
    private var remote = MacState(emptyList(), emptyList())
    private var mode = LAN
    private var feedback = ""
    private var loading = false
    private var requestedPermission: (() -> Unit)? = null
    private var permissionDenied: (() -> Unit)? = null
    private var wasRunning = false
    private var wasListening = false
    private val changes: (TransferService.Status) -> Unit = { state ->
        if (state.running && !wasRunning) feedback = ""
        if (wasRunning != state.running || wasListening != state.listening) render()
        else screen.showStatus(state, feedback, loading)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        pairings = Pairings(this)
        macs = MacActions(this, pairings)
        history = TransferHistory(this)
        incomingSettings = IncomingSettings(this)
        val selectionPin = savedInstanceState?.getString("peer")
        mode = savedInstanceState?.getString("mode") ?: LAN
        pending = savedInstanceState?.getParcelableArrayList<Uri>("shares") ?: arrayListOf()
        pendingText = savedInstanceState?.getString("shared-text")
        folderPin = savedInstanceState?.getString("folder-pin")
        screen = MainScreen(this, TransferService.Companion::pause, TransferService.Companion::choose)
        dialogs = MainDialogs(this)
        setContentView(screen.root)
        val peers = pairings.all()
        select(peers.firstOrNull { it.pin == selectionPin } ?: peers.firstOrNull())
        render()
        if (savedInstanceState == null) consume(intent)
    }

    override fun onStart() {
        super.onStart()
        Lan.hold(applicationContext, this)
        TransferService.observe(changes)
        InboxWatcher.foreground(this, ::showSnapshot)
    }

    override fun onStop() {
        InboxWatcher.foreground(this, null)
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
        state.putString("shared-text", pendingText)
        state.putString("folder-pin", folderPin)
        super.onSaveInstanceState(state)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        consume(intent)
    }

    private fun consume(incoming: Intent?) {
        when (incoming?.action) {
            Intent.ACTION_VIEW -> offerPair(incoming.dataString.orEmpty())
            OPEN_INBOX -> {
                val pin = incoming.data?.schemeSpecificPart
                pairings.find(pin)?.let(::switchMac)
                screen.root.smoothScrollTo(0, 0)
            }
            Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE -> receiveShare(incoming)
        }
        // The single-use code is not retained in the activity Intent or saved state.
        intent = Intent(this, MainActivity::class.java)
    }

    private fun receiveShare(incoming: Intent) {
        val uris = incoming.sharedUris()
        if (uris.isNotEmpty()) {
            if (incoming.action == Intent.ACTION_SEND && incoming.type == "application/pdf") {
                val pin = runCatching { incoming.getStringExtra("scannerPin") }.getOrNull()
                pairings.find(pin)?.let(::select)
            }
            uris.filterNotTo(pending) { it in pending }
            feedback = if (selected == null) "Pair a Mac first, then send the shared files." else "Ready to send shared files."
        } else {
            try {
                pendingText = incoming.sharedText()
                feedback = if (selected == null) "Pair a Mac first to send this text." else "Review shared text before sending."
            } catch (error: ProtocolError) {
                feedback = error.detail
            }
        }
        render()
        InboxWatcher.refreshSoon()
    }

    private fun render() {
        val state = TransferService.status
        wasRunning = state.running
        wasListening = state.listening
        screen.reset(state.running)
        if (!state.running) renderActions()
        screen.showStatus(state, feedback, loading)
    }

    private fun renderActions() {
        val peer = selected
        if (peer == null) {
            screen.pairing(::scan, ::paste)
            renderPending(null)
        } else {
            val count = runCatching { Jobs(this).read().count { it.pin == peer.pin } }.getOrDefault(0)
            val (incoming, shared) = remote.files.partition { it.target != null }
            screen.device(peer, mode, manage = { manageMac(it, peer, count) }, chooseMode = ::chooseMode)
            screen.incomingFiles(incoming, { history.saved(peer.pin, it.id) },
                preview = { preview(peer, it) }, accept = { begin(peer, file = it) })
            renderPending(peer)
            renderTransfers(peer, count, shared)
        }
        screen.history { dialogs.history(history.entries()) }
        if (peer != null) {
            screen.tools(
                sync = { openModule(peer, SyncActivity::class.java) },
                photos = { openModule(peer, PhotoActivity::class.java) },
                drive = { openModule(peer, DriveActivity::class.java) })
        }
    }

    private fun renderPending(peer: Peer?) {
        if (pending.isNotEmpty()) {
            screen.sharedSelection(pending.size, peer,
                send = { begin(it, shares = ArrayList(pending)) },
                clear = { pending.clear(); render() })
        }
        pendingText?.let {
            screen.sharedText(peer, review = { compose(it) }, clear = { pendingText = null; render() })
        }
    }

    private fun renderTransfers(peer: Peer, count: Int, shared: List<RemoteFile>) {
        if (count > 0) {
            screen.resumeTransfers(count,
                resume = { begin(peer) },
                discard = { dialogs.confirmDiscard { begin(peer, discard = true) } })
        }
        screen.clipboard(remote.messages, compose = { compose("") }, read = ::readMessage)
        screen.sharedFiles(shared, ::refresh, { preview(peer, it) }) { begin(peer, file = it) }
        screen.sendInstructions { chooseFolder(peer) }
        screen.inboxSettings(incomingSettings.autoReceive(peer.pin), TransferService.status.listening,
            toggleAuto = { toggleAutoReceive(peer.pin) },
            toggleListening = ::toggleListening, notifications = ::enableInboxNotifications)
    }

    private fun toggleAutoReceive(pin: String) {
        val enabled = !incomingSettings.autoReceive(pin)
        incomingSettings.autoReceive(pin, enabled)
        feedback = if (enabled) "This Mac’s addressed files will be saved automatically while listening."
            else "Automatic receiving is off for this Mac."
        render()
        InboxWatcher.refreshSoon()
    }

    private fun show(text: String) {
        feedback = text
        screen.showStatus(TransferService.status, feedback, loading)
    }

    private fun select(peer: Peer?) {
        selected = peer
        remote = MacState(emptyList(), emptyList())
        feedback = ""
    }

    private fun switchMac(peer: Peer?) {
        select(peer)
        render()
        InboxWatcher.refreshSoon()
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
            try {
                macs.forget(peer)
            } catch (error: Exception) {
                show(errorMessage(error))
                return@confirmForget
            }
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
        launch("Checking the Mac’s identity…", work = { macs.verifyAddress(peer, host) }) { (candidate, result) ->
            select(candidate)
            remote = result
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
        if (request == 3) {
            val pin = folderPin
            folderPin = null
            val peer = pairings.find(pin) ?: return
            val tree = data?.data?.takeIf { it.scheme == "content" } ?: return
            if (result == RESULT_OK) dialogs.confirmFolder(peer) { begin(peer, folder = tree) }
        }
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
        launch("Pairing with ${address.host}…", work = { macs.pair(enrollment) }) { peer ->
            select(peer)
            show("Paired with ${address.host}.")
            InboxWatcher.refreshSoon()
        }
    }

    private fun refresh() {
        val peer = selected ?: return
        launch("Looking for the paired Mac…", work = { pairings.refreshState(peer) }) { (updated, result) ->
            if (selected?.pin == updated.pin) {
                selected = updated
                remote = result
                show("Connected to the paired Mac.")
            }
        }
    }

    private fun showSnapshot(peer: Peer, state: MacState) {
        val current = selected ?: return
        if (current.pin != peer.pin || current.token != peer.token || loading || TransferService.status.running) return
        if (remote == state && peer.address == current.address) return
        selected = peer
        remote = state
        render()
    }

    private fun compose(initial: String) {
        val peer = selected ?: return
        dialogs.composeText(peer, initial, paste = {
            getSystemService(ClipboardManager::class.java).primaryClip?.takeIf { it.itemCount > 0 }
                ?.getItemAt(0)?.text
        }) { text ->
            pendingText = text
            launch("Sending text to the Mac…", work = { macs.sendText(peer, text) }) { logged ->
                if (pendingText == text) pendingText = null
                show(if (logged) "Text sent to the Mac." else "Text sent. Its history could not be saved.")
            }
        }
    }

    private fun readMessage(message: RemoteMessage) {
        dialogs.readMessage(message, copy = {
            copyPrivateText("Perebros text", message.text)
            show("Copied text to the clipboard.")
        }, open = { link ->
            try {
                startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(link).normalizeScheme()).addCategory(Intent.CATEGORY_BROWSABLE))
            } catch (_: android.content.ActivityNotFoundException) {
                show("No browser is available for this link.")
            }
        })
    }

    private fun toggleListening() {
        val service = Intent(this, TransferService::class.java)
        if (TransferService.status.listening) {
            startService(service.setAction(STOP_LISTENING))
        } else {
            enableInboxNotifications { startListening(service) }
        }
    }

    private fun startListening(service: Intent) {
        try {
            val manager = getSystemService(NotificationManager::class.java)
            if (!manager.areNotificationsEnabled() ||
                manager.getNotificationChannel(TRANSFER_CHANNEL)?.importance == NotificationManager.IMPORTANCE_NONE) {
                show("Enable File transfers notifications in Android Settings to start background listening.")
            } else startForegroundService(service.setAction(LISTEN))
        } catch (error: Exception) {
            show(errorMessage(error))
        }
    }

    private fun enableInboxNotifications() = enableInboxNotifications {
        show("Incoming notifications are enabled unless blocked in Android Settings.")
        InboxWatcher.refreshSoon()
    }

    private fun enableInboxNotifications(allowed: () -> Unit) {
        if (Build.VERSION.SDK_INT >= 33) {
            permitted(Manifest.permission.POST_NOTIFICATIONS, denied = {
                show("Allow notifications in Android Settings for incoming alerts and background listening.")
            }, allowed = allowed)
        } else allowed()
    }

    private fun openModule(peer: Peer, activity: Class<out Activity>) {
        startActivity(Intent(this, activity).putExtra("pin", peer.pin))
    }

    private fun preview(peer: Peer, file: RemoteFile) {
        startActivity(Intent(this, PreviewActivity::class.java).putExtra("pin", peer.pin).putDownload(file))
    }

    private fun chooseFolder(peer: Peer) {
        try {
            folderPin = peer.pin
            startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION), 3)
        } catch (_: android.content.ActivityNotFoundException) {
            folderPin = null
            show("Android Files is unavailable.")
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

    private fun begin(peer: Peer, shares: ArrayList<Uri>? = null, file: RemoteFile? = null,
                      folder: Uri? = null, discard: Boolean = false) {
        if (loading || TransferService.status.running) return
        chooseConnection(discard) { connection ->
            requestNotifications {
                val transfer = transferIntent(peer.pin, connection).putExtra("discard", discard)
                if (shares != null) transfer.putShares(shares)
                if (file != null) transfer.putDownload(file)
                if (folder != null) transfer.putFolder(folder)
                startTransfer(transfer, shares)
            }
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

    private fun startTransfer(transfer: Intent, shares: ArrayList<Uri>?) {
        try {
            if (!TransferService.submit(this, transfer)) {
                show("Another transfer is starting. Try again when it finishes.")
                return
            }
            feedback = ""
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
