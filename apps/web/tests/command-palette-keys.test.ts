import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { paletteRunsHighlightedCommand } from '../src/command-palette-keys'

afterEach(() => vi.unstubAllGlobals())

it('only runs the highlighted command when Enter has no focused button or link to activate', () => {
  class Target {
    closest = vi.fn()
  }

  vi.stubGlobal('Element', Target)
  const search = new Target()
  const button = new Target()
  const linkChild = new Target()
  button.closest.mockReturnValue(button)
  linkChild.closest.mockReturnValue(new Target())
  const enter = (target: Target, isComposing = false) => ({ key: 'Enter', target, isComposing }) as unknown as KeyboardEvent

  expect(paletteRunsHighlightedCommand(enter(search))).toBe(true)
  expect(paletteRunsHighlightedCommand(enter(button))).toBe(false)
  expect(button.closest).toHaveBeenCalledWith('button, a[href]')
  expect(paletteRunsHighlightedCommand(enter(linkChild))).toBe(false)
  expect(paletteRunsHighlightedCommand(enter(search, true))).toBe(false)
})
