import { expect, it, vi } from 'vitest'
import { watch } from 'vue'
import examples from '../../../tests/fixtures/sensitive-text.json'
import { secretDraft } from '../src/secret-draft'
import { redactPaste, redactSecrets } from '../src/sensitive-text'

it.each(examples)('recognizes the shared sensitive text corpus, case %#', ({ text, matches }) => {
  const values: string[] = []
  const redacted = redactSecrets(text, (value) => {
    values.push(value)
    return '⟦hidden⟧'
  })
  expect(values).toEqual(matches)
  expect(redactSecrets(redacted)).toBe(redacted)
})

const token = 'ghp_0123456789abcdefghij'
const key = 'sk-proj-0123456789abcdefghij'

it('sanitizes before synchronous persistence and only includes explicit false positives once', () => {
  const detected = vi.fn()
  const privacy = secretDraft(detected)
  const { draft, detections } = privacy
  const persisted: string[] = []
  watch(draft, text => persisted.push(text), { flush: 'sync' })
  draft.value = `before ${token}\nmiddle ${key}`
  draft.value += `\n${token} after`
  expect(persisted).toEqual([
    'before ⟦hidden 1⟧\nmiddle ⟦hidden 2⟧',
    'before ⟦hidden 1⟧\nmiddle ⟦hidden 2⟧\n⟦hidden 3⟧ after',
  ])
  expect(detected.mock.calls).toEqual([[2], [1]])
  expect(detections.value).toHaveLength(3)
  detections.value[1]!.include = true
  expect(privacy.prepare(draft.value, () => false)).toBeUndefined()
  expect(privacy.prepare(draft.value, () => true)).toEqual({ text: draft.value })
  detections.value[1]!.include = true
  expect(privacy.prepare(draft.value, count => count === 1)).toEqual({
    text: `before ⟦hidden 1⟧\nmiddle ${key}\n⟦hidden 3⟧ after`,
    allowSensitiveText: true,
  })
  expect(privacy.prepare(draft.value, () => true)).toEqual({ text: draft.value })
  expect(privacy.prepare(token, () => true)).toBeUndefined()
  expect(persisted).toHaveLength(2)
})

it('forgets ambiguous and deleted markers, and all values on navigation', () => {
  const privacy = secretDraft(vi.fn())
  const { draft, detections } = privacy
  draft.value = `⟦hidden 1⟧ ${token}`
  expect(draft.value).toBe('⟦hidden 1⟧ ⟦hidden 2⟧')
  draft.value += ' ⟦hidden 2⟧'
  expect(detections.value).toEqual([])
  draft.value = key
  const previous = draft.value
  draft.value = ''
  draft.value = previous
  expect(detections.value).toEqual([])
  draft.value = key
  detections.value[0]!.include = true
  draft.value += ' more'
  expect(detections.value[0]!.include).toBe(false)
  privacy.forget()
  expect(detections.value).toEqual([])
  expect(privacy.prepare(draft.value, () => true)).toEqual({ text: draft.value })
})

it('reviews manual and automatic replacements individually without persisting the originals', () => {
  const privacy = secretDraft(vi.fn())
  const { draft, detections } = privacy
  const written: string[] = []
  watch(draft, text => written.push(text), { flush: 'sync' })
  draft.value = `first ${token} after`
  privacy.hideNext.value = true
  privacy.insert('first ⟦hidden 1⟧ and ', 'manual value', ' after')
  expect(draft.value).toBe('first ⟦hidden 1⟧ and ⟦hidden 2⟧ after')
  expect(privacy.prepare(draft.value, () => true)).toEqual({ text: draft.value })
  detections.value[1]!.include = true
  expect(privacy.prepare(draft.value, () => true)).toEqual({
    text: 'first ⟦hidden 1⟧ and manual value after',
    allowSensitiveText: true,
  })
  privacy.remove('⟦hidden 2⟧')
  expect(draft.value).toBe('first ⟦hidden 1⟧ and  after')
  expect(detections.value).toHaveLength(1)
  expect(written.join('')).not.toContain('manual value')
  expect(written.join('')).not.toContain(token)
})

