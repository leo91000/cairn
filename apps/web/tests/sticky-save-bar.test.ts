import { expect, it } from 'vitest'
import { editorFocusScroll } from '../src/sticky-save-bar'

it('scrolls only enough to clear the save bar or the top of the editor', () => {
  expect(editorFocusScroll(200, 245, 8, 262)).toBe(0)
  expect(editorFocusScroll(248, 308, 8, 262)).toBe(46)
  expect(editorFocusScroll(-20, 45, 8, 262)).toBe(-28)
})

it('reveals the start of a field taller than the available editing space', () => {
  expect(editorFocusScroll(120, 420, 8, 262)).toBe(112)
  expect(editorFocusScroll(8, 320, 8, 262)).toBe(0)
})
