package build.cairn.app.ui

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import build.cairn.app.data.protectedComment

/** Preserve the actual selection: a common prefix can include the start of a paste. */
@Composable
internal fun protectedEditor(
    text: String,
    update: (String) -> Unit,
): Pair<TextFieldValue, (TextFieldValue) -> Unit> {
    var current by remember { mutableStateOf(TextFieldValue(text)) }
    val field = if (current.text == text) current else TextFieldValue(text)
    return field to
        { next ->
            val value = next.text
            if (value == field.text) {
                current = next
            } else {
                val start = field.selection.min
                val end = value.length - (text.length - field.selection.max)
                val inserted =
                    if (
                        end >= start &&
                            value.startsWith(text.take(start)) &&
                            value.endsWith(text.drop(field.selection.max))
                    )
                        start until end
                    else null
                var selection = next.selection
                val safe =
                    protectedComment(value, inserted) { range, length ->
                        fun adjust(offset: Int) =
                            when {
                                offset <= range.first -> offset
                                offset <= range.last + 1 -> range.first + length
                                else -> offset - (range.last + 1 - range.first) + length
                            }
                        selection = TextRange(adjust(selection.start), adjust(selection.end))
                    }
                current = if (safe == value) next else TextFieldValue(safe, selection)
                update(safe)
            }
        }
}

@Composable
internal fun ProtectedField(
    label: String,
    value: String,
    onChange: (String) -> Unit,
    lines: Int = 1,
    enabled: Boolean = true,
    keyboardOptions: KeyboardOptions = InputKeyboards.Sentences,
) {
    val (field, edit) = protectedEditor(value, onChange)
    OutlinedTextField(
        field,
        edit,
        Modifier.fillMaxWidth(),
        label = { Text(label) },
        keyboardOptions = keyboardOptions,
        minLines = lines,
        maxLines = if (lines == 1) 1 else 20,
        singleLine = lines == 1,
        enabled = enabled,
    )
}