it('forgets identical numbered markers when a different draft opens in the same editor', () => {
  const privacy = secretDraft(vi.fn())
  privacy.draft.value = token
  privacy.detections.value[0]!.include = true
  privacy.hideNext.value = true
  privacy.restore('⟦hidden 1⟧')
  expect(privacy.detections.value).toHaveLength(0)
  expect(privacy.hideNext.value).toBe(false)
  expect(privacy.prepare(privacy.draft.value, () => true)).toEqual({ text: '⟦hidden 1⟧' })
  privacy.remove('⟦hidden 1⟧')
  expect(privacy.draft.value).toBe('')
})

it('retains a manually hidden paste inside a detected assignment only for explicit review', () => {
  const privacy = secretDraft(vi.fn())
  privacy.hideNext.value = true
  privacy.insert('password="', 'example $&', '"')
  const redacted = privacy.draft.value
  expect(privacy.detections.value).toHaveLength(1)
  expect(privacy.prepare(redacted, () => true)).toEqual({ text: redacted })
  privacy.detections.value[0]!.include = true
  expect(privacy.prepare(redacted, () => true)).toEqual({
    text: 'password="example $&"',
    allowSensitiveText: true,
  })
})

it('matches clipboard tokens independently of neighboring words before persistence', () => {
  const detected = vi.fn()
  const privacy = secretDraft(detected)
  const written: string[] = []
  watch(privacy.draft, text => written.push(text), { flush: 'sync' })
  expect(privacy.insert('left', `${key} and ${token}`, 'right')).toBe(true)
  expect(written).toEqual(['left⟦hidden 1⟧ and ⟦hidden 2⟧right'])
  expect(detected.mock.calls).toEqual([[2]])
  privacy.detections.value[0]!.include = true
  expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`left${key} and ⟦hidden 2⟧right`)
  expect(privacy.insert('', 'Task-abcdefghijklmnop', '')).toBe(false)
})

it.each(['', 'first line\nnext '])('preserves pasted punctuation and an adjacent word, case %#', (prefix) => {
  const privacy = secretDraft(vi.fn())
  const text = `${prefix}${token}.`
  expect(redactPaste('left', text, 'right')).toBe(`left${prefix}⟦hidden⟧.right`)
  expect(privacy.insert('left', text, 'right')).toBe(true)
  expect(privacy.draft.value).toBe(`left${prefix}⟦hidden 1⟧.right`)
  privacy.detections.value[0]!.include = true
  expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`left${text}right`)
})

it.each([
  [`foo ${token}`, 'right'],
  [`two words\n${key} and ${token}.`, 'right. More words.'],
  [`a prefix: ${token}`, '.right here'],
])('manual hiding preserves the words after an embedded token, case %#', (text, after) => {
  const privacy = secretDraft(vi.fn())
  privacy.hideNext.value = true
  expect(privacy.insert('left', text, after)).toBe(true)
  expect(privacy.draft.value).toBe(`left⟦hidden 1⟧${after}`)
  expect(privacy.detections.value).toHaveLength(1)
  privacy.detections.value[0]!.include = true
  expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`left${text}${after}`)
})

it('checks surrounding assignments after the clipboard without expanding previous markers', () => {
  const privacy = secretDraft(vi.fn())
  privacy.draft.value = token
  expect(privacy.insert('password="⟦hidden 1⟧ ', `${key} and ${token}`, '" done')).toBe(true)
  expect(privacy.draft.value).toBe('⟦hidden 2⟧ done')
  expect(privacy.detections.value).toHaveLength(1)
  privacy.detections.value[0]!.include = true
  expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`password="⟦hidden 1⟧ ${key} and ${token}" done`)
  expect(privacy.insert('API_KEY=', 'synthetic-only-value', '')).toBe(true)
  expect(privacy.draft.value).toBe('⟦hidden 3⟧')
})

it.each([false, true])('keeps an unquoted assignment around a marker intact, manual hiding = %s', (manual) => {
  const privacy = secretDraft(vi.fn())
  privacy.hideNext.value = manual
  const value = manual ? 'unrecognized example' : token
  expect(privacy.insert('password=demo-', value, ' then')).toBe(true)
  expect(privacy.draft.value).toBe('⟦hidden 1⟧ then')
  expect(privacy.detections.value).toHaveLength(1)
  privacy.detections.value[0]!.include = true
  expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`password=demo-${value} then`)
  expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe('⟦hidden 1⟧ then')
})

