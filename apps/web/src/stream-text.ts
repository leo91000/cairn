const pipeRow = /^ {0,3}\|/
const partialDelimiter = /^ {0,3}\|[\s:|-]*$/

function delimiterRow(row: string) {
  return row.trim().replace(/^\||\|$/g, '').split('|').every(cell => /^:?-+:?$/.test(cell.trim()))
}

// Reveal a table with its header, delimiter and first row at once. Its pipes never
// flash as a paragraph, and its column sample matches the reply once it is stored.
// Later rows appear once complete, never as a half-filled row.
function pendingTable(source: string, end: number, line: string) {
  if (line && !pipeRow.test(line))
    return -1

  const rows: string[] = []
  let start = end
  while (start > 0 && rows.length < 3) {
    const previous = source.lastIndexOf('\n', start - 2) + 1
    const row = source.slice(previous, start - 1)
    if (!pipeRow.test(row))
      break
    rows.unshift(row)
    start = previous
  }

  if (rows.length === 3)
    return line ? end : -1

  const second = rows[1] ?? line
  const table = rows.length < 2
    ? !rows.length || !line || partialDelimiter.test(line)
    : delimiterRow(second)
  return (rows.length || line) && table ? start : -1
}

// A lone block marker can turn the paragraph above into a heading (setext `-`, `=`)
// or add an empty block. Hold it until the line has content.
// A bare number may be the start of the next list item, before its dot arrives.
const lonelyMarker = /^[ \t]*(?:[-+*>]|\d{1,9}[.)]?|#{1,6}|=+|-+|`{1,2}|~{1,2})[ \t]*$/
const listItem = /^ {0,3}(?:[-*+]|\d{1,9}[.)])(?:[ \t]|$)/

// Four spaces open a code block only after a blank line and outside a list item;
// otherwise they nest a list or continue a paragraph.
function indentedCode(source: string, end: number) {
  const lines = source.slice(0, end).split('\n').slice(0, -1)
  let index = lines.length - 1
  while (index >= 0 && /^(?: {4}|\t)/.test(lines[index]!))
    index--
  if (index >= 0 && lines[index]!.trim())
    return false
  while (index >= 0 && (!lines[index]!.trim() || /^(?: {4}|\t)/.test(lines[index]!)))
    index--
  return index < 0 || !listItem.test(lines[index]!)
}

function openFence(text: string) {
  let fence = ''
  for (const part of text.split('\n')) {
    const body = part.replace(/^\s*(?:(?:[>\-*+]|\d+[.)])\s*)+/, '')
    const marker = /^\s*(`{3,}|~{3,})/.exec(body)?.[1]
    if (!marker)
      continue
    if (!fence)
      fence = marker
    else if (marker.startsWith(fence) && body.trim() === marker)
      fence = ''
  }

  return fence
}

// Only the unfinished tail is provisional. Always parse the original source at rest.
export function streamingText(source: string) {
  const end = source.lastIndexOf('\n') + 1
  const line = source.slice(end)
  const table = pendingTable(source, end, line)
  const lonely = lonelyMarker.test(line)
  if ((table < 0 && !lonely && !/[`*[~_]/.test(line)) || line.length > 4096)
    return source
  if (openFence(source.slice(0, end)) || /^ {0,3}(?:`{3,}|~{3,})/.test(line))
    return source
  if (table >= 0)
    return source.slice(0, table)
  if (lonely)
    return source.slice(0, end)

  if ((/^(?: {4}|\t)/.test(line) && indentedCode(source, end)) || /\\[\\`*_~[\]()!]/.test(line))
    return source
  // Skip complete code spans and never interpret their brackets or asterisks.
  if (line.includes('``'))
    return source
  if ((line.match(/`/g)?.length ?? 0) % 2)
    return line.endsWith('`') ? source.slice(0, -1) : `${source}\``

  // Code spans and a list or quote marker never open emphasis.
  const marker = /^ {0,3}(?:>[ \t]?|(?:[-*+]|\d+[.)])[ \t]+)*/.exec(line)![0].length
  const codeEnd = Math.max(line.lastIndexOf('`') + 1, marker)
  let visible = line
  const bracket = line.lastIndexOf('[')
  if (bracket >= codeEnd && line[bracket + 1] !== '^' && (bracket === 0 || /[!\s*_~(]/.test(line[bracket - 1]!)) && !line.slice(bracket).includes(')') && line[bracket - 1] !== '\\') {
    // Show a link label once `](` proves it is one. Until then hold the bracketed
    // text, so a citation or task box never loses its brackets for a frame.
    const tail = line.slice(bracket + 1)
    const start = bracket - Number(line[bracket - 1] === '!')
    if (/\]\([^)]*$/.test(tail))
      visible = line.slice(0, start) + tail.split(']')[0]
    else if (!tail.includes(']') || tail.endsWith(']'))
      visible = line.slice(0, start)
  }

  // Underscores inside a word never open emphasis; the preceding-space rule skips them.
  for (const delimiter of ['***', '**', '__', '~~', '*', '_']) {
    const start = visible.lastIndexOf(delimiter)
    if (start < codeEnd || visible.slice(codeEnd).split(delimiter).length % 2 !== 0 || (start > 0 && !/\s/.test(visible[start - 1]!)))
      continue
    const body = visible.slice(start + delimiter.length)
    if (!body) {
      visible = visible.slice(0, start)
    }
    else if (!/^\s/.test(body)) {
      while (delimiter.length > 1 && visible.endsWith(delimiter[0]!))
        visible = visible.slice(0, -1)
      visible = visible.trimEnd() + delimiter
    }

    break
  }

  // Hiding a bracket or delimiter can leave only a list marker behind.
  return source.slice(0, end) + (lonelyMarker.test(visible) ? '' : visible)
}
