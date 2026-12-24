package app.perebros

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

internal data class TransferEntry(val name: String, val size: Long, val received: Boolean, val time: Long)

internal class TransferHistory(context: Context) {
    private val prefs = context.getSharedPreferences("transfer-history", Context.MODE_PRIVATE)

    fun entries(): List<TransferEntry> = records().map {
        TransferEntry(it.getString("name"), it.getLong("size"), it.getBoolean("received"), it.getLong("time"))
    }

    fun saved(pin: String, remote: String) = prefs.contains("saved:$pin:$remote")

    fun record(pin: String, id: String, name: String, size: Long, received: Boolean, addressedId: String? = null) =
        synchronized(TransferHistory::class.java) {
            val records = records()
            if (records.any { it.getString("id") == id }) return@synchronized
            val latest = JSONObject().put("id", id).put("name", name).put("size", size)
                .put("received", received).put("time", System.currentTimeMillis())
            val entries = JSONArray().put(latest)
            records.take(99).forEach { entries.put(it) }
            val edit = prefs.edit().putString("entries", entries.toString())
            if (addressedId != null) edit.putBoolean("saved:$pin:$addressedId", true)
            if (!edit.commit()) throw ProtocolError("Could not save the transfer receipt.")
        }

    private fun records(): List<JSONObject> {
        val array = JSONArray(prefs.getString("entries", "[]"))
        return List(array.length()) { array.getJSONObject(it) }
    }
}
