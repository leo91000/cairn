import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { paletteRunsHighlightedCommand, paletteShortcutAllowed } from '../src/command-palette-keys'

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

it('lets the palette shortcut toggle itself and blocks it while a discard dialog is open', () => {
  const palette = { getClientRects: () => [{}] } as unknown as HTMLDialogElement
  const discard = { getClientRects: () => [{}] } as unknown as HTMLDialogElement
  const hidden = { getClientRects: () => [] } as unknown as HTMLDialogElement
  const document = { querySelectorAll: vi.fn() } as unknown as Document
  const query = vi.mocked(document.querySelectorAll)

  query.mockReturnValue([palette, hidden] as unknown as NodeListOf<Element>)
  expect(paletteShortcutAllowed(document, palette)).toBe(true)
  query.mockReturnValue([discard] as unknown as NodeListOf<Element>)
  expect(paletteShortcutAllowed(document, null)).toBe(false)
  expect(query).toHaveBeenCalledWith('dialog[open], [role="dialog"][aria-modal="true"]')
})
