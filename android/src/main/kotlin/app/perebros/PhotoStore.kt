package app.perebros

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper

internal data class PhotoOptions(val enabled: Boolean, val periodic: Boolean, val charging: Boolean)

internal class PhotoSettings(context: Context) {
    private val prefs = context.getSharedPreferences("photo-backup", Context.MODE_PRIVATE)

    fun options(pair: String) = PhotoOptions(
        prefs.getBoolean("$pair.enabled", false),
        prefs.getBoolean("$pair.periodic", false),
        prefs.getBoolean("$pair.charging", false)
    )

    fun save(pair: String, options: PhotoOptions) {
        prefs.edit().putBoolean("$pair.enabled", options.enabled)
            .putBoolean("$pair.periodic", options.periodic)
            .putBoolean("$pair.charging", options.charging).apply()
    }

    fun status(pair: String) = prefs.getString("$pair.status", null)
    fun status(pair: String, status: String) { prefs.edit().putString("$pair.status", status).apply() }
}

internal class PhotoReceipts(context: Context) : SQLiteOpenHelper(context, "photo-receipts.db", null, 1) {
    override fun onCreate(db: SQLiteDatabase) = db.execSQL(
        "CREATE TABLE receipts (pair TEXT NOT NULL, source TEXT NOT NULL, revision TEXT NOT NULL, PRIMARY KEY (pair, source)) WITHOUT ROWID"
    )

    override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) = Unit

    fun contains(pair: String, source: String, revision: String) = readableDatabase.query(
        "receipts", arrayOf("revision"), "pair = ? AND source = ?", arrayOf(pair, source), null, null, null
    ).use { it.moveToFirst() && it.getString(0) == revision }

    fun record(pair: String, source: String, revision: String) {
        val row = ContentValues().apply {
            put("pair", pair)
            put("source", source)
            put("revision", revision)
        }
        writableDatabase.replaceOrThrow("receipts", null, row)
    }
}

internal fun Peer.photoPair() = "$pin:${deviceId(token)}"
