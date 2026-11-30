package build.cairn.app.data

import java.math.BigDecimal
import kotlin.math.abs
import kotlin.math.floor

/** `String(value)` for a JavaScript number. */
internal fun jsNumberString(value: Double): String {
    if (value.isNaN()) return "NaN"
    if (value.isInfinite()) return if (value > 0) "Infinity" else "-Infinity"
    if (value == 0.0) return "0"
    if (value == floor(value) && abs(value) < 1e21) return BigDecimal(value).toPlainString()
    val decimal = BigDecimal(value.toString())
    if (abs(value) >= 1e-6 && abs(value) < 1e21) return decimal.stripTrailingZeros().toPlainString()
    val digits = decimal.unscaledValue().abs().toString().trimEnd('0').ifEmpty { "0" }
    val exponent = decimal.precision() - decimal.scale() - 1
    val mantissa = if (digits.length > 1) "${digits[0]}.${digits.substring(1)}" else digits
    val sign = if (value < 0) "-" else ""
    return "$sign${mantissa}e${if (exponent >= 0) "+" else "-"}${abs(exponent)}"
}
