package app.perebros

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONObject
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

class Pairings(context: Context) {
    private val prefs = context.getSharedPreferences("pairings", Context.MODE_PRIVATE)

    private fun key(): SecretKey = synchronized(Pairings::class.java) {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey("perebros-pairing-v1", null) as? SecretKey) ?: KeyGenerator.getInstance(
            KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore"
        ).run {
            init(KeyGenParameterSpec.Builder("perebros-pairing-v1",
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build())
            generateKey()
        }
    }

    fun all(): List<Peer> = prefs.all.keys.filter(::validPin).mapNotNull { pin ->
        try { get(pin) } catch (_: Exception) { null }
    }.sortedBy { it.address.host }

    fun get(pin: String): Peer? {
        require(validPin(pin))
        val encoded = prefs.getString(pin, null) ?: return null
        val bytes = Base64.decode(encoded, Base64.NO_WRAP)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, 12))
        cipher.updateAAD(pin.toByteArray(Charsets.US_ASCII))
        val payload = JSONObject(String(cipher.doFinal(bytes, 12, bytes.size - 12), Charsets.UTF_8))
        return Peer(Endpoint(payload.getString("host"), payload.getInt("port")), pin, payload.getString("token"))
    }

    fun put(peer: Peer) {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key())
        cipher.updateAAD(peer.pin.toByteArray(Charsets.US_ASCII))
        val data = JSONObject().put("host", peer.address.host).put("port", peer.address.port)
            .put("token", peer.token).toString().toByteArray(Charsets.UTF_8)
        val encoded = Base64.encodeToString(cipher.iv + cipher.doFinal(data), Base64.NO_WRAP)
        if (!prefs.edit().putString(peer.pin, encoded).commit()) throw ProtocolError("Could not save the pairing.")
    }

    fun remember(peer: Peer, address: Endpoint): Peer {
        if (address == peer.address) return peer
        val saved = get(peer.pin) ?: return peer
        if (saved.token != peer.token) return peer
        if (saved.address == address) return saved
        return Peer(address, peer.pin, peer.token).also(::put)
    }

    fun forget(pin: String) { prefs.edit().remove(pin).apply() }
}
