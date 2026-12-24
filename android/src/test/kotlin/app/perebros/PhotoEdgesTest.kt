package app.perebros

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import kotlin.math.roundToInt

class PhotoEdgesTest {
    private val page = listOf(PhotoPoint(.17f, .15f), PhotoPoint(.83f, .20f),
        PhotoPoint(.75f, .87f), PhotoPoint(.25f, .80f))

    private fun frame(width: Int, height: Int) = IntArray(width * height) { index ->
        val x = (index % width).toFloat() / (width - 1)
        val y = (index / width).toFloat() / (height - 1)
        val inside = page.indices.all {
            val a = page[it]
            val b = page[(it + 1) % page.size]
            (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x) >= 0
        }
        when {
            !inside -> 35
            x in .36f.. .66f && y in .35f.. .67f && (y * 80).roundToInt() % 4 == 0 -> 100
            else -> 215
        }
    }

    @Test fun detectsAnOffCenterPerspectivePageWithEitherContrastPolarity() {
        val gray = frame(144, 180)
        fun checkCorners(contrast: String) {
            val actual = detectPhotoCorners(gray, 144, 180) ?: throw AssertionError("No corners for $contrast")
            assertEquals(contrast, page.size, actual.size)
            for (i in page.indices) {
                assertEquals("$contrast corner $i x", page[i].x, actual[i].x, .045f)
                assertEquals("$contrast corner $i y", page[i].y, actual[i].y, .045f)
            }
        }
        checkCorners("light page")
        for (i in gray.indices) gray[i] = 255 - gray[i]
        checkCorners("dark page")
    }

    @Test fun doesNotGuessEdgesInUniformOrTooSmallFrames() {
        assertNull(detectPhotoCorners(IntArray(100 * 120) { 110 }, 100, 120))
        assertNull(detectPhotoCorners(frame(12, 32), 12, 32))
    }

    @Test fun respectsAdjustedCornersAndBoundsTheOutputResolution() {
        val rectangle = listOf(PhotoPoint(.25f, .125f), PhotoPoint(.75f, .125f),
            PhotoPoint(.75f, .875f), PhotoPoint(.25f, .875f))
        assertEquals(400 to 900, photoCropSize(rectangle, 800, 1200, 1800))
        assertEquals(800 to 1800, photoCropSize(rectangle, 2000, 3000, 1800))
        assertNull(photoCropSize(listOf(rectangle[0], rectangle[2], rectangle[1], rectangle[3]), 800, 1200, 1800))
        assertNull(photoCropSize(rectangle.map { it.copy(y = .5f) }, 800, 1200, 1800))
    }
}
