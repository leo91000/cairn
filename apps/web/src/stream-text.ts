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
// Spaced markers (`* *`) may become a rule, a reference label its definition.
const lonelyMarker = /^[ \t]*(?:[-+*>_]|\d{1,9}[.)]?|#{1,6}|=+|([-*_])(?:[ \t]*\1)+|`{1,2}|~{1,2}|\[[^\]]+\]:)[ \t]*$/
const listItem = /^ {0,3}(?:[-*+]|\d{1,9}[.)])(?:[ \t]|$)/
// An empty task box renders as literal brackets until its text arrives.
const taskBox = /^[ \t]*(?:[-+*]|\d{1,9}[.)])[ \t]+\[[ x]?\]?[ \t]*$/i
const containerPrefix = /^\s*(?:(?:[>\-*+]|\d+[.)])\s*)+/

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
    const body = part.replace(containerPrefix, '')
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

// A link label is its own inline context: its delimiter runs never pair outside it.
const labelRuns = (text: string) => text.replace(/[*_~]/g, 'a')

// The line as Markdown sees it: code spans and link destinations become neutral
// letters, so their brackets and asterisks never count. Indices stay aligned.
// An unclosed code span is closed with its own run, or dropped while empty.
function maskLine(line: string) {
  let visible = line
  let masked = ''
  let index = 0
  while (index < line.length) {
    if (line[index] !== '`') {
      masked += line[index++]
      continue
    }

    let after = index
    while (line[after] === '`')
      after++
    const run = after - index
    let close = after
    while (close < line.length) {
      let next = close
      while (line[next] === '`')
        next++
      if (next - close === run)
        break
      close = next > close ? next : close + 1
    }

    if (close >= line.length) {
      // Trailing backticks may begin the closing run: leave them out until it is whole.
      const body = line.slice(after).replace(/`+$/, '')
      const empty = !body.trim()
      visible = empty ? line.slice(0, index) : line.slice(0, after) + body + line.slice(index, after)
      masked += empty ? '' : 'a'.repeat(visible.length - index)
      break
    }

    // The closing backtick stays: Markdown sees punctuation before what follows.
    masked += `${'a'.repeat(close + run - index - 1)}\``
    index = close + run
  }

  // A complete destination, with any balanced parentheses, is neutral too.
  const links: [number, number, number][] = []
  for (let start = masked.indexOf(']('); start >= 0; start = masked.indexOf('](', start + 2)) {
    let depth = 0
    let close = start + 2
    while (close < masked.length && (masked[close] !== ')' || depth)) {
      depth += Number(masked[close] === '(') - Number(masked[close] === ')')
      close++
    }

    if (close >= masked.length)
      continue

    let open = start - 1
    for (let nested = 0; open >= 0 && (masked[open] !== '[' || nested); open--)
      nested += Number(masked[open] === ']') - Number(masked[open] === '[')
    masked = masked.slice(0, start + 2) + 'a'.repeat(close - start - 2) + masked.slice(close)
    if (open >= 0)
      links.push([open, start, close])
  }

  // A bare address is an automatic link: its underscores and brackets are not Markdown.
  // As in GFM it starts after a space or delimiter and leaves trailing punctuation out.
  for (let start = 0; start < masked.length; start++) {
    if ((start && !/[\s*_~(]/.test(masked[start - 1]!)) || !/^(?:https?:\/\/|www\.)/.test(masked.slice(start, start + 8)))
      continue
    let stop = start
    while (stop < masked.length && !/[\s<\]]/.test(masked[stop]!))
      stop++
    while (stop > start && `*_~?!.,:;'"`.includes(masked[stop - 1]!))
      stop--
    const url = () => masked.slice(start, stop)
    while (masked[stop - 1] === ')' && url().split('(').length < url().split(')').length)
      stop--
    masked = masked.slice(0, start) + 'a'.repeat(stop - start) + masked.slice(stop)
    start = stop
  }

  // Brackets are resolved on that mask. For emphasis a complete link reads like a
  // quoted word, so a run may open or close at its edges. Runs inside its label
  // belong to the label alone.
  const plain = masked
  for (const [open, start, close] of links)
    masked = `${masked.slice(0, open)}"${labelRuns(masked.slice(open + 1, start))}aa${masked.slice(start + 2, close)}"${masked.slice(close + 1)}`
  return { visible, masked, plain }
}

const cjk = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u
// A letter or digit of a script that separates its words with spaces.
const wordChar = (char: string) => /[\p{L}\p{Nd}]/u.test(char) && !cjk.test(char)

// Emphasis opens after a space, an opening bracket or quote, other punctuation or
// symbols beyond ASCII, or an emoji (two code units). Bold also opens inside
// unspaced CJK text; `x**2` stays literal.
// After other ASCII punctuation only a double run before a letter or digit opens
// (`**GET**/**POST**`), never after a closing bracket, so math, paths and regexes
// (`)*c`, `(a+b)**2`, `.*`, `/*`) stay literal.
function opens(before: string, char: string, size: number, next: string) {
  const code = before.charCodeAt(0)
  if (code < 0x80)
    return /[\s([{"'`*_~:;,]/.test(before) || (size > 1 && /[\p{P}\p{S}]/u.test(before) && !')]}'.includes(before) && /[\p{L}\p{Nd}]/u.test(next))
  return /[\s\p{P}\p{S}\uFE0F]/u.test(before) || (code >= 0xD800 && code <= 0xDFFF) || (char === '*' && cjk.test(before))
}

// The `[` of the first image whose alt text is still open, else -1.
function openImage(masked: string) {
  const open: number[] = []
  for (let at = 0; at < masked.length; at++) {
    if (masked[at] === '[')
      open.push(at)
    else if (masked[at] === ']')
      open.pop()
  }

  return open.find(at => masked[at - 1] === '!') ?? -1
}

// The `[` of the link whose destination is still streaming, else the last one.
function lastBracket(masked: string) {
  const pending = masked.lastIndexOf('](')
  if (pending >= 0 && destinationOpen(masked.slice(pending + 2))) {
    for (let at = pending - 1, depth = 0; at >= 0; at--) {
      if (masked[at] === ']')
        depth++
      else if (masked[at] === '[' && !depth--)
        return at
    }
  }

  return masked.lastIndexOf('[')
}

const quote = /^(?: {0,3}>[ \t]?)+/

// A quote marker alone, or followed by a lone marker, waits for the quoted text.
function lonelyLine(text: string) {
  const bare = text.replace(quote, '')
  return lonelyMarker.test(text) || (bare !== text && (!bare.trim() || lonelyMarker.test(bare) || taskBox.test(bare)))
}

// A destination is still streaming until a `)` closes it; balanced pairs belong to it.
function destinationOpen(destination: string) {
  let depth = 0
  for (const char of destination) {
    if (char === '(')
      depth++
    else if (char === ')' && !depth--)
      return false
  }

  return true
}

// Only the unfinished tail is provisional. Always parse the original source at rest.
export function streamingText(source: string) {
  const end = source.lastIndexOf('\n') + 1
  const line = source.slice(end)
  const table = pendingTable(source, end, line)
  const lonely = lonelyLine(line) || taskBox.test(line)
  if ((table < 0 && !lonely && !/[`*[~_!]/.test(line)) || line.length > 4096)
    return source
  const fence = openFence(source.slice(0, end))
  if (fence) {
    // A closing fence split across chunks would add a line of backticks to the code.
    const partial = line.replace(containerPrefix, '').trim()
    const closing = partial && [...partial].every(char => char === fence[0]) && partial.length < fence.length
    return closing ? source.slice(0, end) : source
  }

  if (/^\s*(?:`{3,}|~{3,})/.test(line.replace(containerPrefix, '')))
    return source
  if (table >= 0)
    return source.slice(0, table)
  if (lonely)
    return source.slice(0, end)
  if ((/^(?: {4}|\t)/.test(line) && indentedCode(source, end)) || /\\[\\`*_~[\]()!]/.test(line))
    return source

  let { visible, masked, plain } = maskLine(line)
  const keep = (start: number, ...parts: [number, number][]) => {
    const cut = (text: string) => text.slice(0, start) + parts.map(([from, to]) => text.slice(from, to)).join('')
    visible = cut(visible)
    masked = cut(masked)
    plain = cut(plain)
  }

  // A list or quote marker never opens emphasis.
  const marker = /^ {0,3}(?:>[ \t]?|(?:[-*+]|\d+[.)])[ \t]+)*/.exec(masked)![0].length
  // The brackets of a complete link never hold the line.
  const bracket = lastBracket(masked)
  const image = plain[bracket - 1] === '!'
  // A complete link inside alt text is part of that text; elsewhere it starts a
  // new bracketed text.
  const scan = image ? masked : plain
  const label = scan.indexOf('](', bracket)
  // An image waits for its destination: its alt text is never body text.
  const alt = openImage(masked)
  if (alt >= marker) {
    keep(alt - 1)
  }
  else if (bracket >= marker && plain[bracket + 1] !== '^' && (bracket === 0 || !wordChar(plain[bracket - 1]!)) && (label < 0 || destinationOpen(plain.slice(label + 2)))) {
    // Show a link label once `](` proves it is one. Until then hold the bracketed
    // text, so a citation or task box never loses its brackets for a frame.
    // A label after a closing run waits too: without the bracket it could join
    // that run (`` `a`[`b` ``) or stop it from closing (`**Source:**[docs`).
    const start = bracket - Number(image)
    const before = visible[start - 1] ?? ' '
    let run = start - 1
    while (visible[run] === before)
      run--
    const closer = '*_~'.includes(before) && run >= marker && !/\s/.test(visible[run]!)
    const joins = closer || ('`*_~'.includes(before) && visible[bracket + 1] === before)
    if (label >= 0 && !image && !joins) {
      keep(start, [bracket + 1, label])
      // The label is complete once `](` arrives.
      masked = masked.slice(0, start) + labelRuns(masked.slice(start))
    }
    else if (label >= 0 || !scan.slice(bracket).includes(']') || scan.endsWith(']')) {
      keep(start)
    }
  }

  // A lone `!` may be the start of an image.
  if (masked.endsWith('!') && (masked.length === 1 || !wordChar(masked.at(-2)!)))
    keep(masked.length - 1)

  // Close every open emphasis in reverse order, so nested italics stay inside bold.
  // A closing run uses up the nearest openers of its character, as Markdown does.
  // A run at the very end that opens nothing yet, or begins a longer closer, waits.
  const open: {
    index: number
    end: number
    char: string
    size: number
  }[] = []
  let strip = -1
  for (let index = marker; index < masked.length;) {
    const char = masked[index]!
    if (char !== '*' && char !== '_' && char !== '~') {
      index++
      continue
    }

    let after = index
    while (masked[after] === char)
      after++
    const size = after - index
    const before = index === marker ? ' ' : masked[index - 1] ?? ' '
    const next = masked[after]
    const closes = !/\s/.test(before)
    const nearest = open.findLastIndex(item => item.char === char)
    if (char === '~' && size !== 2) {
      if (next === undefined && (!closes || nearest >= 0 || !wordChar(before)))
        strip = index
    }
    else if (closes && nearest >= 0) {
      if (next === undefined && open[nearest]!.size > size) {
        strip = index
      }
      else {
        for (let left = size; left > 0;) {
          const at = open.findLastIndex(item => item.char === char)
          if (at < 0)
            break
          open.length = at + 1
          const used = Math.min(open[at]!.size, left)
          open[at]!.size -= used
          left -= used
          if (!open[at]!.size)
            open.pop()
        }
      }
    }
    else if (next !== undefined && !/\s/.test(next) && opens(before, char, size, next)) {
      open.push({
        index,
        end: after,
        char,
        size,
      })
    }
    else if (next === undefined && (!closes || !wordChar(before))) {
      strip = index
    }

    index = after
  }

  if (strip >= 0)
    keep(strip)
  // An opener with nothing after it yet waits for its text.
  while (open.length && open.at(-1)!.end >= visible.trimEnd().length)
    keep(open.pop()!.index)
  if (open.length)
    visible = visible.trimEnd() + open.reverse().map(item => item.char.repeat(item.size)).join('')

  // Hiding a bracket or delimiter can leave only a list marker behind.
  return source.slice(0, end) + (lonelyLine(visible) || taskBox.test(visible) ? '' : visible)
}
