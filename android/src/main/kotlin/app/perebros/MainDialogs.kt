package app.perebros

import android.app.AlertDialog
import android.content.Context
import android.content.DialogInterface
import android.text.InputType
import android.view.View
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.PopupMenu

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
        val labels = peers.map { "${it.address.host}:${it.address.port} · ${it.pin.take(8)}" }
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

    fun confirmForget(forget: () -> Unit) {
        AlertDialog.Builder(context).setMessage("Forget this Mac on the phone?")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Forget") { _, _ -> forget() }
            .show()
    }

    fun confirmDiscard(discard: () -> Unit) {
        AlertDialog.Builder(context).setMessage("Discard the phone’s pending files? Already sent files stay on the Mac.")
            .setNegativeButton("Keep", null)
            .setPositiveButton("Discard") { _, _ -> discard() }
            .show()
    }

    fun textDialog(title: String, value: String, hint: String, submit: (String) -> Unit) {
        val input = EditText(context).apply {
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            isSaveEnabled = false
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
            setSingleLine(true)
            setText(value)
        }
        val box = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(context.dp(24), context.dp(10), context.dp(24), 0)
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

    fun confirmPair(enrollment: Enrollment, pair: () -> Unit) {
        val address = enrollment.address
        AlertDialog.Builder(context).setTitle("Pair with this Mac?")
            .setMessage("${address.host}:${address.port}\n\nTLS fingerprint: ${enrollment.pin}\n\nOnly pair if this code came from your Mac.")
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Pair") { _, _ -> pair() }
            .show()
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
