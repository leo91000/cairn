// Only the unfinished tail is provisional. Always parse the original source at rest.
export function streamingText(source: string) {
  const end = source.lastIndexOf('\n') + 1
  const line = source.slice(end)
  if (!/[`*[|~]/.test(line) || line.length > 4096)
    return source

  let fence = ''
  for (const part of source.slice(0, end).split('\n')) {
    const marker = /^ {0,3}(`{3,}|~{3,})/.exec(part)?.[1]
    if (!marker)
      continue
    if (!fence)
      fence = marker
    else if (marker.startsWith(fence) && part.trim() === marker)
      fence = ''
  }

  if (fence || /^ {0,3}(?:`{3,}|~{3,})/.test(line))
    return source

  if (/^(?: {4}|\t)/.test(line) || line.includes('\\'))
    return source
  if (line.includes('`')) {
    if ((line.match(/`/g)?.length ?? 0) % 2 === 0 || line.includes('``'))
      return source
    return line.endsWith('`') ? source.slice(0, -1) : `${source}\``
  }

  let visible = line
  const bracket = line.lastIndexOf('[')
  if (bracket >= 0 && (bracket === 0 || /[!\s]/.test(line[bracket - 1]!)) && !line.slice(bracket).includes(')') && line[bracket - 1] !== '\\') {
    const tail = line.slice(bracket + 1)
    if (!tail.includes(']') || /\](?:\([^)]*)?$/.test(tail))
      visible = line.slice(0, bracket - Number(line[bracket - 1] === '!')) + tail.split(']')[0]
  }

  for (const marker of ['**', '~~', '*']) {
    const start = visible.lastIndexOf(marker)
    if (start < 0 || visible.split(marker).length % 2 !== 0 || (start > 0 && !/\s/.test(visible[start - 1]!)))
      continue
    const body = visible.slice(start + marker.length)
    if (!body) {
      visible = visible.slice(0, start)
    }
    else if (!/^\s/.test(body)) {
      if (marker.length === 2 && visible.endsWith(marker[0]!))
        visible = visible.slice(0, -1)
      visible = visible.trimEnd() + marker
    }

    break
  }

  return source.slice(0, end) + visible
}