it.each([
  ['password=', `${token}/SYNTHETIC_TAIL`],
  ['Bearer ', `prefix${token}/ENDING+PLACEHOLDER`],
  ['password=demo-', token],
])('masks the complete contextual value before storage, case %#', (prefix, value) => {
  const privacy = secretDraft(vi.fn())
  const written: string[] = []
  watch(privacy.draft, text => written.push(text), { flush: 'sync' })
  expect(privacy.insert(prefix, value, ' kept')).toBe(true)
  expect(written).toEqual(['⟦hidden 1⟧ kept'])
  expect(redactPaste(prefix, value, ' kept')).toBe('⟦hidden⟧ kept')
  privacy.detections.value[0]!.include = true
  expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`${prefix}${value} kept`)
})

it('keeps restored markers intact inside new matches without exposing any previous original', () => {
  const privacy = secretDraft(vi.fn())
  privacy.draft.value = token
  privacy.draft.value = `password=demo-${privacy.draft.value} kept`
  expect(privacy.draft.value).toBe('⟦hidden 2⟧ kept')
  privacy.detections.value[0]!.include = true
  expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe('password=demo-⟦hidden 1⟧ kept')
})

for (const manual of [false, true]) {
  const standalonePastes = ['API_KEY=synthetic-fixture', 'Bearer synthetic-fixture', '-----BEGIN PRIVATE KEY-----\nsynthetic']

  it.each(standalonePastes)(`keeps reverse-order pastes independent, manual = ${manual}, case %#`, (text) => {
    const privacy = secretDraft(vi.fn())
    const written: string[] = []
    watch(privacy.draft, value => written.push(value), { flush: 'sync' })
    expect(privacy.insert('left', token, ' next')).toBe(true)
    const after = privacy.draft.value.slice('left'.length)
    expect(redactPaste('left', text, after)).toBe('left⟦hidden⟧⟦hidden 1⟧ next')
    privacy.hideNext.value = manual
    expect(privacy.insert('left', text, after)).toBe(true)
    expect(written).toEqual(['left⟦hidden 1⟧ next', 'left⟦hidden 2⟧⟦hidden 1⟧ next'])
    expect(privacy.detections.value.map(entry => entry.marker)).toEqual(['⟦hidden 2⟧', '⟦hidden 1⟧'])
    privacy.detections.value[1]!.include = true
    expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`left⟦hidden 2⟧${token} next`)
    privacy.detections.value[0]!.include = true
    expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`left${text}⟦hidden 1⟧ next`)
  })

  it.each(standalonePastes)(`keeps the existing suffix after a standalone paste, manual = ${manual}, case %#`, (text) => {
    const privacy = secretDraft(vi.fn())
    privacy.hideNext.value = manual
    expect(privacy.insert('left', `two words\n${text}`, 'right')).toBe(true)
    expect(privacy.draft.value).toBe(manual ? 'left⟦hidden 1⟧right' : 'lefttwo words\n⟦hidden 1⟧right')
  })

  it.each([
    ['password=', token, '/synthetic-tail'],
    ['Bearer ', token, '/synthetic-tail'],
    ['', '-----BEGIN PRIVATE KEY-----\nexample', '\nexample\n-----END PRIVATE KEY-----'],
  ])(`keeps genuine enclosing matches, manual = ${manual}, case %#`, (before, text, after) => {
    const privacy = secretDraft(vi.fn())
    privacy.hideNext.value = manual
    expect(privacy.insert(before, text, `${after} next`)).toBe(true)
    expect(privacy.draft.value).toBe('⟦hidden 1⟧ next')
    privacy.detections.value[0]!.include = true
    expect(privacy.prepare(privacy.draft.value, () => true)?.text).toBe(`${before}${text}${after} next`)
  })
}

it.each([false, true])('keeps the caret before the rest of the draft across both masking passes, manual = %s', (manual) => {
  const privacy = secretDraft(vi.fn())
  privacy.hideNext.value = manual
  const text = manual ? 'small' : token
  const before = 'password="'
  const caret = { offset: before.length + text.length }
  privacy.insert(before, text, '" then follow-up', caret)
  expect(privacy.draft.value.slice(caret.offset)).toBe(' then follow-up')
  const first = privacy.draft.value.slice(0, caret.offset)
  privacy.insert(first, key, privacy.draft.value.slice(caret.offset))
  expect(privacy.draft.value).toMatch(/^⟦hidden \d+⟧⟦hidden \d+⟧ then follow-up$/)
})
