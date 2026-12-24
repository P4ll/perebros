package app.perebros

import android.app.Activity
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.MediaDataSource
import android.media.MediaPlayer
import android.os.Bundle
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.Button
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.SeekBar
import android.widget.TextView
import java.io.IOException
import java.io.InputStream
import java.util.Locale
import java.util.concurrent.Executors

internal enum class PreviewType { IMAGE, VIDEO }

internal fun previewType(file: RemoteFile): PreviewType? = if (file.size == 0L) null else
    when (file.name.substringAfterLast('.', "").lowercase(Locale.ROOT)) {
        "jpg", "jpeg", "png", "webp", "gif", "bmp", "heic", "heif" -> PreviewType.IMAGE
        "mp4", "m4v", "webm", "mov", "3gp", "mkv" -> PreviewType.VIDEO
        else -> null
    }

private class PreviewSource(private val peer: Peer, private val file: RemoteFile) : MediaDataSource() {
    private val client = PinnedMac(peer.pin)
    private var endpoint: Endpoint? = null
    private val cache = ByteArray(minOf(512 * 1024L, file.size).toInt())
    private var start = 0L
    private var cached = 0
    @Volatile private var closed = false

    @Synchronized
    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
        if (closed) throw IOException("Preview was closed")
        if (size == 0) return 0
        if (position >= file.size) return -1
        if (position < start || position - start >= cached) {
            val count = minOf(cache.size.toLong(), file.size - position).toInt()
            cached = 0
            endpoint = Lan.contact(peer, endpoint) {
                client.readRange(it, peer.token, file.id, position, file.size, cache, 0, count)
                it
            }
            start = position
            cached = count
        }
        val index = (position - start).toInt()
        val count = minOf(size, cached - index)
        cache.copyInto(buffer, offset, index, index + count)
        return count
    }

    fun stream() = object : InputStream() {
        private var position = 0L
        private val byte = ByteArray(1)
        override fun read() = if (read(byte, 0, 1) < 0) -1 else byte[0].toInt() and 255
        override fun read(buffer: ByteArray, offset: Int, count: Int): Int =
            readAt(position, buffer, offset, count).also { if (it > 0) position += it }
    }

    override fun getSize() = file.size
    override fun close() { closed = true }
}

private fun PreviewSource.decodeImage(): Bitmap {
    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    stream().use { BitmapFactory.decodeStream(it, null, options) }
    val longest = maxOf(options.outWidth, options.outHeight)
    if (options.outWidth <= 0 || options.outHeight <= 0) throw ProtocolError("This image cannot be previewed.")
    options.inSampleSize = 1
    while (longest / options.inSampleSize > 2048) options.inSampleSize *= 2
    options.inJustDecodeBounds = false
    options.inPreferredConfig = Bitmap.Config.ARGB_8888
    return stream().use { BitmapFactory.decodeStream(it, null, options) }
        ?: throw ProtocolError("This image cannot be previewed.")
}

