import type { Caret } from './sensitive-text'
import { computed, ref } from 'vue'
import { hiddenMarkers as markers, redactPaste, redactSecrets } from './sensitive-text'

interface Detection {
  marker: string
  include: boolean
}

// The draft, including the version used to acknowledge a sent revision, contains
// only markers. The originals belong to this editor and never enter Vue state.
export function secretDraft(detected: (count: number) => void) {
  const values = new Map<string, string>()
  const safe = ref('')
  const detections = ref<Detection[]>([])
  const hideNext = ref(false)
  let serial = 0

  const reviewItems = computed(() => {
    const active = new Map(detections.value.map(entry => [entry.marker, entry]))
    return [...new Set(safe.value.match(markers))].map(marker => ({ marker, entry: active.get(marker) }))
  })

  function capture(value: string, reserved: Set<string>) {
    let marker: string
    do {
      marker = `⟦hidden ${++serial}⟧`
    } while (reserved.has(marker))

    values.set(marker, value)
    return marker
  }

  // If deleting an undelivered message races a reload, its redacted block
  // must still compare equal. Number these markers from the message ID and
  // position only. Never fingerprint a value or revive a saved placeholder.
  function returnedText(text: string, messageId: string) {
    let number = 1n
    for (const char of messageId)
      number = BigInt.asUintN(64, number * 31n + BigInt(char.charCodeAt(0)))

    const reserved = new Set(text.match(markers))
    const existing = new Set(safe.value.match(markers))
    let ordinal = 0
    return redactSecrets(text, (value) => {
      let marker: string
      do {
        marker = `⟦hidden 0${++ordinal}${number.toString().padStart(20, '0')}⟧`
      } while (reserved.has(marker))

      if (!existing.has(marker))
        values.set(marker, value)
      return marker
    })
  }

  function edit(text: string, inserted?: Map<string, string>, caret?: Caret) {
    const reserved = new Set(text.match(markers))
    let count = 0
    const next = redactSecrets(text, (value) => {
      count++
      // A quoted password assignment can match around the newly hidden paste.
      // Keep that paste in the single outer detection, never resolve old markers.
      const original = inserted ? value.replace(markers, marker => inserted.get(marker) ?? marker) : value
      return capture(original, reserved)
    }, caret)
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
    if (inserted)
      count += detections.value.filter(entry => inserted.has(entry.marker)).length
    safe.value = next
    if (count)
      detected(count)
  }

  function revoke() {
    hideNext.value = false
    for (const entry of detections.value)
      entry.include = false
  }

  function forget() {
    revoke()
    values.clear()
    detections.value = []
  }

  // Drafts can share the same marker text, even within a single mounted chat view.
  function restore(text: string) {
    forget()
    edit(text)
  }

  function remove(marker: string) {
    if (reviewItems.value.some(item => item.marker === marker))
      edit(safe.value.replaceAll(marker, ''))
  }

  function insert(before: string, text: string, after: string, caret?: Caret) {
    const reserved = new Set((before + text + after).match(markers))
    const inserted = new Map<string, string>()

    function replace(value: string) {
      const marker = capture(value, reserved)
      inserted.set(marker, value)
      return marker
    }

    const next = redactPaste(before, text, after, replace, hideNext.value, caret)
    if (!inserted.size)
      return false
    hideNext.value = false
    edit(next, inserted, caret)
    return true
  }

  function paste(event: ClipboardEvent) {
    const field = event.target
    const data = event.clipboardData
    if (!(field instanceof HTMLTextAreaElement) || field.disabled || data?.files.length)
      return

    const text = data?.getData('text/plain').replace(/\r\n?/g, '\n')
    if (!text) {
      if (hideNext.value)
        event.preventDefault()
      return
    }

    const before = field.value.slice(0, field.selectionStart)
    const after = field.value.slice(field.selectionEnd)
    const caret = { offset: before.length + text.length }
    if (!insert(before, text, after, caret))
      return

    // Intercept the whole paste before native maxlength truncation or undo history.
    event.preventDefault()
    field.value = safe.value
    field.setSelectionRange(caret.offset, caret.offset)
  }

  function prepare(text: string, confirm: (count: number) => boolean) {
    if (redactSecrets(text) !== text)
      return
    const approved = new Set(detections.value.filter(entry => entry.include).map(entry => entry.marker))
    if (!approved.size)
      return { text }
    revoke()
    if (!confirm(approved.size))
      return

    return {
      text: text.replace(markers, marker => approved.has(marker) ? values.get(marker)! : marker),
      allowSensitiveText: true,
    }
  }

  return {
    replaceWithCaret(text: string, offset: number) {
      const caret = { offset }
      edit(text, undefined, caret)
      return caret.offset
    },
    draft: computed({ get: () => safe.value, set: edit }),
    detections,
    reviewItems,
    returnedText,
    remove,
    insert,
    hideNext,
    restore,
    paste,
    forget,
    revoke,
    prepare,
  }
}
