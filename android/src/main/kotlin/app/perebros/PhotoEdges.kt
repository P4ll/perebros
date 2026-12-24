package app.perebros

import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.roundToInt

internal data class PhotoPoint(val x: Float, val y: Float)

internal val photoDefaultCorners = listOf(
    PhotoPoint(.06f, .06f), PhotoPoint(.94f, .06f), PhotoPoint(.94f, .94f), PhotoPoint(.06f, .94f)
)

internal fun photoCropSize(corners: List<PhotoPoint>, width: Int, height: Int, limit: Int): Pair<Int, Int>? {
    if (!validPhotoCorners(corners)) return null
    val (a, b, c, d) = corners
    fun distance(p: PhotoPoint, q: PhotoPoint) = hypot((p.x - q.x) * width, (p.y - q.y) * height)
    val w = maxOf(distance(a, b), distance(d, c))
    val h = maxOf(distance(a, d), distance(b, c))
    val scale = minOf(1f, limit / maxOf(w, h))
    return (w * scale).roundToInt().coerceAtLeast(2) to (h * scale).roundToInt().coerceAtLeast(2)
}

private fun validPhotoCorners(points: List<PhotoPoint>): Boolean {
    if (points.size != 4 || points.any { it.x !in 0f..1f || it.y !in 0f..1f }) return false
    var area = 0f
    for (i in points.indices) {
        val a = points[i]
        val b = points[(i + 1) % 4]
        val c = points[(i + 2) % 4]
        if ((b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x) <= .002f) return false
        area += a.x * b.y - a.y * b.x
    }
    return area >= .04f
}

internal fun detectPhotoCorners(gray: IntArray, width: Int, height: Int): List<PhotoPoint>? {
    if (width < 24 || height < 24) return null
    val left = findPhotoEdge(gray, width, height, vertical = true, near = true) ?: return null
    val right = findPhotoEdge(gray, width, height, vertical = true, near = false) ?: return null
    val top = findPhotoEdge(gray, width, height, vertical = false, near = true) ?: return null
    val bottom = findPhotoEdge(gray, width, height, vertical = false, near = false) ?: return null
    fun intersection(side: PhotoEdge, end: PhotoEdge): PhotoPoint {
        val x = (side.mid + side.slope * (end.mid - .5f - end.slope * .5f)) /
            (1 - side.slope * end.slope)
        return PhotoPoint(x, end.mid + end.slope * (x - .5f))
    }
    return listOf(intersection(left, top), intersection(right, top), intersection(right, bottom),
        intersection(left, bottom)).takeIf(::validPhotoCorners)
}

private data class PhotoEdge(val mid: Float, val slope: Float)

// Score long same-polarity edges through the middle of each side; page text rarely spans that far.
private fun findPhotoEdge(gray: IntArray, width: Int, height: Int, vertical: Boolean, near: Boolean): PhotoEdge? {
    val across = if (vertical) width else height
    val along = if (vertical) height else width
    val middleStart = along / 5
    val middleEnd = along - middleStart
    val mids = if (near) (across / 20)..(across * 47 / 100) else (across * 53 / 100)..(across - across / 20 - 1)
    val pixelsAcross = across - 1f
    val pixelsAlong = along - 1f
    var best = 0
    var edge: PhotoEdge? = null
    for (step in -12..12) {
        val slope = step / 20f
        val dx = slope * pixelsAcross / pixelsAlong
        for (mid in mids) {
            var sum = 0
            var votes = 0
            for (position in middleStart until middleEnd) {
                val cross = (mid + dx * (position - pixelsAlong * .5f)).roundToInt()
                if (cross !in 2 until across - 2) continue
                val i = if (vertical) position * width + cross else cross * width + position
                val offset = if (vertical) 2 else width * 2
                val gradient = gray[i + offset] - gray[i - offset]
                if (abs(gradient) >= 18) {
                    votes += if (gradient < 0) -1 else 1
                    sum += gradient.coerceIn(-64, 64)
                }
            }
            if (abs(votes) * 2 >= middleEnd - middleStart && abs(sum) > best) {
                best = abs(sum)
                edge = PhotoEdge(mid / pixelsAcross, slope)
            }
        }
    }
    return edge
}
