package app.perebros

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle

@Suppress("DEPRECATION")
internal fun Intent.sharedUris(): Set<Uri> = try {
    val uris = linkedSetOf<Uri>()
    fun add(uri: Uri?) {
        if (uri?.scheme == "content") uris.add(uri)
    }
    if (action == Intent.ACTION_SEND) add(getParcelableExtra<Uri>(Intent.EXTRA_STREAM))
    else uriList(Intent.EXTRA_STREAM)?.forEach(::add)
    clipData?.let { clip ->
        for (i in 0 until clip.itemCount) add(clip.getItemAt(i).uri)
    }
    uris
} catch (_: RuntimeException) {
    emptySet()
}

internal fun Intent.sharedText(): String {
    val shared = runCatching { getCharSequenceExtra(Intent.EXTRA_TEXT) }.getOrNull()
    if (shared.isNullOrEmpty()) throw ProtocolError("No files or text were shared.")
    if (shared.length > 65_536) throw ProtocolError("Send 1–65,536 bytes of UTF-8 text.")
    return shared.toString().also { textBytes(it) }
}

internal fun Context.transferIntent(pin: String, mode: String = LAN): Intent =
    Intent(this, TransferService::class.java).putExtra("pin", pin).putExtra("mode", mode)

internal fun Intent.putShares(shares: ArrayList<Uri>) {
    putParcelableArrayListExtra("uris", shares)
    clipData = ClipData.newRawUri("Shared files", shares.first()).also { clip ->
        for (i in 1 until shares.size) clip.addItem(ClipData.Item(shares[i]))
    }
    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
}

internal fun Intent.putFolder(tree: Uri) {
    setData(tree).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PREFIX_URI_PERMISSION)
}

internal fun Intent.putDownload(file: RemoteFile): Intent = putExtra("download", Bundle().apply {
    putString("id", file.id)
    putString("name", file.name)
    putLong("size", file.size)
    putBoolean("addressed", file.target != null)
})
