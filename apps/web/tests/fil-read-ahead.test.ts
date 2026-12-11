import {
  afterEach,
  beforeEach,
  expect,
  it,
  vi,
} from 'vitest'
import { AHEAD_DELAY, filReadAhead } from '../src/fil-read-ahead'

const row = (key: string) => ({ key, path: `/chats/${key}/stream`, chatId: key })

function setup(open: string[] = []) {
  const actions = { warm: vi.fn(), ahead: vi.fn(), opened: (key: string) => open.includes(key) }
  return { actions, reads: filReadAhead(actions) }
}

beforeEach(() => vi.useFakeTimers())
afterEach(() => vi.useRealTimers())

it('reads a row ahead once the pointer or focus rests on it', () => {
  const { actions, reads } = setup()
  reads.enter(row('a'))
  vi.advanceTimersByTime(AHEAD_DELAY - 1)
  expect(actions.ahead).not.toHaveBeenCalled()
  vi.advanceTimersByTime(1)
  expect(actions.ahead).toHaveBeenCalledWith('/chats/a/stream', 'a')
  expect(actions.warm).toHaveBeenCalledWith('/chats/a/stream')

  reads.focus(row('b'))
  vi.advanceTimersByTime(0)
  expect(actions.warm).toHaveBeenLastCalledWith('/chats/b/stream')
  vi.advanceTimersByTime(AHEAD_DELAY)
  expect(actions.ahead).toHaveBeenLastCalledWith('/chats/b/stream', 'b')
})

it('reads nothing ahead for a row left, blurred or swept past before its pause', () => {
  const { actions, reads } = setup()
  reads.enter(row('a'))
  reads.leave(row('a'))
  reads.focus(row('b'))
  reads.blur(row('b'))
  // Keys moving through the Fil: each focus replaces the previous one.
  for (const key of ['c', 'd', 'e']) {
    reads.focus(row(key))
    vi.advanceTimersByTime(50)
    reads.blur(row(key))
  }

  vi.advanceTimersByTime(AHEAD_DELAY * 2)
  expect(actions.ahead).not.toHaveBeenCalled()
})

it('keeps a row\'s pending read when another row loses the pointer or focus', () => {
  const { actions, reads } = setup()
  reads.focus(row('a'))
  reads.blur(row('b'))
  reads.leave(row('b'))
  vi.advanceTimersByTime(AHEAD_DELAY)
  expect(actions.ahead).toHaveBeenCalledWith('/chats/a/stream', 'a')
})

it('keeps focus resting on a row when the pointer leaves it, and reads it once', () => {
  const { actions, reads } = setup()
  reads.focus(row('a'))
  reads.enter(row('a'))
  reads.leave(row('a'))
  vi.advanceTimersByTime(AHEAD_DELAY * 2)
  expect(actions.ahead).toHaveBeenCalledTimes(1)
})

it('reads nothing ahead for a pressed row, whatever order the tap\'s events arrive in', () => {
  const { actions, reads } = setup()
  // Touch: pointerdown, pointerleave, then the focus of the compatibility mousedown.
  reads.press(row('a'))
  reads.leave(row('a'))
  reads.focus(row('a'))
  vi.advanceTimersByTime(AHEAD_DELAY * 2)
  expect(actions.ahead).not.toHaveBeenCalled()
  expect(actions.warm).toHaveBeenCalledWith('/chats/a/stream')

  // Another row entered afterwards reads ahead again, and so does the pressed one later.
  reads.enter(row('b'))
  vi.advanceTimersByTime(AHEAD_DELAY)
  expect(actions.ahead).toHaveBeenCalledWith('/chats/b/stream', 'b')
  reads.enter(row('a'))
  vi.advanceTimersByTime(AHEAD_DELAY)
  expect(actions.ahead).toHaveBeenLastCalledWith('/chats/a/stream', 'a')
})

it('reads nothing ahead for the open conversation, a row without one, or after disposal', () => {
  const { actions, reads } = setup(['a'])
  reads.enter(row('a'))
  vi.advanceTimersByTime(AHEAD_DELAY)
  reads.focus({ key: 'runs' })
  vi.advanceTimersByTime(AHEAD_DELAY)
  reads.enter(row('b'))
  reads.dispose()
  vi.advanceTimersByTime(AHEAD_DELAY)
  expect(actions.ahead).not.toHaveBeenCalled()
})

it('ends a press when focus leaves its row', () => {
  const { actions, reads } = setup()
  reads.press(row('a'))
  reads.focus(row('a'))
  reads.blur(row('a'))
  reads.focus(row('a'))
  vi.advanceTimersByTime(AHEAD_DELAY)
  expect(actions.ahead).toHaveBeenCalledWith('/chats/a/stream', 'a')
})
