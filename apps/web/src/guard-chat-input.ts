import { notify } from './api'
import { redactSecrets } from './sensitive-text'

// Secondary chat inputs do not support sending false positives. Capture before
// v-model so even the in-memory questionnaire draft only sees the redaction.
export function guardChatInput(event: Event) {
  const field = event.target
  if (!(field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement))
    return
  const safe = redactSecrets(field.value)
  if (safe !== field.value) {
    field.value = safe
    notify('Possible secret removed. Never send passwords in chat. Ask the agent to request a private 1Password fill.')
  }
}