class PreviewActivity : Activity() {
    private lateinit var root: LinearLayout
    private lateinit var status: TextView
    private var imageSource: PreviewSource? = null
    private var imageWorker: java.util.concurrent.ExecutorService? = null
    private var video: VideoPreview? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(18), dp(16), dp(18), dp(16))
            padForSystemBars()
        }
        setContentView(root)
        root.button("Back to Perebros") { finish() }
        status = root.caption("Opening pinned preview…")
        val peer = Pairings(this).find(intent.getStringExtra("pin"))
        val data = intent.getBundleExtra("download")
        val id = data?.getString("id").orEmpty()
        val size = data?.getLong("size", -1) ?: -1
        if (peer == null || !validId(id) || size <= 0) {
            status.text = "This preview is no longer available."
            return
        }
        val file = RemoteFile(id, data?.getString("name").orEmpty(), size)
        root.caption(file.name, 20f, heading = true)
        when (previewType(file)) {
            PreviewType.IMAGE -> image(peer, file)
            PreviewType.VIDEO -> video = VideoPreview(peer, file)
            null -> status.text = "This type of file cannot be previewed."
        }
    }

    private fun image(peer: Peer, file: RemoteFile) {
        val view = ImageView(this).apply {
            adjustViewBounds = true
            scaleType = ImageView.ScaleType.FIT_CENTER
            contentDescription = file.name
        }
        root.addView(view, LinearLayout.LayoutParams(-1, 0, 1f))
        val input = PreviewSource(peer, file).also { imageSource = it }
        val worker = Executors.newSingleThreadExecutor()
        imageWorker = worker
        worker.execute {
            val result = runCatching { input.decodeImage() }
            input.close()
            runOnUiThread {
                if (isDestroyed) return@runOnUiThread
                result.onSuccess {
                    view.setImageBitmap(it)
                    status.text = "Preview only; not saved to Downloads."
                }.onFailure { status.text = (it as? Exception)?.let(::errorMessage) ?: "Could not preview this image." }
            }
        }
    }

    private inner class VideoPreview(private val peer: Peer, private val file: RemoteFile) : SurfaceHolder.Callback {
        private val frame = FrameLayout(this@PreviewActivity)
        private val surface = SurfaceView(this@PreviewActivity)
        private val seek = SeekBar(this@PreviewActivity).apply { contentDescription = "Video position"; isEnabled = false }
        private val play: Button
        private var player: MediaPlayer? = null
        private var source: PreviewSource? = null
        private var scrubbing = false
        private val tick = object : Runnable {
            override fun run() {
                val media = player ?: return
                if (!media.isPlaying) return
                if (!scrubbing) seek.progress = media.currentPosition
                root.postDelayed(this, 250)
            }
        }

        init {
            frame.addView(surface, FrameLayout.LayoutParams(-1, -1, Gravity.CENTER))
            root.addView(frame, LinearLayout.LayoutParams(-1, 0, 1f))
            root.addView(seek, LinearLayout.LayoutParams(-1, -2))
            play = root.button("Play video") { togglePlayback() }.apply { isEnabled = false }
            seek.setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
                override fun onProgressChanged(view: SeekBar, value: Int, fromUser: Boolean) {
                    if (fromUser && !scrubbing) player?.seekTo(value)
                }
                override fun onStartTrackingTouch(view: SeekBar) { scrubbing = true }
                override fun onStopTrackingTouch(view: SeekBar) { player?.seekTo(view.progress); scrubbing = false }
            })
            frame.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
                if (play.isEnabled) player?.let { fit(it.videoWidth, it.videoHeight) }
            }
            surface.holder.addCallback(this)
        }

        private fun fit(width: Int, height: Int) {
            if (width <= 0 || height <= 0 || frame.width <= 0 || frame.height <= 0) return
            val scale = minOf(frame.width.toDouble() / width, frame.height.toDouble() / height)
            val params = surface.layoutParams
            val newWidth = (width * scale).toInt().coerceAtLeast(1)
            val newHeight = (height * scale).toInt().coerceAtLeast(1)
            if (params.width != newWidth || params.height != newHeight) {
                params.width = newWidth
                params.height = newHeight
                surface.layoutParams = params
            }
        }

        override fun surfaceCreated(holder: SurfaceHolder) {
            release()
            status.text = "Opening pinned preview…"
            val media = MediaPlayer().also { player = it }
            try {
                val input = PreviewSource(peer, file).also { source = it }
                media.setDataSource(input)
                media.setDisplay(holder)
                media.setOnVideoSizeChangedListener { _, width, height -> fit(width, height) }
                media.setOnPreparedListener {
                    fit(it.videoWidth, it.videoHeight)
                    seek.max = it.duration.coerceAtLeast(0)
                    seek.isEnabled = seek.max > 0
                    play.isEnabled = true
                    status.text = "Preview only; not saved to Downloads."
                }
                media.setOnCompletionListener {
                    seek.progress = it.duration
                    play.text = "Play video"
                    root.removeCallbacks(tick)
                }
                media.setOnErrorListener { _, _, _ ->
                    release()
                    status.text = "Could not preview this video. Check the connection or download the file."
                    true
                }
                media.prepareAsync()
            } catch (error: Exception) {
                release()
                status.text = errorMessage(error)
            }
        }

        override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
        override fun surfaceDestroyed(holder: SurfaceHolder) = release()

        private fun togglePlayback() {
            val media = player ?: return
            if (media.isPlaying) pause() else {
                media.start()
                play.text = "Pause video"
                root.post(tick)
            }
        }

        fun pause() {
            if (play.isEnabled && player?.isPlaying == true) player?.pause()
            play.text = "Play video"
            root.removeCallbacks(tick)
        }

        fun release() {
            root.removeCallbacks(tick)
            play.isEnabled = false
            play.text = "Play video"
            seek.isEnabled = false
            seek.progress = 0
            source?.close()
            source = null
            player?.release()
            player = null
        }
    }

    override fun onStart() {
        super.onStart()
        Lan.hold(applicationContext, this)
    }

    override fun onPause() {
        video?.pause()
        super.onPause()
    }

    override fun onStop() {
        Lan.release(this)
        super.onStop()
    }

    override fun onDestroy() {
        imageWorker?.shutdownNow()
        imageSource?.close()
        imageSource = null
        video?.release()
        super.onDestroy()
    }
}
