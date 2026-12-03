import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { trackMenuAnchor } from '../src/menu-anchor'

afterEach(() => vi.unstubAllGlobals())

function fixture() {
  let frame: FrameRequestCallback | undefined
  let intersection: IntersectionObserverCallback | undefined
  const disconnect = vi.fn()
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
    frame = callback
    return 1
  })
  vi.stubGlobal('cancelAnimationFrame', () => {
    frame = undefined
  })
  vi.stubGlobal('IntersectionObserver', class {
    observe = vi.fn()
    disconnect = disconnect

    constructor(callback: IntersectionObserverCallback) {
      intersection = callback
    }
  })

  let bounds = {
    top: 306,
    bottom: 334,
    left: 250,
    right: 278,
    width: 28,
    height: 28,
  } as DOMRect
  const trigger = { isConnected: true, getBoundingClientRect: () => bounds }
  const move = vi.fn()
  const exit = vi.fn()
  const stop = trackMenuAnchor(trigger as unknown as HTMLElement, bounds, move, exit)

  return {
    trigger,
    move,
    exit,
    stop,
    disconnect,
    shift(top: number) {
      bounds = { ...bounds, top, bottom: top + bounds.height }
      return bounds
    },
    frame() {
      const callback = frame
      frame = undefined
      callback?.(0)
    },
    clip() {
      intersection?.([{ isIntersecting: false } as IntersectionObserverEntry], {} as IntersectionObserver)
    },
  }
}

it('repositions on a layout shift and cancels pending work when the menu closes', () => {
  const anchor = fixture()
  anchor.frame()
  expect(anchor.move).not.toHaveBeenCalled()

  const shifted = anchor.shift(396)
  anchor.frame()
  expect(anchor.move).toHaveBeenCalledExactlyOnceWith(shifted)

  anchor.stop()
  anchor.shift(440)
  anchor.frame()
  anchor.clip()
  expect(anchor.move).toHaveBeenCalledOnce()
  expect(anchor.exit).not.toHaveBeenCalled()
  expect(anchor.disconnect).toHaveBeenCalledOnce()
})

it.each(['clipped', 'detached'])('stops tracking when the trigger is %s', (reason) => {
  const anchor = fixture()
  if (reason === 'clipped') {
    anchor.clip()
  }
  else {
    anchor.trigger.isConnected = false
    anchor.frame()
  }

  anchor.shift(396)
  anchor.frame()
  expect(anchor.exit).toHaveBeenCalledOnce()
  expect(anchor.move).not.toHaveBeenCalled()
  expect(anchor.disconnect).toHaveBeenCalledOnce()
})
