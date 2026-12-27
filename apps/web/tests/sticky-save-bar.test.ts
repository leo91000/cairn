import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { effectScope, nextTick } from 'vue'
import { editorFocusScroll, useStickySaveBar } from '../src/sticky-save-bar'

afterEach(() => vi.unstubAllGlobals())

it('scrolls only enough to clear the save bar or the top of the editor', () => {
  expect(editorFocusScroll(200, 245, 8, 262)).toBe(0)
  expect(editorFocusScroll(248, 308, 8, 262)).toBe(46)
  expect(editorFocusScroll(-20, 45, 8, 262)).toBe(-28)
})

it('reveals the start of a field taller than the available editing space', () => {
  expect(editorFocusScroll(120, 420, 8, 262)).toBe(112)
  expect(editorFocusScroll(8, 320, 8, 262)).toBe(0)
  // Typing at its end keeps the place it was scrolled to.
  expect(editorFocusScroll(-200, 300, 8, 262)).toBe(0)
})

it('reveals existing focus when the scroll pane resizes and removes the viewport listener on unmount', async () => {
  class Field {
    getClientRects = () => [{}]
    getBoundingClientRect = () => ({ top: 437, bottom: 479 })
  }

  const field = new Field()
  const viewport = new EventTarget()
  let paneBottom = 920
  let footerTop = 843
  const scroller = Object.assign(new EventTarget(), {
    contains: (element: unknown) => element === field,
    getBoundingClientRect: () => ({ top: 0, bottom: paneBottom }),
    scrollTop: 0,
    style: { setProperty: vi.fn(), removeProperty: vi.fn() },
  })
  const bar = {
    closest: () => scroller,
    contains: () => false,
    getBoundingClientRect: () => ({ top: footerTop }),
    offsetHeight: 77,
  }
  const observe = vi.fn()
  const disconnect = vi.fn()
  const observed = Promise.withResolvers<ResizeObserverCallback>()
  vi.stubGlobal('ResizeObserver', class {
    constructor(resize: ResizeObserverCallback) {
      observed.resolve(resize)
    }

    observe = observe
    disconnect = disconnect
  })

  const frame = vi.fn<(reveal: () => void) => number>(() => 1)

  function runFrame() {
    expect(frame).toHaveBeenCalledOnce()
    const [reveal] = frame.mock.lastCall!
    frame.mockClear()
    reveal()
  }

  vi.stubGlobal('requestAnimationFrame', frame)
  vi.stubGlobal('cancelAnimationFrame', vi.fn())
  vi.stubGlobal('document', { activeElement: field })
  vi.stubGlobal('HTMLElement', Field)
  vi.stubGlobal('window', viewport)

  const scope = effectScope()
  const saveBar = scope.run(useStickySaveBar)!
  try {
    saveBar.value = bar as unknown as HTMLElement
    await nextTick()
    expect(observe).toHaveBeenCalledWith(bar)
    expect(observe).toHaveBeenCalledWith(scroller)

    const resize = await observed.promise
    resize([], {} as ResizeObserver)
    runFrame()
    expect(scroller.scrollTop).toBe(0)

    paneBottom = 500
    footerTop = 423
    resize([], {} as ResizeObserver)
    runFrame()
    expect(scroller.scrollTop).toBe(64)

    scroller.scrollTop = 0
    const pointer = (type: string) => Object.assign(new Event(type), { pointerId: 7 })
    scroller.dispatchEvent(pointer('pointerdown'))
    scroller.dispatchEvent(new Event('focusin'))
    runFrame()
    expect(scroller.scrollTop).toBe(0)

    resize([], {} as ResizeObserver)
    runFrame()
    expect(scroller.scrollTop).toBe(0)

    viewport.dispatchEvent(pointer('pointerup'))
    scroller.dispatchEvent(new Event('focusin'))
    runFrame()
    expect(scroller.scrollTop).toBe(64)

    scroller.scrollTop = 0
    scroller.dispatchEvent(pointer('pointerdown'))
    viewport.dispatchEvent(pointer('pointercancel'))
    scroller.dispatchEvent(new Event('focusin'))
    runFrame()
    expect(scroller.scrollTop).toBe(64)

    viewport.dispatchEvent(new Event('resize'))
    expect(frame).toHaveBeenCalledOnce()
  }
  finally {
    scope.stop()
  }

  expect(disconnect).toHaveBeenCalledOnce()
  frame.mockClear()
  viewport.dispatchEvent(new Event('resize'))
  expect(frame).not.toHaveBeenCalled()
})
