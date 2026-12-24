@file:Suppress("DEPRECATION")

package app.perebros

import android.content.Context
import android.hardware.Camera
import android.view.Gravity
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.FrameLayout
import kotlin.math.abs
import kotlin.math.roundToInt

internal class PhotoCamera(
    context: Context,
    private val rotation: () -> Int,
    private val ready: (Boolean) -> Unit,
    private val captured: (ByteArray) -> Unit,
    private val error: (String) -> Unit
) : FrameLayout(context), SurfaceHolder.Callback {
    private var camera: Camera? = null
    private var active = false
    private var ratio = 0f
    private val view = SurfaceView(context).apply { holder.addCallback(this@PhotoCamera) }

    init {
        addView(view, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT, Gravity.CENTER))
        addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> fitPreview() }
    }

    fun resumeCamera() {
        active = true
        if (view.holder.surface.isValid) open(view.holder)
    }

    fun pauseCamera() {
        active = false
        release()
    }

    fun capture() {
        val source = camera ?: return
        ready(false)
        try {
            source.takePicture(null, null) { bytes, _ ->
                if (camera !== source || !active) return@takePicture
                release()
                if (bytes == null || bytes.isEmpty()) error("The camera did not capture a page.") else captured(bytes)
            }
        } catch (_: RuntimeException) {
            release()
            error("Could not capture a page. Try again.")
        }
    }

    override fun surfaceCreated(holder: SurfaceHolder) { if (active) open(holder) }
    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
    override fun surfaceDestroyed(holder: SurfaceHolder) = release()

    private fun open(holder: SurfaceHolder) {
        if (camera != null) return
        try {
            val info = Camera.CameraInfo()
            val id = (0 until Camera.getNumberOfCameras()).first {
                Camera.getCameraInfo(it, info)
                info.facing == Camera.CameraInfo.CAMERA_FACING_BACK
            }
            val source = Camera.open(id).also { camera = it }
            configure(source, info.orientation)
            fitPreview()
            source.setPreviewDisplay(holder)
            source.startPreview()
            ready(true)
        } catch (_: Exception) {
            release()
            error("No back camera is available. Check camera access and try again.")
        }
    }

    private fun configure(source: Camera, orientation: Int) {
        val display = when (rotation()) {
            Surface.ROTATION_90 -> 90
            Surface.ROTATION_180 -> 180
            Surface.ROTATION_270 -> 270
            else -> 0
        }
        val oriented = (orientation - display + 360) % 360
        source.setDisplayOrientation(oriented)
        val params = source.parameters
        val pictures = params.supportedPictureSizes
        val picture = pictures.filter { it.width.toLong() * it.height <= 8_000_000 }
            .maxByOrNull { it.width.toLong() * it.height } ?: pictures.minBy { it.width.toLong() * it.height }
        params.setPictureSize(picture.width, picture.height)
        val aspect = picture.width.toFloat() / picture.height
        val preview = params.supportedPreviewSizes.minWith(compareBy<Camera.Size> {
            abs(it.width.toFloat() / it.height - aspect)
        }.thenBy { abs(1280 - it.width) })
        params.setPreviewSize(preview.width, preview.height)
        params.setRotation(oriented)
        if (Camera.Parameters.FOCUS_MODE_CONTINUOUS_PICTURE in params.supportedFocusModes.orEmpty()) {
            params.focusMode = Camera.Parameters.FOCUS_MODE_CONTINUOUS_PICTURE
        }
        source.parameters = params
        ratio = if (oriented % 180 == 0) preview.width.toFloat() / preview.height else preview.height.toFloat() / preview.width
    }

    private fun fitPreview() {
        if (width <= 0 || height <= 0 || ratio <= 0f) return
        val w = minOf(width, (height * ratio).roundToInt()).coerceAtLeast(1)
        val h = minOf(height, (width / ratio).roundToInt()).coerceAtLeast(1)
        val layout = view.layoutParams
        if (w != layout.width || h != layout.height) {
            layout.width = w
            layout.height = h
            view.layoutParams = layout
        }
    }

    private fun release() {
        val source = camera
        camera = null
        if (source != null) {
            runCatching { source.stopPreview() }
            source.release()
        }
        ready(false)
    }
}
