package app.perebros

import android.content.Context
import android.graphics.Typeface
import android.text.SpannableString
import android.text.Spanned
import android.text.format.Formatter
import android.text.style.StyleSpan
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView

internal class MainScreen(
    private val context: Context,
    private val pause: () -> Unit,
    private val chooseLink: (Boolean) -> Unit
) {
    private val content = LinearLayout(context).apply {
        orientation = LinearLayout.VERTICAL
        val side = context.dp(maxOf(18, (resources.configuration.screenWidthDp - 540) / 2))
        setPadding(side, context.dp(24), side, context.dp(32))
    }

    val root = content.scrollingScreen()

    private lateinit var statusCard: LinearLayout
    private lateinit var message: TextView
    private lateinit var progress: ProgressBar
    private lateinit var decisionActions: LinearLayout
    private lateinit var actions: LinearLayout

    fun reset(running: Boolean) {
        content.removeAllViews()
        content.caption("Perebros", 25f, heading = true).apply {
            gravity = Gravity.CENTER_VERTICAL
            startIcon(R.drawable.perebros, 12)
        }
        statusCard = content.card()
        if (running) statusCard.caption("File transfer", 21f, heading = true)
        message = statusCard.caption("")
        message.accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        progress = ProgressBar(context, null, android.R.attr.progressBarStyleHorizontal)
        statusCard.addView(progress)
        decisionActions = statusCard.column()
        actions = content.column()
    }

    fun pairing(scan: () -> Unit, paste: () -> Unit) {
        val panel = actions.card(28)
        val art = ImageView(context).apply {
            setImageResource(R.drawable.pair_devices)
            adjustViewBounds = true
            maxHeight = context.dp(200)
        }
        panel.addView(art, LinearLayout.LayoutParams(-1, -2))
        panel.caption("Pair your Mac", 27f, heading = true).gravity = Gravity.CENTER
        val step = "Pair Android App"
        val help = SpannableString("In the Perebros menu on your Mac, choose $step. The browser QR is for the web version only.")
        val start = help.indexOf(step)
        help.setSpan(StyleSpan(Typeface.BOLD), start, start + step.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        panel.caption(help, 16f).apply {
            gravity = Gravity.CENTER
            setPadding(0, context.dp(6), 0, context.dp(16))
        }
        panel.button("Scan Mac pairing QR", primary = true, icon = R.drawable.scan, click = scan)
        panel.button("Paste pairing link", icon = R.drawable.link, click = paste)
        val privacy = actions.caption("Direct transfers. No cloud storage.", 14f).apply {
            gravity = Gravity.CENTER
            startIcon(R.drawable.lock, 7)
        }
        privacy.layoutParams = LinearLayout.LayoutParams(-2, -2).apply {
            gravity = Gravity.CENTER_HORIZONTAL
            topMargin = context.dp(16)
        }
    }

    fun device(peer: Peer, mode: String, manage: (View) -> Unit, chooseMode: () -> Unit) {
        val panel = actions.card()
        val title = panel.row()
        title.caption("Paired Mac", 20f, heading = true).startIcon(R.drawable.mac, 10)
        title.iconButton("Manage Mac", R.drawable.more, manage)
        panel.caption("${peer.address.host}:${peer.address.port}")
        panel.button("Connection: $mode", click = chooseMode)
    }

    fun sharedSelection(count: Int, peer: Peer?, send: (Peer) -> Unit, clear: () -> Unit) {
        val panel = actions.card()
        val label = "$count shared ${if (count == 1) "file" else "files"}"
        if (peer == null) panel.caption("$label ready to send after pairing.")
        else panel.button("Send $label", primary = true) { send(peer) }
        panel.button("Clear shared selection", click = clear)
    }

    fun resumeTransfers(count: Int, resume: () -> Unit, discard: () -> Unit) {
        val panel = actions.card()
        val label = "Resume $count pending ${if (count == 1) "transfer" else "transfers"}"
        panel.button(label, primary = true, click = resume)
        panel.button("Discard pending transfers", click = discard).setTextColor(0xffaf273e.toInt())
    }

    fun incomingFiles(files: List<RemoteFile>, saved: (RemoteFile) -> Boolean,
                      preview: (RemoteFile) -> Unit, accept: (RemoteFile) -> Unit) {
        if (files.isEmpty()) return
        val panel = actions.card()
        panel.caption("Files sent to this phone", 19f, heading = true)
        for (file in files) {
            panel.caption(file.name, heading = true)
            if (saved(file)) panel.caption("Saved to Downloads/Perebros")
            else panel.button("Accept and save · ${Formatter.formatFileSize(context, file.size)}", primary = true) {
                accept(file)
            }.contentDescription = "Accept and save ${file.name}"
            previewButton(panel, file, preview)
        }
    }

    fun sharedText(peer: Peer?, review: () -> Unit, clear: () -> Unit) {
        val panel = actions.card()
        if (peer == null) panel.caption("Shared text is ready to review after pairing.")
        else panel.button("Review shared text to send", primary = true, click = review)
        panel.button("Clear shared text", click = clear)
    }

    fun sharedFiles(files: List<RemoteFile>, refresh: () -> Unit, preview: (RemoteFile) -> Unit,
                    download: (RemoteFile) -> Unit) {
        val panel = actions.card()
        val title = panel.row()
        title.caption("Shared by this Mac", 19f, heading = true)
        title.iconButton("Refresh shared files", R.drawable.refresh) { refresh() }
        if (files.isEmpty()) panel.caption("Choose files in the Perebros menu on your Mac to share them here.")
        for (file in files) {
            panel.downloadButton(file) { download(file) }
            previewButton(panel, file, preview)
        }
    }

    private fun previewButton(panel: LinearLayout, file: RemoteFile, preview: (RemoteFile) -> Unit) {
        if (previewType(file) == null) return
        panel.button("Preview") { preview(file) }.contentDescription = "Preview ${file.name}"
    }

    fun clipboard(messages: List<RemoteMessage>, compose: () -> Unit, read: (RemoteMessage) -> Unit) {
        val panel = actions.card()
        panel.caption("Text & clipboard", 19f, heading = true)
        panel.button("Write or paste text to send", click = compose)
        for (message in messages) {
            val excerpt = message.text.take(96).replace('\n', ' ').trim()
            val target = if (message.target == null) "" else " · sent to this phone"
            panel.button("${message.from}$target\n$excerpt${if (message.text.length > 96) "…" else ""}") {
                read(message)
            }
        }
    }

    fun inboxSettings(auto: Boolean, listening: Boolean, toggleAuto: () -> Unit,
                      toggleListening: () -> Unit, notifications: () -> Unit) {
        val panel = actions.card()
        panel.caption("Receiving", 19f, heading = true)
        panel.caption("Auto-receive saves only files addressed to this phone, from this Mac, to Downloads/Perebros.")
        panel.button(if (auto) "Turn off auto-receive for this Mac" else "Turn on auto-receive for this Mac", click = toggleAuto)
        panel.caption("Background listening checks all your paired Macs on the local network.")
        panel.button(if (listening) "Stop background listening" else "Start background listening", click = toggleListening)
        panel.button("Enable incoming notifications", click = notifications)
    }

    fun history(open: () -> Unit) {
        actions.card().button("Transfer history", click = open)
    }

    fun tools(sync: () -> Unit, photos: () -> Unit, drive: () -> Unit) {
        val panel = actions.card()
        panel.caption("More with this Mac", 19f, heading = true)
        panel.button("Folder sync", click = sync)
        panel.button("Photo backup & document scanner", click = photos)
        panel.button("Share a phone folder with Finder", click = drive)
    }

    fun sendInstructions(folder: () -> Unit) {
        val send = actions.card()
        send.caption("Send to Mac", 19f, heading = true).startIcon(R.drawable.upload, 8)
        send.caption("Select files or photos on your phone, then tap Share → Perebros.")
        send.button("Choose folder to send as ZIP", click = folder)
    }

    private fun statusText(state: TransferService.Status, feedback: String): String {
        if (!state.running) return feedback.ifEmpty { state.text }
        if (state.size < 0) return state.text
        val done = Formatter.formatFileSize(context, state.done)
        val total = Formatter.formatFileSize(context, state.size)
        return "${state.text} · $done / $total" + (state.metrics?.let { " · ${it.label()}" } ?: "")
    }

    fun showStatus(state: TransferService.Status, feedback: String, loading: Boolean) {
        val description = statusText(state, feedback)
        if (message.text.toString() != description) message.text = description
        statusCard.visibility = if (state.running || description.isNotEmpty()) View.VISIBLE else View.GONE
        progress.visibility = if (state.running) View.VISIBLE else View.GONE
        progress.isIndeterminate = state.size < 0
        progress.progress = percent(state.done, state.size)
        showTransferControls(state)
        val enabled = !loading
        if (actions.isEnabled != enabled) {
            enableActions(actions, enabled)
            actions.alpha = if (loading) 0.6f else 1f
        }
    }

    private enum class Controls { DECISION, PAUSE, NONE }

    private fun showTransferControls(state: TransferService.Status) {
        val controls = when {
            state.decision -> Controls.DECISION
            state.running -> Controls.PAUSE
            else -> Controls.NONE
        }
        // Keep accessibility focus on the same buttons across progress updates.
        if (decisionActions.tag == controls) return
        decisionActions.tag = controls
        decisionActions.removeAllViews()
        when (controls) {
            Controls.DECISION -> {
                decisionActions.button("Use faster Wi-Fi Direct", primary = true) { chooseLink(true) }
                decisionActions.button("Return to LAN") { chooseLink(false) }
            }
            Controls.PAUSE -> decisionActions.button("Pause transfer", click = pause)
            Controls.NONE -> Unit
        }
    }

    private fun enableActions(group: ViewGroup, enabled: Boolean) {
        group.isEnabled = enabled
        for (i in 0 until group.childCount) {
            val child = group.getChildAt(i)
            if (child is ViewGroup) enableActions(child, enabled) else child.isEnabled = enabled
        }
    }
}
