import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import { ARRIVAL, DURATION, EASE_SETTLE } from '../src/motion'

const signal = readFileSync(new URL('../src/styles/signal.css', import.meta.url), 'utf8')

function token(name: string) {
  return signal.match(new RegExp(`--${name}:\\s*([^;]+);`))?.[1]?.trim()
}

describe('motion', () => {
  it('mirrors the CSS motion tokens', () => {
    for (const [name, ms] of Object.entries(DURATION))
      expect(token(`duration-${name}`)).toBe(`${ms}ms`)
    expect(token('ease-settle')).toBe(EASE_SETTLE)
  })

  it('lets an arriving row end at rest', () => {
    const last = ARRIVAL.keyframes.at(-1)
    expect(last).toMatchObject({ opacity: 1, transform: 'none', filter: 'none' })
    expect(ARRIVAL.options).toMatchObject({ duration: DURATION.slow, easing: EASE_SETTLE })
  })
})
