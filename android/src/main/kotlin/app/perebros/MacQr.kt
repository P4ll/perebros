package app.perebros

import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.multi.qrcode.QRCodeMultiReader

sealed interface MacQr {
    class Pairing(val link: String) : MacQr
    class Browser(val link: String) : MacQr
    data object Unknown : MacQr
}

class MacQrReader {
    private val reader = QRCodeMultiReader()
    private val hints = mapOf(DecodeHintType.TRY_HARDER to true)
    private val browser = Regex("http://([0-9.]{7,15}):([1-9][0-9]{0,4})/[0-9a-f]{32}/")

    fun read(data: ByteArray, width: Int, height: Int): MacQr? {
        val frame = PlanarYUVLuminanceSource(data, width, height, 0, 0, width, height, false)
        val codes = try {
            reader.decodeMultiple(BinaryBitmap(HybridBinarizer(frame)), hints)
        } catch (_: NotFoundException) { return null }
        // Older Mac pages show both codes. Never let the browser QR mask the pairing QR.
        var found: MacQr? = null
        for (code in codes) {
            val link = code.text
            if (Enrollment.parse(link) != null) return MacQr.Pairing(link)
            if (found == null) found = MacQr.Unknown
            val (_, host, port) = browser.matchEntire(link)?.groupValues ?: continue
            if (isPrivateIpv4(host) && port.toInt() in 1..65535) found = MacQr.Browser(link)
        }
        return found
    }
}
