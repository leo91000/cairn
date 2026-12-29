import patterns from '../../../packages/contracts/generated/sensitive-patterns.json'

const detector = new RegExp(Object.values(patterns).join('|'), 'gi')
export const hiddenMarkers = /⟦hidden \d+⟧/g

export function redactSecrets(text: string, replace: (value: string) => string = () => '⟦hidden⟧') {
  if (!text.includes('⟦hidden '))
    return text.replace(detector, replace)

  // An unquoted assignment can end at the space inside a numbered marker.
  // Include the complete marker so an outer detection can own the fresh paste.
  const markers = text.matchAll(hiddenMarkers)
  let marker = markers.next().value
  let result = ''
  let end = 0
  for (const match of text.matchAll(detector)) {
    result += text.slice(end, match.index)
    end = match.index + match[0].length
    while (marker && marker.index < end) {
      end = Math.max(end, marker.index + marker[0].length)
      marker = markers.next().value
    }

    result += replace(text.slice(match.index, end))
  }

  return result + text.slice(end)
}
