/** Past this many comparisons, everything between the common start and end counts as changed. */
const LIMIT = 250_000

/** The lines of `after` that are not in `before`, as runs of a first line and a count. */
export function changedLines(before: string, after: string) {
  if (before === after)
    return []

  const old = before.split('\n')
  const lines = after.split('\n')
  let start = 0
  while (start < old.length && start < lines.length && old[start] === lines[start])
    start++
  let oldEnd = old.length
  let end = lines.length
  while (oldEnd > start && end > start && old[oldEnd - 1] === lines[end - 1]) {
    oldEnd--
    end--
  }

  const height = oldEnd - start
  const width = end - start
  const kept = new Set<number>()
  if (height && width && height * width <= LIMIT) {
    // Longest common lines, read back from the first one.
    const lengths = Array.from({ length: height + 1 }, () => new Uint16Array(width + 1))
    for (let row = height - 1; row >= 0; row--) {
      for (let column = width - 1; column >= 0; column--) {
        lengths[row]![column] = old[start + row] === lines[start + column]
          ? lengths[row + 1]![column + 1]! + 1
          : Math.max(lengths[row + 1]![column]!, lengths[row]![column + 1]!)
      }
    }

    let row = 0
    let column = 0
    while (row < height && column < width) {
      if (old[start + row] === lines[start + column]) {
        kept.add(start + column)
        row++
        column++
      }
      else if (lengths[row + 1]![column]! >= lengths[row]![column + 1]!) {
        row++
      }
      else {
        column++
      }
    }
  }

  const changed: Array<{ line: number, count: number }> = []
  for (let line = start; line < end; line++) {
    if (kept.has(line))
      continue
    const last = changed.at(-1)
    if (last && last.line + last.count === line)
      last.count++
    else
      changed.push({ line, count: 1 })
  }

  return changed
}
