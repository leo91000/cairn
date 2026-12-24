export function paletteRunsHighlightedCommand(event: KeyboardEvent) {
  return event.key === 'Enter' && !event.isComposing && !event.metaKey && !event.ctrlKey
    && !(event.target instanceof Element && event.target.closest('button, a[href]'))
}

/** Ctrl or Command with Enter gives the typed words to an agent, whatever is highlighted. */
export function paletteStartsTask(event: KeyboardEvent) {
  return event.key === 'Enter' && !event.isComposing && (event.metaKey || event.ctrlKey)
}

/** A label cut where the search matches it, ignoring case. */
export function matchedText(label: string, query: string): Array<{ text: string, match: boolean }> {
  const text = query.trim().toLowerCase()
  const at = text ? label.toLowerCase().indexOf(text) : -1
  // Lowercasing can change the length of a few letters: leave such a label whole.
  if (at < 0 || label.toLowerCase().length !== label.length)
    return [{ text: label, match: false }]

  return [
    { text: label.slice(0, at), match: false },
    { text: label.slice(at, at + text.length), match: true },
    { text: label.slice(at + text.length), match: false },
  ].filter(part => part.text)
}
