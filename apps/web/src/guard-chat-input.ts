import { notify } from './api'
import { redactPaste, redactSecrets } from './sensitive-text'

// Secondary chat inputs do not support sending false positives. Capture before
// v-model so even the in-memory questionnaire draft only sees the redaction.
export function guardChatInput(event: Event) {
  const field = event.target
  if (!(field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement))
    return
  const pasting = event.type === 'paste'
  const caret = { offset: field.selectionStart ?? field.value.length }
  if (pasting) {
    const text = (event as ClipboardEvent).clipboardData?.getData('text/plain')
    if (!text || field.disabled || field.readOnly)
      return
    const before = field.value.slice(0, field.selectionStart!)
    const after = field.value.slice(field.selectionEnd!)
    caret.offset = before.length + text.length
    const next = redactPaste(before, text, after, undefined, false, caret)
    if (next === before + text + after)
      return
    event.preventDefault()
    field.value = next
  }

  const safe = redactSecrets(field.value, undefined, caret)
  if (!pasting && safe === field.value)
    return
  field.value = safe
  field.setSelectionRange(caret.offset, caret.offset)
  if (pasting)
    field.dispatchEvent(new Event('input', { bubbles: true }))
  notify('Possible secret removed. Never send passwords in chat. Ask the agent to request a private 1Password fill.')
}
