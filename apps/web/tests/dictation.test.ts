import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import {
  correctFrench,
  encodeAudio,
  insertSpeech,
  listenLocally,
  localFrench,
  moveInsertion,
} from '../src/dictation'
import { insertSkill, mentionAt } from '../src/skill-mentions'

afterEach(() => vi.unstubAllGlobals())

it('refuses recognized secrets anywhere in a vocabulary entry', () => {
  const token = 'sk-proj-0123456789abcdefghij'
  for (const entry of [`test=${token}`, `${token}=test`, 'password=synthetic-fixture', 'carne=X⟦hidden⟧']) {
    expect(() => correctFrench('', entry)).toThrow('Remove possible secrets')
  }
})

it('protects the raw transcript and any new detection created by the vocabulary', () => {
  expect(correctFrench('Bearer FictitiousValue123==', 'bearer=porteur')).toBe('⟦hidden⟧')
  expect(correctFrench('porteur FictitiousValue123==', 'porteur=Bearer')).toBe('⟦hidden⟧')
  expect(correctFrench('⟦hidden⟧', 'hidden=visible')).toBe('⟦hidden⟧')
})

it('corrects names and French apostrophes in one literal pass, without changing unrelated words', () => {
  const vocabulary = 'a c p=ACP\ncarne=Cairn\nCairn=Cairn CLI\nl\'appli=l’application\nC++=C++20'
  expect(correctFrench('L\'appli n\'a pas démarré. L’APPLI, A C P, CARNE, carnet, C++.', vocabulary))
    .toBe('l’application n\'a pas démarré. l’application, ACP, Cairn, carnet, C++20.')
  expect(correctFrench('accès ACP, écran, Éric, décarne et carnée', vocabulary))
    .toBe('accès ACP, écran, Éric, décarne et carnée')
  expect(correctFrench('a b et a bc', 'a=A\na b=AB')).toBe('AB et A bc')
  expect(correctFrench('écran', 'écran=$&')).toBe('$&')
  expect(() => correctFrench('', 'broken')).toThrow()
  expect(() => correctFrench('', 'nom=nom\nNOM=autre')).toThrow()
})

it('preserves all draft edits around a moving insertion point, including mention completion', () => {
  const first = moveInsertion('Use $fo here', 'Use $format here', 7)
  const second = moveInsertion('Use $format here', 'Please use $format here', first)
  const final = moveInsertion('Please use $format here', 'Please use $format here!', second)
  expect(insertSpeech('Please use $format here!', final, 'Cairn')).toEqual({ draft: 'Please use $format Cairn here!', caret: 24 })
  expect(insertSpeech('L’.', 2, 'application').draft).toBe('L’application.')
  expect(moveInsertion('before or after', 'before after', 9)).toBe(7)
})

it('keeps the transcript outside a surrogate pair shared by two emoji', () => {
  const draft = '🤥 suite'
  const at = moveInsertion('🔥 suite', draft, 0)
  expect(at).toBe(2)
  expect(insertSpeech(draft, at, 'Cairn').draft).toBe('🤥 Cairn suite')
  expect(insertSpeech(draft, 1, 'Cairn').draft).toBe('🤥 Cairn suite')
})

it.each(['Use $for here', 'Use $fmt here'])('keeps the whole skill when completing %s around the dictation caret', (draft) => {
  const caret = 7
  const { text } = insertSkill(draft, mentionAt(draft, caret)!, 'format')
  const at = moveInsertion(draft, text, caret)
  expect(insertSpeech(text, at, 'Cairn')).toEqual({ draft: 'Use $format Cairn here', caret: 17 })
})

it('encodes signed 16-bit little-endian PCM with clipping', () => {
  expect([...atob(encodeAudio(new Float32Array([-2, 0, 0.5, 1])))].map(c => c.charCodeAt(0)))
    .toEqual([0, 128, 0, 0, 0, 64, 255, 127])
})

it('refuses browser recognition without both a local-only switch and an installed French model', async () => {
  const start = vi.fn()

  class Engine {
    static available = vi.fn().mockResolvedValue('downloadable')
    start = start
  }

  vi.stubGlobal('window', { webkitSpeechRecognition: Engine })
  expect(await localFrench()).toBeUndefined()
  Object.defineProperty(Engine.prototype, 'processLocally', { value: false, writable: true })
  await expect(listenLocally({ signal: new AbortController().signal, listening: vi.fn() })).rejects.toThrow()
  expect(Engine.available).toHaveBeenCalledWith({ langs: ['fr-FR'], processLocally: true })
  expect(start).not.toHaveBeenCalled()
})

it('stops local recognition and rejects late results after cancellation', async () => {
  const controller = new AbortController()
  const abort = vi.fn()

  class Engine {
    static available = vi.fn().mockResolvedValue('available')
    lang = ''
    processLocally = false
    abort = abort
    onresult = (_: unknown) => {}
    onend = () => {}
    start() {
      expect(this.lang).toBe('fr-FR')
      expect(this.processLocally).toBe(true)
      controller.abort()
      this.onresult({ results: [{ isFinal: true, 0: { transcript: 'Too late' } }] })
      this.onend()
    }
  }

  Object.defineProperty(Engine.prototype, 'processLocally', { value: false, writable: true })
  vi.stubGlobal('window', { SpeechRecognition: Engine })
  await expect(listenLocally({ signal: controller.signal, listening: vi.fn() })).rejects.toThrow()
  expect(abort).toHaveBeenCalledOnce()
})
