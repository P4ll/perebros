package app.perebros

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.MatrixCursor
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.pdf.PdfDocument
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import java.io.File
import java.io.FileNotFoundException
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import java.util.UUID
import kotlin.math.roundToInt

private const val photoAuthority = "app.perebros.photos"
private const val photoPdfType = "application/pdf"
private val photoScanId = Regex("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
private val photoPageName = Regex("page-[0-9]{10}\\.jpg")
private val photoPdfName = DateTimeFormatter.ofPattern("uuuu-MM-dd HHmmss", Locale.ROOT)
private const val photoCacheAge = 7 * 24 * 60 * 60 * 1000L
// shortcut: 24 pages per scan; switch to streamed PDF output if larger documents are needed.
internal const val PHOTO_PAGE_LIMIT = 24

internal fun photoScanToken(value: String?) = value?.takeIf { photoScanId.matches(it) }

class PhotoProvider : ContentProvider() {
    override fun onCreate() = true

    private fun pdf(uri: Uri): File? {
        if (uri.scheme != "content" || uri.authority != photoAuthority || uri.query != null || uri.fragment != null) return null
        val id = photoScanToken(uri.pathSegments.singleOrNull()) ?: return null
        val root = context?.let(::photoCache) ?: return null
        val file = File(root, "$id.pdf")
        if (!file.isFile) return null
        if (file.lastModified() >= System.currentTimeMillis() - photoCacheAge) return file
        file.delete()
        return null
    }

    override fun getType(uri: Uri) = pdf(uri)?.let { photoPdfType }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        val file = pdf(uri)?.takeIf { mode == "r" } ?: throw FileNotFoundException()
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, selectionArgs: Array<out String>?,
                       sortOrder: String?): MatrixCursor? {
        val file = pdf(uri) ?: return null
        val columns = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val date = photoPdfName.format(Instant.ofEpochMilli(file.lastModified()).atZone(ZoneId.systemDefault()))
        return MatrixCursor(columns, 1).apply {
            addRow(columns.map { column -> when (column) {
                OpenableColumns.DISPLAY_NAME -> "Scan $date.pdf"
                OpenableColumns.SIZE -> file.length()
                else -> null
            } })
        }
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = throw UnsupportedOperationException()
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int =
        throw UnsupportedOperationException()
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int =
        throw UnsupportedOperationException()
}

private fun photoCache(context: Context) = File(context.cacheDir, "document-scanner")

internal class PhotoPages(context: Context, savedId: String?) {
    private val root = photoCache(context)
    val id = photoScanToken(savedId) ?: UUID.randomUUID().toString()
    private val dir = File(root, id)
    val capture = File(dir, "capture.jpg")

    fun start() {
        if (!dir.isDirectory && !dir.mkdirs()) throw ProtocolError("Could not open private scanner storage.")
        val oldest = System.currentTimeMillis() - photoCacheAge
        root.listFiles()?.forEach { file ->
            if (file != dir && file.lastModified() < oldest) file.deleteRecursively()
        }
    }

    fun files() = dir.listFiles { file -> photoPageName.matches(file.name) }?.sortedBy { it.name }.orEmpty()
    fun discard() { dir.deleteRecursively() }

    fun add(bitmap: Bitmap) {
        val stored = files()
        if (stored.size >= PHOTO_PAGE_LIMIT) throw ProtocolError("A scan can contain up to $PHOTO_PAGE_LIMIT pages.")
        val last = stored.lastOrNull()?.name?.substring(5, 15)?.toLong() ?: 0
        val path = File(dir, "page-${(last + 1).toString().padStart(10, '0')}.jpg")
        val partial = File(dir, "new-page.jpg")
        try {
            partial.outputStream().use {
                if (!bitmap.compress(Bitmap.CompressFormat.JPEG, 93, it)) throw ProtocolError("Could not save the scan page.")
            }
            if (!partial.renameTo(path)) throw ProtocolError("Could not save the scan page.")
        } finally {
            partial.delete()
        }
    }

    fun pdf(): Uri {
        val pages = files()
        if (pages.isEmpty()) throw ProtocolError("Add at least one page.")
        val token = UUID.randomUUID().toString()
        val output = File(root, "$token.pdf")
        val partial = File(root, "$token.tmp")
        val document = PdfDocument()
        try {
            val paint = Paint(Paint.FILTER_BITMAP_FLAG)
            for ((index, path) in pages.withIndex()) {
                val bitmap = BitmapFactory.decodeFile(path.path) ?: throw ProtocolError("A scan page is unavailable.")
                try { document.drawPage(index + 1, bitmap, paint) } finally { bitmap.recycle() }
            }
            partial.outputStream().use(document::writeTo)
            if (!partial.renameTo(output)) throw ProtocolError("Could not save the scan PDF.")
        } finally {
            document.close()
            partial.delete()
        }
        return Uri.Builder().scheme("content").authority(photoAuthority).appendPath(token).build()
    }

    private fun PdfDocument.drawPage(number: Int, bitmap: Bitmap, paint: Paint) {
        val scale = 792f / maxOf(bitmap.width, bitmap.height)
        val width = (bitmap.width * scale).roundToInt().coerceAtLeast(1)
        val height = (bitmap.height * scale).roundToInt().coerceAtLeast(1)
        val page = startPage(PdfDocument.PageInfo.Builder(width, height, number).create())
        try {
            page.canvas.drawBitmap(bitmap, null, Rect(0, 0, width, height), paint)
        } finally {
            finishPage(page)
        }
    }
}

internal fun cropPhoto(bitmap: Bitmap, corners: List<PhotoPoint>): Bitmap {
    val (width, height) = photoCropSize(corners, bitmap.width, bitmap.height, 1800)
        ?: throw ProtocolError("Move all four corners into a non-overlapping outline.")
    val from = FloatArray(8) { index ->
        val point = corners[index / 2]
        if (index % 2 == 0) point.x * bitmap.width else point.y * bitmap.height
    }
    val to = floatArrayOf(0f, 0f, width.toFloat(), 0f, width.toFloat(), height.toFloat(), 0f, height.toFloat())
    val transform = Matrix()
    if (!transform.setPolyToPoly(from, 0, to, 0, 4)) throw ProtocolError("Could not straighten the selected outline.")
    return Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).apply {
        val canvas = Canvas(this)
        canvas.drawColor(Color.WHITE)
        canvas.drawBitmap(bitmap, transform, Paint(Paint.FILTER_BITMAP_FLAG))
    }
}
