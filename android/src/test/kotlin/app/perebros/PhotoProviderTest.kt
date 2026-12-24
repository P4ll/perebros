package app.perebros

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PhotoProviderTest {
    @Test fun onlyOpaqueScanTokensCanNamePrivateFiles() {
        val token = "01234567-89ab-4cde-8fab-0123456789ab"
        assertEquals(token, photoScanToken(token))
        for (unsafe in listOf(null, "", "..", "../$token", "$token/..", "$token.pdf", "%2e%2e", "$token\n")) {
            assertNull("accepted $unsafe", photoScanToken(unsafe))
        }
    }
}
