package app.perebros

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.hardware.Camera
import android.net.Uri
import android.os.Bundle
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import java.util.concurrent.Executors

@Suppress("DEPRECATION")
class ScanActivity : Activity(), SurfaceHolder.Callback {
    private var camera: Camera? = null
    private val worker = Executors.newSingleThreadExecutor()
    private val reader = MacQrReader()
    private lateinit var screen: ScanScreen
    private var resumed = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        screen = ScanScreen(this, this, ::openBrowser)
        setContentView(screen.root)
    }

    private fun openBrowser(link: String) {
        try {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(link)))
            finish()
        } catch (_: ActivityNotFoundException) {
            screen.browserUnavailable()
        }
    }

    override fun onResume() {
        super.onResume()
        resumed = true
        val holder = screen.preview.holder
        if (holder.surface.isValid) openCamera(holder)
    }

    override fun onPause() {
        resumed = false
        closeCamera()
        super.onPause()
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        if (resumed) openCamera(holder)
    }

    private fun openCamera(holder: SurfaceHolder) {
        if (camera != null) return
        try {
            val id = (0 until Camera.getNumberOfCameras()).first { index ->
                Camera.CameraInfo().also { Camera.getCameraInfo(index, it) }.facing == Camera.CameraInfo.CAMERA_FACING_BACK
            }
            val source = Camera.open(id).also { camera = it }
            val info = Camera.CameraInfo().also { Camera.getCameraInfo(id, it) }
            source.setDisplayOrientation(info.orientation)
            val config = source.parameters
            if (Camera.Parameters.FOCUS_MODE_CONTINUOUS_PICTURE in config.supportedFocusModes.orEmpty()) {
                config.focusMode = Camera.Parameters.FOCUS_MODE_CONTINUOUS_PICTURE
                source.parameters = config
            }
            source.setPreviewDisplay(holder)
            source.startPreview()
            next(source, config.previewSize)
        } catch (_: Exception) {
            closeCamera()
            screen.cameraUnavailable()
        }
    }

    private fun next(source: Camera, size: Camera.Size) {
        source.setOneShotPreviewCallback { data, _ ->
            if (camera !== source || isFinishing) return@setOneShotPreviewCallback
            worker.execute {
                val code = data?.let { reader.read(it, size.width, size.height) }
                runOnUiThread {
                    if (camera !== source || isFinishing) return@runOnUiThread
                    handleFrame(code, source, size)
                }
            }
        }
    }

    private fun handleFrame(code: MacQr?, source: Camera, size: Camera.Size) {
        when (code) {
            is MacQr.Pairing -> {
                setResult(RESULT_OK, Intent().putExtra("link", code.link))
                finish()
                return
            }
            is MacQr.Browser -> screen.showBrowserLink(code.link)
            MacQr.Unknown -> screen.showUnknownCode()
            null -> Unit
        }
        next(source, size)
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
    override fun surfaceDestroyed(holder: SurfaceHolder) = closeCamera()

    override fun onDestroy() {
        closeCamera()
        worker.shutdownNow()
        super.onDestroy()
    }

    private fun closeCamera() {
        camera?.release()
        camera = null
    }
}

@Suppress("DEPRECATION")
private class ScanScreen(context: Context, callback: SurfaceHolder.Callback, openBrowser: (String) -> Unit) {
    val preview = SurfaceView(context).also { it.holder.addCallback(callback) }
    private val hint = TextView(context).apply {
        text = "On your Mac, choose Perebros → Pair Android App. Scan the code shown there."
        setTextColor(Color.WHITE)
        textSize = 16f
        gravity = Gravity.CENTER
    }
    private var browserLink: String? = null
    private val browser = Button(context).apply {
        text = "Open HTTP link in browser"
        isAllCaps = false
        visibility = View.GONE
        setOnClickListener { browserLink?.let(openBrowser) }
    }
    private val guide = LinearLayout(context).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER_HORIZONTAL
        setBackgroundColor(0xD0000000.toInt())
        val gap = context.dp(16)
        setOnApplyWindowInsetsListener { view, insets ->
            view.setPadding(gap, gap + insets.systemWindowInsetTop, gap, gap)
            insets
        }
        addView(hint)
        addView(browser)
    }
    val root = FrameLayout(context).apply {
        addView(preview, FrameLayout.LayoutParams(-1, -1))
        addView(guide, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))
    }

    fun cameraUnavailable() {
        hint.text = "Camera unavailable. Scan with your camera app or paste the pairing link in Perebros."
    }

    fun browserUnavailable() {
        hint.text = "No browser is available. Scan the Android pairing QR instead."
    }

    fun showBrowserLink(link: String) {
        if (browserLink == link) return
        browserLink = link
        hint.text = "This QR is for the browser only. For the app, choose Pair Android App on your Mac. Open HTTP links only on trusted Wi-Fi."
        browser.visibility = View.VISIBLE
    }

    fun showUnknownCode() {
        browserLink = null
        browser.visibility = View.GONE
        hint.text = "Not a Perebros code. On the Mac, choose Pair Android App."
    }
}
