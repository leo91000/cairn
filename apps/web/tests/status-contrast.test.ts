import { readFileSync } from 'node:fs'
import { expect, it } from 'vitest'
import { textContrast } from '../../../tests/fixtures/text-contrast'

const theme = readFileSync(new URL('../src/styles/theme.css', import.meta.url), 'utf8')
const base = readFileSync(new URL('../src/styles/base.css', import.meta.url), 'utf8')
const controlSurfaces = ['canvas', 'sidebar', 'surface', 'raised', 'inset', 'hover', 'soft', 'variant', 'danger-surface']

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

it.each(['light', 'dark'] as const)('keeps the menu and option focus ring above 3.5:1 in %s mode', (scheme) => {
  const token = /@utility inset-focus-ring\s*\{\s*outline: 2px solid var\(--([\w-]+)\)/.exec(theme)?.[1]
  expect(token).toBeDefined()
  const ring = color(token!, scheme)
  for (const surface of ['surface', 'raised', 'inset', 'hover', 'soft', 'danger-surface'])
    expect(textContrast(ring, color(`color-${surface}`, scheme)), `focus ring on ${surface}`).toBeGreaterThanOrEqual(3.5)

  // The virtualized options use their own light-theme fills for active and selected rows.
  if (scheme === 'light') {
    for (const background of [[233, 232, 245], [225, 223, 242]])
      expect(textContrast(ring, background)).toBeGreaterThanOrEqual(3.5)
  }
})

it.each(['light', 'dark'] as const)('keeps button and link outlines above 3.5:1 in %s mode', (scheme) => {
  const token = /a:focus-visible\s*\{\s*outline: 3px solid var\(--([\w-]+)\)/.exec(base)?.[1]
  expect(token).toBeDefined()
  const ring = color(token!, scheme)
  for (const surface of controlSurfaces)
    expect(textContrast(ring, color(`color-${surface}`, scheme)), `focus outline on ${surface}`).toBeGreaterThanOrEqual(3.5)
})

it.each(['light', 'dark'] as const)('keeps the shared input placeholder above 4.5:1 in %s mode', (scheme) => {
  const token = /textarea::placeholder\s*\{\s*color: var\(--([\w-]+)\);\s*opacity: 1/.exec(base)?.[1]
  expect(token).toBeDefined()
  const placeholder = color(token!, scheme)
  for (const surface of controlSurfaces)
    expect(textContrast(placeholder, color(`color-${surface}`, scheme)), `placeholder on ${surface}`).toBeGreaterThanOrEqual(4.5)
})
