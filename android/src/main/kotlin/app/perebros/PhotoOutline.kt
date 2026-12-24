package app.perebros

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.view.MotionEvent
import android.view.View
import kotlin.math.hypot

internal class PhotoOutline(context: Context, private val bitmap: Bitmap, points: List<PhotoPoint>) : View(context) {
    private val quad = points.toMutableList()
    val corners: List<PhotoPoint> get() = quad
    private val image = RectF()
    private val stroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.CYAN
        strokeWidth = context.dp(2).toFloat()
        style = Paint.Style.STROKE
    }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply { color = Color.CYAN }
    private val path = Path()
    private val radius = context.dp(9).toFloat()
    private var selected = -1

    init { contentDescription = "Document image with four crop corners" }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        val scale = minOf(w.toFloat() / bitmap.width, h.toFloat() / bitmap.height)
        val dw = bitmap.width * scale
        val dh = bitmap.height * scale
        image.set((w - dw) / 2, (h - dh) / 2, (w + dw) / 2, (h + dh) / 2)
    }

    override fun onDraw(canvas: Canvas) {
        canvas.drawBitmap(bitmap, null, image, fill)
        path.rewind()
        for ((index, point) in quad.withIndex()) {
            val x = canvasX(point)
            val y = canvasY(point)
            if (index == 0) path.moveTo(x, y) else path.lineTo(x, y)
        }
        path.close()
        canvas.drawPath(path, stroke)
        for (point in quad) canvas.drawCircle(canvasX(point), canvasY(point), radius, fill)
    }

    private fun canvasX(point: PhotoPoint) = image.left + point.x * image.width()
    private fun canvasY(point: PhotoPoint) = image.top + point.y * image.height()

    fun nudge(index: Int, offset: PhotoPoint) {
        val point = quad.getOrNull(index) ?: return
        move(index, point.x + offset.x, point.y + offset.y)
    }

    private fun move(index: Int, x: Float, y: Float) {
        quad[index] = PhotoPoint(x.coerceIn(0f, 1f), y.coerceIn(0f, 1f))
        invalidate()
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (image.isEmpty) return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                val nearest = quad.indices.minBy { distance(quad[it], event) }
                if (distance(quad[nearest], event) > radius * 4) return false
                selected = nearest
            }
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_UP -> {
                if (selected == -1) return false
                move(selected, (event.x - image.left) / image.width(), (event.y - image.top) / image.height())
                if (event.actionMasked == MotionEvent.ACTION_UP) { selected = -1; performClick() }
            }
            MotionEvent.ACTION_CANCEL -> selected = -1
            else -> return false
        }
        return true
    }

    private fun distance(point: PhotoPoint, event: MotionEvent) = hypot(event.x - canvasX(point), event.y - canvasY(point))

    override fun performClick(): Boolean = super.performClick()
}
