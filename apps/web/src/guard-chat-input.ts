import { notify } from './api'
import { redactSecrets } from './sensitive-text'

// Secondary chat inputs do not support sending false positives. Capture before
// v-model so even the in-memory questionnaire draft only sees the redaction.
export function guardChatInput(event: Event) {
  const field = event.target
  if (!(field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement))
    return
  const pasting = event.type === 'paste'
  if (pasting) {
    const text = (event as ClipboardEvent).clipboardData?.getData('text/plain')
    if (!text || field.disabled || field.readOnly)
      return
    const insertion = redactSecrets(text)
    const before = field.value.slice(0, field.selectionStart!)
    const after = field.value.slice(field.selectionEnd!)
    const next = before + insertion + after
    if (insertion === text && redactSecrets(next) === next)
      return
    event.preventDefault()
    field.setRangeText(insertion, field.selectionStart!, field.selectionEnd!, 'end')
  }

  const safe = redactSecrets(field.value)
  if (!pasting && safe === field.value)
    return
  field.value = safe
  if (pasting)
    field.dispatchEvent(new Event('input', { bubbles: true }))
  notify('Possible secret removed. Never send passwords in chat. Ask the agent to request a private 1Password fill.')
}
