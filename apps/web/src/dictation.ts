import { redactSecrets } from './sensitive-text'
import { mentionAt } from './skill-mentions'

/** A right-biased insertion point. Never replace text typed while listening. */
export function moveInsertion(before: string, after: string, at: number) {
  let prefix = 0
  while (prefix < before.length && before[prefix] === after[prefix])
    prefix++
  if (at < prefix)
    return at

  let suffix = 0
  while (suffix < before.length - prefix && suffix < after.length - prefix && before[before.length - 1 - suffix] === after[after.length - 1 - suffix])
    suffix++
  return characterBoundary(after, Math.max(after.length - suffix, at + after.length - before.length))
}

// Textarea offsets are UTF-16. Two different emoji can share the last code
// unit, but the transcript must never split the new surrogate pair.
function characterBoundary(text: string, at: number) {
  return at > 0 && (text.codePointAt(at - 1) ?? 0) > 0xFFFF ? at + 1 : at
}

export function insertSpeech(draft: string, at: number, speech: string) {
  // A completion can share both a prefix and a suffix with the old query.
  // The rebased caret then falls inside the completed skill token.
  const insertion = mentionAt(draft, at)?.end ?? characterBoundary(draft, at)
  const left = draft.slice(0, insertion)
  const right = draft.slice(insertion)
  const start = left && !/[\s'’([{]$/u.test(left) && !/^[.,…)]/u.test(speech) ? ' ' : ''
  const end = right && !/^[\s.,…)\]}]/u.test(right) && !/['’]$/u.test(speech) ? ' ' : ''
  const text = left + start + speech + end
  return { draft: text + right, caret: text.length }
}

function folded(word: string) {
  return word.normalize().replaceAll('’', '\'').toLocaleLowerCase('fr')
}

/** One pass over literal aliases. A correction cannot trigger another correction. */
export function correctFrench(original: string, vocabulary: string) {
  const entries = new Map<string, string>()
  for (const line of vocabulary.split('\n')) {
    if (!line.trim())
      continue
    const [alias, term, ...extra] = line.split('=').map(part => part.trim())
    if (line.includes('⟦hidden') || [line, alias, term].some(value => value && redactSecrets(value) !== value))
      throw new Error('Remove possible secrets before saving the vocabulary.')
    const key = folded(alias)
    if (!key || !term || extra.length || entries.has(key) || key.length > 80 || term.length > 80 || entries.size >= 64)
      throw new Error('Use up to 64 distinct alias=term lines with 1–80 characters on each side.')
    entries.set(key, term)
  }

  const safe = redactSecrets(original)
  if (!entries.size || safe.includes('⟦hidden'))
    return safe
  const aliases = [...entries.keys()].sort((a, b) => b.length - a.length).map(alias => alias.replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replaceAll('\'', '[\'’]'))
  const boundary = '[\\p{L}\\p{M}\\p{N}_]'
  const pattern = new RegExp(`(?<!${boundary})(?:${aliases.join('|')})(?!${boundary})`, 'giu')
  return redactSecrets(safe.normalize().replace(pattern, match => entries.get(folded(match)) ?? match))
}

interface Recognizer {
  lang: string
  processLocally: boolean
  continuous: boolean
  start: () => void
  stop: () => void
  abort: () => void
  onresult: (event: { results: ArrayLike<{ 0: { transcript: string }, isFinal: boolean }> }) => void
  onerror: () => void
  onend: () => void
  onstart: () => void
}

interface SpeechApi {
  new (): Recognizer
  available: (options: { langs: string[], processLocally: true }) => Promise<string>
}

export async function localFrench(browser = window as Window & { SpeechRecognition?: SpeechApi, webkitSpeechRecognition?: SpeechApi }) {
  const Engine = browser.SpeechRecognition ?? browser.webkitSpeechRecognition
  if (Engine?.available && 'processLocally' in Engine.prototype
    && await Engine.available({ langs: ['fr-FR'], processLocally: true }) === 'available') {
    return Engine
  }
}

export interface Capture {
  signal: AbortSignal
  listening: (stop: () => void) => void
}

export async function listenLocally({ signal, listening }: Capture) {
  const Engine = await localFrench()
  signal.throwIfAborted()
  if (!Engine)
    throw new Error('On-device French recognition requires an installed fr-FR language pack.')
  const speech = new Engine()
  speech.processLocally = true
  if (!speech.processLocally)
    throw new Error('On-device speech recognition is unavailable.')
  speech.lang = 'fr-FR'
  speech.continuous = true

  return new Promise<string>((resolve, reject) => {
    let text = ''
    const abort = () => {
      reject(signal.reason)
      speech.abort()
    }

    signal.addEventListener('abort', abort, { once: true })
    speech.onstart = () => listening(() => speech.stop())
    speech.onresult = ({ results }) => {
      text = Array.from(results).filter(result => result.isFinal).map(result => result[0].transcript.trim()).join(' ')
    }

    speech.onerror = () => reject(new Error('Local recognition failed. Check microphone access and the installed French language pack.'))
    speech.onend = () => {
      signal.removeEventListener('abort', abort)
      resolve(text)
    }

    speech.start()
  })
}

export function encodeAudio(samples: Float32Array) {
  const pcm = new DataView(new ArrayBuffer(samples.length * 2))
  for (const [index, sample] of samples.entries())
    pcm.setInt16(index * 2, Math.max(-32768, Math.min(32767, Math.round(sample * 32768))), true)

  const bytes = new Uint8Array(pcm.buffer)
  let encoded = ''
  for (let i = 0; i < bytes.length; i += 8192)
    encoded += String.fromCharCode(...bytes.subarray(i, i + 8192))
  return btoa(encoded)
}
