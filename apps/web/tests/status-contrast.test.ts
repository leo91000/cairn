import { readFileSync } from 'node:fs'
import { expect, it } from 'vitest'
import { textContrast } from '../../../tests/fixtures/text-contrast'

const theme = readFileSync(new URL('../src/styles/theme.css', import.meta.url), 'utf8')

function color(token: string, scheme: 'light' | 'dark'): number[] {
  const value = new RegExp(`--${token}: ([^;]+);`).exec(theme)![1]!
  const pair = /^light-dark\((#[\da-f]+), (.+)\)$/.exec(value)
  const selected = pair ? pair[scheme === 'light' ? 1 : 2]! : value
  const variable = /^var\(--([\w-]+)\)$/.exec(selected)
  if (variable)
    return color(variable[1]!, scheme)

  const hex = selected.slice(1)
  const expanded = hex.length === 3 ? [...hex].map(digit => digit.repeat(2)).join('') : hex
  return Array.from(expanded.matchAll(/[\da-f]{2}/g), ([channel]) => Number.parseInt(channel, 16))
}

it.each(['light', 'dark'] as const)('keeps status and timestamp colors readable in %s mode', (scheme) => {
  const pairs = [
    ['success', 'surface'],
    ['success', 'hover'],
    ['muted', 'surface'],
    ['muted', 'hover'],
    ['muted', 'canvas'],
    ['muted', 'inset'],
    ['danger', 'surface'],
    ['danger', 'coral-soft'],
    ['warning', 'warning-surface'],
  ] as const
  for (const [label, surface] of pairs)
    expect(textContrast(color(`color-${label}`, scheme), color(`color-${surface}`, scheme)), `${label} on ${surface}`).toBeGreaterThanOrEqual(4.5)
})

it.each(['light', 'dark'] as const)('keeps editor and Settings section heading tokens readable in %s mode', (scheme) => {
  for (const [label, surface] of [['muted', 'canvas'], ['muted', 'sidebar'], ['danger', 'canvas']] as const)
    expect(textContrast(color(`color-${label}`, scheme), color(`color-${surface}`, scheme)), `${label} on ${surface}`).toBeGreaterThanOrEqual(4.5)
})
