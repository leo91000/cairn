import { computed, ref } from 'vue'
import { redactSecrets } from './sensitive-text'

interface Detection {
  marker: string
  include: boolean
}

const markers = /⟦hidden \d+⟧/g

// The draft, including the version used to acknowledge a sent revision, contains
// only markers. The originals belong to this editor and never enter Vue state.
export function secretDraft(detected: (count: number) => void) {
  const values = new Map<string, string>()
  const safe = ref('')
  const detections = ref<Detection[]>([])
  const hideNext = ref(false)
  let serial = 0

  function edit(text: string) {
    const reserved = new Set(text.match(markers))
    let count = 0
    const next = redactSecrets(text, (value) => {
      let marker: string
      do {
        marker = `⟦hidden ${++serial}⟧`
      } while (reserved.has(marker))

      values.set(marker, value)
      count++
      return marker
    })
    // An edited or duplicated marker can no longer identify one place to send.
    const unique = new Set<string>()
    for (const marker of next.match(markers) ?? []) {
      if (unique.has(marker))
        values.delete(marker)
      unique.add(marker)
    }

    for (const marker of values.keys()) {
      if (!unique.has(marker))
        values.delete(marker)
    }

    detections.value = [...unique].filter(marker => values.has(marker)).map(marker => ({ marker, include: false }))
    safe.value = next
    if (count)
      detected(count)
  }

  function forget() {
    values.clear()
    detections.value = []
    hideNext.value = false
  }

  function paste(event: ClipboardEvent) {
    const field = event.target
    const data = event.clipboardData
    if (!(field instanceof HTMLTextAreaElement) || field.disabled || !data || data.files.length)
      return

    const text = data.getData('text/plain').replace(/\r\n?/g, '\n')
    if (!text)
      return

    const before = field.value.slice(0, field.selectionStart)
    const after = field.value.slice(field.selectionEnd)
    const next = before + (hideNext.value ? '⟦hidden⟧' : text) + after
    if (!hideNext.value && redactSecrets(next) === next)
      return

    // Intercept the whole paste before native maxlength truncation or undo history.
    event.preventDefault()
    hideNext.value = false
    edit(next)
    field.value = safe.value
    const caret = safe.value.endsWith(after) ? safe.value.length - after.length : safe.value.length
    field.setSelectionRange(caret, caret)
  }

  function prepare(text: string, confirm: (count: number) => boolean) {
    if (redactSecrets(text) !== text)
      return
    const approved = new Set(detections.value.filter(entry => entry.include).map(entry => entry.marker))
    if (!approved.size)
      return { text }
    for (const entry of detections.value)
      entry.include = false
    if (!confirm(approved.size))
      return

    return {
      text: text.replace(markers, marker => approved.has(marker) ? values.get(marker)! : marker),
      allowSensitiveText: true,
    }
  }

  return {
    draft: computed({ get: () => safe.value, set: edit }),
    detections,
    hideNext,
    paste,
    forget,
    prepare,
  }
}
