import { describe, expect, it } from 'vitest'
import { launchFirstMessage, RISE_MS, riseOf } from '../src/first-send'

describe('the first message rise', () => {
  it('belongs to the launched message and continues across a remount until it ends', () => {
    launchFirstMessage('one', 600, 1000)
    expect(riseOf('other', 1010)).toBeNull()
    expect(riseOf('one', 1050)).toEqual({ top: 600, elapsed: 0 })
    expect(riseOf('one', 1150)).toEqual({ top: 600, elapsed: 100 })
    expect(riseOf('one', 1050 + RISE_MS)).toBeNull()
  })

  it('expires when the conversation opens too late to show it', () => {
    launchFirstMessage('late', 600, 1000)
    expect(riseOf('late', 7000)).toBeNull()
  })
})
