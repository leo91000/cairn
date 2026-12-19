import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import { effectScope, ref } from 'vue'
import { CARET_FADE_MS, streamCaret } from '../src/stream-caret'

describe('the streaming caret', () => {
  beforeEach(() => vi.useFakeTimers())
  afterEach(() => vi.useRealTimers())

  function caretFor(initial: boolean, reduced = false) {
    const streaming = ref(initial)
    const scope = effectScope()
    const caret = scope.run(() => streamCaret(() => streaming.value, () => reduced))!
    return { streaming, caret, scope }
  }

  it('marks a reply while it streams and fades briefly once it is complete', () => {
    const { streaming, caret } = caretFor(true)
    expect(caret.value).toBe('live')

    streaming.value = false
    expect(caret.value).toBe('ending')
    vi.advanceTimersByTime(CARET_FADE_MS - 1)
    expect(caret.value).toBe('ending')
    vi.advanceTimersByTime(1)
    expect(caret.value).toBeUndefined()
  })

  it('is absent from a reply that was already complete', () => {
    const { caret } = caretFor(false)
    expect(caret.value).toBeUndefined()
    vi.runAllTimers()
    expect(caret.value).toBeUndefined()
  })

  it('returns at once when the reply streams again during its fade', () => {
    const { streaming, caret } = caretFor(true)
    streaming.value = false
    streaming.value = true
    vi.runAllTimers()
    expect(caret.value).toBe('live')
  })

  it('disappears at once with reduced motion', () => {
    const { streaming, caret } = caretFor(true, true)
    expect(caret.value).toBe('live')
    streaming.value = false
    expect(caret.value).toBeUndefined()
  })

  it('stops its fade when the reply leaves', () => {
    const { streaming, caret, scope } = caretFor(true)
    streaming.value = false
    scope.stop()
    expect(vi.getTimerCount()).toBe(0)
    expect(caret.value).toBe('ending')
  })
})
