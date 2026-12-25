import { describe, expect, it } from 'vitest'
import {
  flight,
  FLIGHT_MS,
  flightOf,
  launchMessage,
  RISE_MS,
  riseOf,
} from '../src/first-send'
import { DURATION, EASE_SETTLE } from '../src/motion'

describe('the first message rise', () => {
  it('belongs to the launched message and continues across a remount until it ends', () => {
    launchMessage('one', 600, { first: true }, 1000)
    expect(riseOf('other', 1010)).toBeNull()
    expect(riseOf('one', 1050)).toEqual({ top: 600, elapsed: 0 })
    expect(riseOf('one', 1150)).toEqual({ top: 600, elapsed: 100 })
    expect(riseOf('one', 1050 + RISE_MS)).toBeNull()
  })

  it('expires when the conversation opens too late to show it', () => {
    launchMessage('late', 600, { first: true }, 1000)
    expect(riseOf('late', 7000)).toBeNull()
  })

  it('is not a flight: a new conversation rises as one', () => {
    launchMessage('first', 600, { first: true }, 1000)
    expect(flightOf('first', 1010)).toBeNull()
    expect(riseOf('first', 1010)).toEqual({ top: 600, elapsed: 0 })
  })
})

describe('a later message flight', () => {
  it('leaves from the composer of an existing conversation and lands after the slow duration', () => {
    launchMessage('later', 700, {}, 1000)
    expect(riseOf('later', 1010)).toBeNull()
    expect(flightOf('other', 1010)).toBeNull()
    expect(flightOf('later', 1020)).toEqual({ top: 700, elapsed: 0 })
    expect(flightOf('later', 1120)).toEqual({ top: 700, elapsed: 100 })
    expect(flightOf('later', 1020 + FLIGHT_MS)).toBeNull()
  })

  it('is replaced by the next send and expires when never shown', () => {
    launchMessage('a', 700, {}, 1000)
    launchMessage('b', 650, {}, 1100)
    expect(flightOf('a', 1110)).toBeNull()
    expect(flightOf('b', 1110)).toEqual({ top: 650, elapsed: 0 })

    launchMessage('unseen', 700, {}, 1000)
    expect(flightOf('unseen', 7000)).toBeNull()
  })

  it('travels from the composer, slightly smaller, and ends at rest on the settle curve', () => {
    const { keyframes, options } = flight(120)
    expect(keyframes[0]).toMatchObject({ transform: 'translateY(120px) scale(0.96)' })
    expect(keyframes.at(-1)).toMatchObject({ transform: 'none' })
    expect(options).toEqual({ duration: DURATION.slow, easing: EASE_SETTLE })
  })
})
