package app.perebros

import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import javax.net.ssl.HostnameVerifier
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSession
import javax.net.ssl.X509TrustManager

// The QR authenticates the leaf; the Mac's IPv4 address can change.
internal class PinnedTls(pin: String) : X509TrustManager, HostnameVerifier {
    init { require(validPin(pin)) }

    private val expected = ByteArray(32) { pin.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
    val socketFactory = SSLContext.getInstance("TLS").apply {
        init(null, arrayOf(this@PinnedTls), null)
    }.socketFactory

    private fun verifyLeaf(cert: X509Certificate) {
        cert.checkValidity()
        val actual = MessageDigest.getInstance("SHA-256").digest(cert.encoded)
        if (!MessageDigest.isEqual(actual, expected)) throw CertificateException("Mac certificate does not match")
    }

    override fun getAcceptedIssuers() = emptyArray<X509Certificate>()

    override fun checkClientTrusted(chain: Array<X509Certificate>?, authType: String?) {
        throw CertificateException("No client certificates")
    }

    override fun checkServerTrusted(chain: Array<X509Certificate>?, authType: String?) {
        verifyLeaf(chain?.firstOrNull() ?: throw CertificateException("No server certificate"))
    }

    override fun verify(hostname: String?, session: SSLSession): Boolean = try {
        verifyLeaf(session.peerCertificates.first() as X509Certificate)
        true
    } catch (_: Exception) {
        false
    }
}
