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

private const val KEYSTORE = "AndroidKeyStore"
private const val KEY_ALIAS = "perebros-pairing-v1"
private const val CIPHER = "AES/GCM/NoPadding"
private const val IV_BYTES = 12

class Pairings(context: Context) {
    private val prefs = context.getSharedPreferences("pairings", Context.MODE_PRIVATE)

    private fun key(): SecretKey = synchronized(Pairings::class.java) {
        val store = KeyStore.getInstance(KEYSTORE).apply { load(null) }
        store.getKey(KEY_ALIAS, null) as? SecretKey ?: generateKey()
    }

    private fun generateKey(): SecretKey {
        val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        val spec = KeyGenParameterSpec.Builder(KEY_ALIAS, purposes)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE).apply { init(spec) }.generateKey()
    }

    fun all(): List<Peer> = prefs.all.keys.mapNotNull(::find).sortedBy { it.address.host }

    fun find(pin: String?): Peer? {
        if (pin == null || !validPin(pin)) return null
        return try { get(pin) } catch (_: Exception) { null }
    }

    fun get(pin: String): Peer? {
        require(validPin(pin))
        val encoded = prefs.getString(pin, null) ?: return null
        val bytes = Base64.decode(encoded, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, IV_BYTES))
        cipher.updateAAD(pin.toByteArray(Charsets.US_ASCII))
        val data = cipher.doFinal(bytes, IV_BYTES, bytes.size - IV_BYTES)
        val payload = JSONObject(String(data, Charsets.UTF_8))
        val address = Endpoint(payload.getString("host"), payload.getInt("port"))
        return Peer(address, pin, payload.getString("token"))
    }

    fun put(peer: Peer) = synchronized(Pairings::class.java) {
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.ENCRYPT_MODE, key())
        cipher.updateAAD(peer.pin.toByteArray(Charsets.US_ASCII))
        val data = JSONObject()
            .put("host", peer.address.host)
            .put("port", peer.address.port)
            .put("token", peer.token)
            .toString().toByteArray(Charsets.UTF_8)
        val encoded = Base64.encodeToString(cipher.iv + cipher.doFinal(data), Base64.NO_WRAP)
        if (!prefs.edit().putString(peer.pin, encoded).commit()) throw ProtocolError("Could not save the pairing.")
    }

    fun remember(peer: Peer, address: Endpoint): Peer = synchronized(Pairings::class.java) {
        if (address == peer.address) return@synchronized peer
        val saved = get(peer.pin) ?: return@synchronized peer
        if (saved.token != peer.token) return@synchronized peer
        if (saved.address == address) return@synchronized saved
        Peer(address, peer.pin, peer.token).also(::put)
    }

    fun forget(pin: String) = synchronized(Pairings::class.java) { prefs.edit().remove(pin).apply() }
}
