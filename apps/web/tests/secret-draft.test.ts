import { expect, it, vi } from 'vitest'
import { watch } from 'vue'
import examples from '../../../tests/fixtures/sensitive-text.json'
import { secretDraft } from '../src/secret-draft'
import { redactSecrets } from '../src/sensitive-text'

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
