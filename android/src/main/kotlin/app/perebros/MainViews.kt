package app.perebros

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.os.Build
import android.text.SpannableString
import android.text.Spanned
import android.text.format.Formatter
import android.text.style.ForegroundColorSpan
import android.text.style.RelativeSizeSpan
import android.view.Gravity
import android.view.View
import android.view.WindowInsets
import android.widget.Button
import android.widget.ImageButton
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

private val ink = 0xff202039.toInt()
private val muted = 0xff626680.toInt()
private val accent = 0xff614ce3.toInt()
private val lavender = 0xffefedff.toInt()

internal fun Context.dp(value: Int) = (resources.displayMetrics.density * value).toInt()

@Suppress("DEPRECATION")
internal fun View.padForSystemBars() {
    val left = paddingLeft
    val top = paddingTop
    val right = paddingRight
    val bottom = paddingBottom
    setOnApplyWindowInsetsListener { view, insets ->
        if (Build.VERSION.SDK_INT >= 30) {
            val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
            view.setPadding(left + bars.left, top + bars.top, right + bars.right, bottom + bars.bottom)
        } else {
            view.setPadding(left + insets.systemWindowInsetLeft, top + insets.systemWindowInsetTop,
                right + insets.systemWindowInsetRight, bottom + insets.systemWindowInsetBottom)
        }
        insets
    }
}

internal fun Context.settingsColumn() = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    val gap = context.dp(16)
    setPadding(gap, gap, gap, gap)
}

internal fun LinearLayout.scrollingScreen() = ScrollView(context).apply {
    isFillViewport = true
    addView(this@scrollingScreen)
    padForSystemBars()
}

private fun Context.rounded(color: Int, radius: Int) = GradientDrawable().apply {
    setColor(color)
    cornerRadius = dp(radius).toFloat()
}

internal fun LinearLayout.column(gap: Int = 0) = LinearLayout(context).also { column ->
    column.orientation = LinearLayout.VERTICAL
    addView(column, LinearLayout.LayoutParams(-1, -2).apply { topMargin = context.dp(gap) })
}

internal fun LinearLayout.row() = column().apply {
    orientation = LinearLayout.HORIZONTAL
    gravity = Gravity.CENTER_VERTICAL
}

internal fun LinearLayout.card(gap: Int = 16) = column(gap).apply {
    background = context.rounded(Color.WHITE, 24).apply { setStroke(context.dp(1), 0xffe5e6f0.toInt()) }
    setPadding(context.dp(20), context.dp(18), context.dp(20), context.dp(18))
}

internal fun LinearLayout.caption(value: CharSequence, size: Float = 15f, heading: Boolean = false): TextView {
    val label = TextView(context).apply {
        text = value
        textSize = size
        setTextColor(if (heading) ink else muted)
        isAccessibilityHeading = heading
        if (heading) {
            typeface = Typeface.DEFAULT_BOLD
            letterSpacing = -0.025f
        }
        setLineSpacing(context.dp(3).toFloat(), 1f)
        setPadding(0, context.dp(4), 0, context.dp(4))
    }
    val horizontal = orientation == LinearLayout.HORIZONTAL
    addView(label, if (horizontal) LinearLayout.LayoutParams(0, -2, 1f) else LinearLayout.LayoutParams(-1, -2))
    return label
}

internal fun TextView.startIcon(icon: Int, gap: Int) {
    setCompoundDrawablesRelativeWithIntrinsicBounds(icon, 0, 0, 0)
    compoundDrawablePadding = context.dp(gap)
}

internal fun LinearLayout.button(label: CharSequence, primary: Boolean = false, icon: Int = 0, click: () -> Unit): Button {
    val button = Button(context).apply {
        text = label
        textSize = 16f
        isAllCaps = false
        setSingleLine(false)
        letterSpacing = 0f
        typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
        setTextColor(if (primary) Color.WHITE else accent)
        stateListAnimator = null
        background = RippleDrawable(ColorStateList.valueOf(0x264d39c8), context.rounded(if (primary) accent else lavender, 15), null)
        minHeight = context.dp(54)
        setPadding(context.dp(16), context.dp(12), context.dp(16), context.dp(12))
        if (icon != 0) startIcon(icon, 8)
        setOnClickListener { click() }
    }
    addView(button, LinearLayout.LayoutParams(-1, -2).apply { topMargin = context.dp(10) })
    return button
}

internal fun LinearLayout.iconButton(label: String, icon: Int, click: (View) -> Unit) {
    val control = ImageButton(context).apply {
        contentDescription = label
        tooltipText = label
        setImageResource(icon)
        background = RippleDrawable(ColorStateList.valueOf(0x264d39c8), context.rounded(lavender, 16), null)
        setOnClickListener(click)
    }
    addView(control, LinearLayout.LayoutParams(context.dp(48), context.dp(48)).apply { marginStart = context.dp(8) })
}

internal fun LinearLayout.downloadButton(file: RemoteFile, click: () -> Unit) {
    val size = Formatter.formatFileSize(context, file.size)
    val label = SpannableString("${file.name}\n$size")
    val start = file.name.length + 1
    label.setSpan(RelativeSizeSpan(0.85f), start, label.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
    label.setSpan(ForegroundColorSpan(muted), start, label.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
    button(label, click = click).apply {
        contentDescription = "Download ${file.name} · $size"
        setTextColor(ink)
        gravity = Gravity.START or Gravity.CENTER_VERTICAL
        setCompoundDrawablesRelativeWithIntrinsicBounds(0, 0, R.drawable.download, 0)
        compoundDrawablePadding = context.dp(12)
    }
}
