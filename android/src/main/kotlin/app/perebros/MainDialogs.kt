package app.perebros

import android.app.AlertDialog
import android.content.Context
import android.content.DialogInterface
import android.text.InputType
import android.text.format.Formatter
import android.view.View
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.PopupMenu
import android.widget.ScrollView
import java.text.DateFormat
import java.util.Date

internal fun Peer.displayAddress() = "${address.host}:${address.port} · ${pin.take(8)}"

internal class MainDialogs(private val context: Context) {
    fun manageMac(
        anchor: View,
        choose: (() -> Unit)?,
        scan: () -> Unit,
        paste: () -> Unit,
        manual: () -> Unit,
        forget: () -> Unit
    ) {
        val popup = PopupMenu(context, anchor)
        fun option(label: String, action: () -> Unit) {
            popup.menu.add(label).setOnMenuItemClickListener {
                action()
                true
            }
        }
        if (choose != null) option("Choose a paired Mac", choose)
        option("Scan Mac pairing QR", scan)
        option("Paste pairing link", paste)
        option("Set Mac’s LAN IPv4 address", manual)
        option("Forget this Mac", forget)
        popup.show()
    }

    fun chooseMac(peers: List<Peer>, select: (Peer) -> Unit) {
        val labels = peers.map { it.displayAddress() }
        AlertDialog.Builder(context).setTitle("Choose a Mac")
            .setItems(labels.toTypedArray()) { _, i -> select(peers[i]) }
            .show()
    }

    fun chooseMode(mode: String, select: (String, DialogInterface) -> Unit) {
        val keys = arrayOf(LAN, DIRECT, AUTO)
        val labels = arrayOf("LAN — keep current networks", "Wi-Fi Direct — temporary Mac switch",
            "Automatic — compare measured speeds")
        AlertDialog.Builder(context).setTitle("How to connect")
            .setSingleChoiceItems(labels, keys.indexOf(mode)) { dialog, i ->
                select(keys[i], dialog)
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun confirm(message: String, positive: String, action: () -> Unit,
                        title: String? = null, negative: String = "Cancel") {
        AlertDialog.Builder(context).setTitle(title).setMessage(message)
            .setNegativeButton(negative, null)
            .setPositiveButton(positive) { _, _ -> action() }
            .show()
    }

    fun confirmForget(forget: () -> Unit) = confirm("Forget this Mac on the phone?", "Forget", forget)

    fun confirmDiscard(discard: () -> Unit) = confirm(
        "Discard the phone’s pending files? Already sent files stay on the Mac.", "Discard", discard, negative = "Keep")

    private fun privateInput(variation: Int) = EditText(context).apply {
        inputType = InputType.TYPE_CLASS_TEXT or variation
        isSaveEnabled = false
        importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
    }

    private fun column(top: Int = 0, bottom: Int = 0) = LinearLayout(context).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(context.dp(24), context.dp(top), context.dp(24), context.dp(bottom))
    }

    fun textDialog(title: String, value: String, hint: String, submit: (String) -> Unit) {
        val input = privateInput(InputType.TYPE_TEXT_VARIATION_URI).apply {
            setSingleLine(true)
            setText(value)
        }
        val box = column(top = 10).apply {
            caption(hint)
            addView(input)
        }
        AlertDialog.Builder(context).setTitle(title).setView(box)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Continue") { _, _ ->
                submit(input.text.toString().trim())
                input.text.clear()
            }
            .show()
    }

    fun confirmFolder(peer: Peer, send: () -> Unit) = confirm(
        "The folder and its contents will be sent to ${peer.address.host}.", "Send ZIP", send, title = "Send folder as ZIP?")

    fun composeText(peer: Peer, value: String, paste: () -> CharSequence?, send: (String) -> Unit) {
        val field = privateInput(InputType.TYPE_TEXT_FLAG_MULTI_LINE).apply {
            hint = "Message"
            minLines = 3
            maxLines = 8
            setText(value)
        }
        val box = column().apply {
            caption("To ${peer.address.host}")
            addView(field, LinearLayout.LayoutParams(-1, -2))
            button("Paste from clipboard") { pasteText(field, paste()) }
        }
        val dialog = AlertDialog.Builder(context).setTitle("Send text to Mac").setView(box)
            .setNegativeButton("Cancel", null).setPositiveButton("Send", null).show()
        dialog.getButton(DialogInterface.BUTTON_POSITIVE).setOnClickListener {
            val text = field.text.toString()
            try {
                textBytes(text)
                dialog.dismiss()
                send(text)
            } catch (error: ProtocolError) {
                field.error = error.detail
            }
        }
    }

    private fun pasteText(field: EditText, clipboard: CharSequence?) {
        when {
            clipboard == null -> field.error = "No text on the clipboard."
            clipboard.length > 65_536 -> field.error = "Send 1–65,536 bytes of UTF-8 text."
            else -> {
                field.setText(clipboard.toString())
                field.setSelection(field.length())
            }
        }
    }

    fun readMessage(message: RemoteMessage, copy: () -> Unit, open: (String) -> Unit) {
        val content = column(bottom = 12).apply { caption(message.text) }
        val builder = AlertDialog.Builder(context).setTitle("Text from ${message.from}")
            .setView(ScrollView(context).apply { addView(content) })
            .setNegativeButton("Close", null)
            .setPositiveButton("Copy") { _, _ -> copy() }
        webLink(message.text)?.let { link -> builder.setNeutralButton("Open link") { _, _ -> open(link) } }
        builder.show()
    }

    fun history(entries: List<TransferEntry>) {
        val time = DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT)
        val builder = AlertDialog.Builder(context).setTitle("Transfer history").setPositiveButton("Close", null)
        if (entries.isEmpty()) builder.setMessage("No completed transfers yet.")
        else builder.setItems(entries.map {
            val direction = if (it.received) "Received" else "Sent"
            "${it.name}\n$direction · ${Formatter.formatFileSize(context, it.size)} · ${time.format(Date(it.time))}"
        }.toTypedArray(), null)
        builder.show()
    }

    fun confirmPair(enrollment: Enrollment, pair: () -> Unit) {
        val address = enrollment.address
        confirm("${address.host}:${address.port}\n\nTLS fingerprint: ${enrollment.pin}\n\nOnly pair if this code came from your Mac.",
            "Pair", pair, title = "Pair with this Mac?")
    }

    fun confirmDirect(compare: Boolean, useLan: () -> Unit, requestDirect: () -> Unit) {
        AlertDialog.Builder(context).setTitle(if (compare) "Compare LAN and Wi-Fi Direct?" else "Use Wi-Fi Direct?")
            .setMessage("Perebros will try 5 GHz, then the available band. Your Mac will ask to temporarily leave its current Wi-Fi. " +
                (if (compare) "Perebros will measure both links and ask again before using Direct. " else "") +
                "It will return to the original network after the transfer. The Mac may briefly lose Internet access.")
            .setNeutralButton("Cancel", null)
            .setNegativeButton("Use LAN") { _, _ -> useLan() }
            .setPositiveButton(if (compare) "Run comparison" else "Request Direct") { _, _ -> requestDirect() }
            .show()
    }
}
