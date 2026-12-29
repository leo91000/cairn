import patterns from '../../../packages/contracts/generated/sensitive-patterns.json'

const detector = new RegExp(Object.values(patterns).join('|'), 'gi')
const token = new RegExp(`^(?:${patterns.token})$`, 'i')
const closedPrivateKey = /^-----BEGIN [\s\S]*-----END (?:[A-Z0-9]+ ){0,3}PRIVATE KEY-----$/i
export const hiddenMarkers = /⟦hidden \d+⟧/g

interface Range {
  start: number
  end: number
}

function ranges(text: string, offset = 0): Range[] {
  // An unquoted assignment can end at the space inside a numbered marker.
  // Include the complete marker so an outer detection can own the fresh paste.
  const markers = text.matchAll(hiddenMarkers)
  let marker = markers.next().value
  const result: Range[] = []
  for (const match of text.matchAll(detector)) {
    let end = match.index + match[0].length
    while (marker && marker.index < end) {
      end = Math.max(end, marker.index + marker[0].length)
      marker = markers.next().value
    }

    result.push({ start: offset + match.index, end: offset + end })
  }

  return result
}

export interface Caret {
  offset: number
}

function redactRanges(text: string, matches: Range[], replace: (value: string) => string, caret?: Caret) {
  const offset = caret?.offset
  let result = ''
  let cursor = 0
  for (const { start, end } of matches) {
    result += text.slice(cursor, start) + replace(text.slice(start, end))
    // A replacement spanning the caret leaves it just after the marker.
    // Later ranges still use offsets in the original text.
    if (caret && offset !== undefined && start < offset)
      caret.offset = result.length + Math.max(0, offset - end)
    cursor = end
  }

  return result + text.slice(cursor)
}

export function redactSecrets(text: string, replace: (value: string) => string = () => '⟦hidden⟧', caret?: Caret) {
  if (!caret && !text.includes('⟦hidden '))
    return text.replace(detector, replace)

  return redactRanges(text, ranges(text), replace, caret)
}

export function redactPaste(
  before: string,
  insertion: string,
  after: string,
  replace: (value: string) => string = () => '⟦hidden⟧',
  manual = false,
  caret?: Caret,
) {
  const text = before + insertion + after
  const end = before.length + insertion.length
  const clipboard = ranges(insertion, before.length)
  const raw = manual ? [{ start: before.length, end }] : clipboard
  const boundaries = new Map(clipboard.map(range => [range.start, range.end]))
  const context = ranges(text)

  // A complete clipboard match stops before adjacent words or earlier markers.
  // A partial PEM may continue to an end marker already in the draft. Matches
  // that begin before the insertion also retain their full contextual span.
  for (const range of context) {
    const boundary = boundaries.get(range.start)
    if (boundary !== undefined && range.end > boundary && !closedPrivateKey.test(text.slice(range.start, range.end)))
      range.end = boundary

    const insideManualPaste = manual && range.start >= before.length && range.start < end
    if (insideManualPaste && range.end > end && token.test(text.slice(range.start, range.end)))
      range.end = end
  }

  // Inspect both original strings before replacing either. Masking a token
  // first can split a larger credential and leave its prefix or suffix behind.
  const merged: Range[] = []
  for (const range of [...raw, ...context].sort((a, b) => a.start - b.start)) {
    const previous = merged.at(-1)
    if (previous && range.start < previous.end)
      previous.end = Math.max(previous.end, range.end)
    else
      merged.push(range)
  }

  return redactRanges(text, merged, replace, caret)
}
