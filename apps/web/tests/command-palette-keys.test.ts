import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { matchedText, paletteRunsHighlightedCommand, paletteStartsTask } from '../src/command-palette-keys'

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

it('gives the typed words as a task with Ctrl or Command and Enter only', () => {
  const press = (init: object) => ({
    key: 'Enter',
    target: null,
    isComposing: false,
    metaKey: false,
    ctrlKey: false,
    ...init,
  }) as unknown as KeyboardEvent

  expect(paletteStartsTask(press({ ctrlKey: true }))).toBe(true)
  expect(paletteStartsTask(press({ metaKey: true }))).toBe(true)
  expect(paletteStartsTask(press({}))).toBe(false)
  expect(paletteStartsTask(press({ ctrlKey: true, isComposing: true }))).toBe(false)
  expect(paletteRunsHighlightedCommand(press({ ctrlKey: true }))).toBe(false)
})

it('cuts a label where the search matches, whatever the case', () => {
  expect(matchedText('Rebuild the Settings page', ' sett ')).toEqual([
    { text: 'Rebuild the ', match: false },
    { text: 'Sett', match: true },
    { text: 'ings page', match: false },
  ])
  expect(matchedText('Rules', 'agents')).toEqual([{ text: 'Rules', match: false }])
  expect(matchedText('Rules', '')).toEqual([{ text: 'Rules', match: false }])
  // Lowercasing this letter adds a character, so positions no longer line up.
  expect(matchedText('İzmir plan', 'plan')).toEqual([{ text: 'İzmir plan', match: false }])
})
