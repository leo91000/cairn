package build.cairn.app.data

import java.math.BigDecimal
import java.math.MathContext
import java.math.RoundingMode
import kotlin.math.abs

/** `String(value)` for a JavaScript number. */
internal fun jsNumberString(value: Double): String {
    if (value.isNaN()) return "NaN"
    if (value.isInfinite()) return if (value > 0) "Infinity" else "-Infinity"
    if (value == 0.0) return "0"
    val magnitude = abs(value)
    val decimal = shortestDecimal(magnitude).stripTrailingZeros()
    val sign = if (value < 0) "-" else ""
    if (magnitude >= 1e-6 && magnitude < 1e21) return sign + decimal.toPlainString()
    val digits = decimal.unscaledValue().toString()
    val exponent = decimal.precision() - decimal.scale() - 1
    val mantissa = if (digits.length > 1) "${digits[0]}.${digits.substring(1)}" else digits
    return "$sign${mantissa}e${if (exponent >= 0) "+" else "-"}${abs(exponent)}"
}

private fun shortestDecimal(value: Double): BigDecimal {
    val exact = BigDecimal(value)
    val decimalPlaces = exact.precision() - exact.scale()
    // At most 17 significant decimal digits round-trip a binary64 value. Try the nearest
    // decimal first, then its neighbors for doubles with asymmetric rounding intervals.
    for (digits in 1..17) {
        val nearest = exact.round(MathContext(digits, RoundingMode.HALF_EVEN))
        if (nearest.toDouble() == value) return nearest
        val step = BigDecimal.ONE.scaleByPowerOfTen(decimalPlaces - digits)
        val lower = nearest.subtract(step)
        if (lower.toDouble() == value) return lower
        val upper = nearest.add(step)
        if (upper.toDouble() == value) return upper
    }
    return exact
}
