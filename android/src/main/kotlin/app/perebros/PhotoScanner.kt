package app.perebros

import android.app.Activity
import android.app.AlertDialog
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Bundle
import android.view.View
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.Spinner
import android.widget.TextView
import java.io.File
import java.io.IOException
import java.util.concurrent.Executors
import kotlin.math.roundToInt

@Suppress("DEPRECATION")
internal class PhotoScanner(
    private val activity: Activity,
    saved: Bundle?,
    private val exit: () -> Unit,
    private val share: (Uri) -> Unit
) {
    private val pages = PhotoPages(activity, saved?.getString("session"))
    private val worker = Executors.newSingleThreadExecutor()
    private var files = emptyList<File>()
    private var pageIndex = saved?.getInt("page") ?: 0
    private var board: PhotoOutline? = null
    private var camera: PhotoCamera? = null
    private var resumed = false
    private var busy = false
    private var closed = false
    private lateinit var status: TextView
    val view = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        val gap = activity.dp(12)
        setPadding(gap, gap, gap, gap)
    }

    init {
        layout("Document scanner")
        val stored = saved?.getFloatArray("corners")
        work("Opening scanner…", {
            pages.start()
            val existing = pages.files()
            val hasDraft = saved != null && pages.capture.isFile
            val draft = if (hasDraft) restoreCapture(stored) else null
            Triple(existing, draft, hasDraft)
        }, { (existing, draft, hadDraft) ->
            files = existing
            when {
                draft != null -> showOutline(draft)
                files.isEmpty() -> showCamera()
                else -> showPages()
            }
            if (hadDraft && draft == null) feedback("The last capture could not be restored. Saved pages are still available.")
        })
    }

    private fun restoreCapture(saved: FloatArray?): Capture? = try {
        val corners = if (saved?.size == 8) List(4) { PhotoPoint(saved[2 * it], saved[2 * it + 1]) } else null
        readCapture(corners)
    } catch (_: IOException) {
        pages.capture.delete()
        null
    }

    fun saveState() = Bundle().apply {
        putString("session", pages.id)
        putInt("page", pageIndex)
        board?.corners?.let { points ->
            val corners = FloatArray(points.size * 2)
            points.forEachIndexed { index, point ->
                corners[2 * index] = point.x
                corners[2 * index + 1] = point.y
            }
            putFloatArray("corners", corners)
        }
    }

    fun resume() { resumed = true; camera?.resumeCamera() }
    fun pause() { resumed = false; camera?.pauseCamera() }

    fun close(discard: Boolean) {
        closed = true
        pause()
        if (discard) worker.execute { pages.discard() }
        worker.shutdown()
    }

    fun back() {
        if (busy) return
        if (board != null) {
            pages.capture.delete()
            showPages()
        } else if (camera != null && files.isNotEmpty()) {
            showPages()
        } else if (files.isEmpty()) {
            exit()
        } else {
            AlertDialog.Builder(activity).setTitle("Discard this scan?")
                .setMessage("The current scan has not been sent to the Mac.")
                .setNegativeButton("Keep scanning", null).setPositiveButton("Discard") { _, _ -> exit() }.show()
        }
    }

    private fun layout(title: String) {
        camera?.pauseCamera()
        camera = null
        board = null
        view.removeAllViews()
        row(view).apply {
            button(this, "Back", action = ::back)
            addView(TextView(activity).apply { text = title; textSize = 22f })
        }
        status = TextView(activity).apply {
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
            visibility = View.GONE
            view.addView(this)
        }
    }

    private fun showCamera() {
        layout("Capture page")
        label("Fit the entire page inside the frame.")
        val take = Button(activity).apply { text = "Capture page"; isEnabled = false }
        val surface = PhotoCamera(activity, { activity.windowManager.defaultDisplay.rotation }, { take.isEnabled = it },
            captured = ::captured, error = { problem ->
                feedback(problem)
                take.text = "Retry camera"
                take.isEnabled = true
                take.setOnClickListener { showCamera() }
            })
        camera = surface
        fill(surface)
        view.addView(take)
        take.setOnClickListener { surface.capture() }
        if (resumed) surface.resumeCamera()
    }

    private fun captured(bytes: ByteArray) {
        work("Finding document edges…", {
            pages.capture.writeBytes(bytes)
            readCapture()
        }, ::showOutline, failed = { problem ->
            pages.capture.delete()
            showCamera()
            feedback(problem)
        })
    }

    private class Capture(val bitmap: Bitmap, val corners: List<PhotoPoint>?)

    private fun readCapture(stored: List<PhotoPoint>? = null): Capture {
        val bitmap = ImageDecoder.decodeBitmap(ImageDecoder.createSource(pages.capture)) { decoder, info, _ ->
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            val width = info.size.width
            val height = info.size.height
            val scale = minOf(1f, 2400f / maxOf(width, height))
            decoder.setTargetSize((width * scale).roundToInt().coerceAtLeast(1), (height * scale).roundToInt().coerceAtLeast(1))
        }
        return Capture(bitmap, stored ?: findCorners(bitmap))
    }

    private fun findCorners(bitmap: Bitmap): List<PhotoPoint>? {
        val scale = 180f / maxOf(bitmap.width, bitmap.height)
        val small = Bitmap.createScaledBitmap(bitmap, (bitmap.width * scale).roundToInt().coerceAtLeast(1),
            (bitmap.height * scale).roundToInt().coerceAtLeast(1), true)
        val gray = IntArray(small.width * small.height)
        small.getPixels(gray, 0, small.width, 0, 0, small.width, small.height)
        for (index in gray.indices) {
            val pixel = gray[index]
            gray[index] = ((pixel shr 16 and 255) * 77 + (pixel shr 8 and 255) * 150 + (pixel and 255) * 29) shr 8
        }
        val edges = detectPhotoCorners(gray, small.width, small.height)
        if (bitmap !== small) small.recycle()
        return edges
    }

    private fun showOutline(capture: Capture) {
        layout("Review page")
        label(if (capture.corners == null) "Edges not found. Move the four corners to the page edges."
            else "Check the four corners. Drag any corner to adjust it.")
        val outline = PhotoOutline(activity, capture.bitmap, capture.corners ?: photoDefaultCorners)
        board = outline
        fill(outline)
        cornerControls(outline)
        row(view).apply {
            button(this, "Retake", weighted = true) { pages.capture.delete(); showCamera() }
            button(this, "Keep page", weighted = true) {
                if (!closed && board === outline) keepPage(capture.bitmap, outline.corners.toList())
            }
        }
    }

    private fun cornerControls(outline: PhotoOutline) {
        val corner = Spinner(activity).apply {
            contentDescription = "Corner to adjust"
            adapter = ArrayAdapter(activity, android.R.layout.simple_spinner_dropdown_item,
                listOf("Top left", "Top right", "Bottom right", "Bottom left"))
        }
        row(view).apply {
            addView(corner, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
            for ((name, label, delta) in listOf(
                Triple("Left", "←", PhotoPoint(-.02f, 0f)), Triple("Up", "↑", PhotoPoint(0f, -.02f)),
                Triple("Down", "↓", PhotoPoint(0f, .02f)), Triple("Right", "→", PhotoPoint(.02f, 0f))
            )) {
                button(this, label, weighted = false) { outline.nudge(corner.selectedItemPosition, delta) }.apply {
                    minWidth = activity.dp(44)
                    minimumWidth = minWidth
                    contentDescription = "Move corner ${name.lowercase()}"
                }
            }
        }
    }

    private fun keepPage(image: Bitmap, corners: List<PhotoPoint>) {
        work("Straightening page…", {
            val cropped = cropPhoto(image, corners)
            try { pages.add(cropped) } finally { cropped.recycle() }
            pages.capture.delete()
            pages.files()
        }, { list ->
            files = list
            pageIndex = files.lastIndex
            showPages()
        })
    }

    private fun showPages() {
        layout("Document scanner")
        if (files.isEmpty()) {
            label("Capture the first page of your scan.")
        } else {
            pageIndex = pageIndex.coerceIn(0, files.lastIndex)
            label("Page ${pageIndex + 1} of ${files.size}")
            val file = files[pageIndex]
            previewPage(file)
            row(view).apply {
                button(this, "Previous", weighted = true) { pageIndex--; showPages() }.isEnabled = pageIndex > 0
                button(this, "Next", weighted = true) { pageIndex++; showPages() }.isEnabled = pageIndex < files.lastIndex
                button(this, "Remove", weighted = true) { confirmRemoval(file) }
            }
        }
        row(view).apply {
            button(this, "Add page", weighted = true, action = ::showCamera).isEnabled = files.size < PHOTO_PAGE_LIMIT
            button(this, "Review PDF to send", weighted = true) {
                work("Creating PDF…", pages::pdf, share)
            }.isEnabled = files.isNotEmpty()
        }
        if (files.size == PHOTO_PAGE_LIMIT) label("This scan has reached the $PHOTO_PAGE_LIMIT-page limit.")
    }

    private fun previewPage(file: File) {
        val preview = ImageView(activity).apply {
            contentDescription = "Corrected page ${pageIndex + 1}"
            scaleType = ImageView.ScaleType.FIT_CENTER
        }
        fill(preview)
        worker.execute {
            val bitmap = BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = 2 })
            activity.runOnUiThread {
                if (closed || preview.parent !== view) {
                    bitmap?.recycle()
                    return@runOnUiThread
                }
                preview.setImageBitmap(bitmap)
                if (bitmap == null) feedback("Could not preview this page.")
            }
        }
    }

    private fun confirmRemoval(file: File) {
        AlertDialog.Builder(activity).setMessage("Remove this page?")
            .setNegativeButton("Keep page", null).setPositiveButton("Remove") { _, _ ->
                work("Removing page…", {
                    if (!file.delete()) throw ProtocolError("Could not remove this page.")
                    pages.files()
                }, { list -> files = list; showPages() })
            }.show()
    }

    private fun label(message: String) = TextView(activity).apply { text = message; view.addView(this) }
    private fun fill(child: View) = view.addView(child, LinearLayout.LayoutParams(-1, 0, 1f))
    private fun row(parent: LinearLayout) = LinearLayout(activity).apply { parent.addView(this) }

    private fun button(parent: LinearLayout, title: String, weighted: Boolean = false, action: () -> Unit) =
        Button(activity).apply {
            text = title
            setOnClickListener { if (!busy) action() }
            if (weighted) parent.addView(this, LinearLayout.LayoutParams(0, -2, 1f)) else parent.addView(this)
        }

    private fun feedback(message: String?) {
        status.text = message
        status.visibility = if (message == null) View.GONE else View.VISIBLE
    }

    private fun <T> work(message: String, action: () -> T, done: (T) -> Unit, failed: (String) -> Unit = ::feedback) {
        busy = true
        feedback(message)
        worker.execute {
            val result = try { Result.success(action()) } catch (error: Exception) { Result.failure(error) }
            activity.runOnUiThread {
                if (closed) return@runOnUiThread
                busy = false
                feedback(null)
                result.fold(done) { failed(errorMessage(it as Exception)) }
            }
        }
    }
}
