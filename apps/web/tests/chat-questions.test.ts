import type { QuestionField } from '../../../packages/contracts/generated/typescript/QuestionField'
import { expect, it } from 'vitest'

it('validates a text-only alternative and never counts a comment as a missing choice', async () => {
  const { validQuestionAnswer } = await import('../../../packages/contracts/chats')
  const field: QuestionField = {
    id: 'q',
    title: 'Pick two',
    secret: false,
    mode: 'multiple',
    minChoices: 2,
    maxChoices: 2,
    options: [
      {
        id: 'a',
        label: 'A',
        description: '',
        recommended: false,
      },
      {
        id: 'b',
        label: 'B',
        description: '',
        recommended: false,
      },
      {
        id: 'c',
        label: 'C',
        description: '',
        recommended: false,
      },
    ],
  }
  expect(validQuestionAnswer(field, { selected: [], comment: 'Another idea' })).toBe(true)
  expect(validQuestionAnswer(field, { selected: ['a'], comment: 'Another idea' })).toBe(false)
  expect(validQuestionAnswer(field, { selected: ['a', 'b'], comment: '' })).toBe(true)
  expect(validQuestionAnswer(field, { selected: ['a', 'b', 'c'], comment: '' })).toBe(false)
  expect(validQuestionAnswer(field, { selected: ['a', 'a'], comment: '' })).toBe(false)
  expect(validQuestionAnswer(field, { selected: ['a', 'unknown'], comment: '' })).toBe(false)
  expect(validQuestionAnswer(field, { selected: [], comment: '  ' })).toBe(false)
})
