import { readFileSync } from 'node:fs'
import { expect, it } from 'vitest'
import { textContrast } from '../../../tests/fixtures/text-contrast'

const theme = readFileSync(new URL('../src/styles/theme.css', import.meta.url), 'utf8')
const base = readFileSync(new URL('../src/styles/base.css', import.meta.url), 'utf8')
const select = readFileSync(new URL('../src/styles/select.css', import.meta.url), 'utf8')
const ruleDetail = readFileSync(new URL('../src/components/RuleDetail.vue', import.meta.url), 'utf8')
const ruleList = readFileSync(new URL('../src/components/RuleAgenda.vue', import.meta.url), 'utf8')
const chats = readFileSync(new URL('../src/views/Chats.vue', import.meta.url), 'utf8')
const controlSurfaces = ['canvas', 'table', 'surface', 'raised', 'inset', 'hover', 'soft', 'variant', 'danger-surface']

function color(token: string, scheme: 'light' | 'dark'): number[] {
  const value = new RegExp(`--${token}: ([^;]+);`).exec(theme)![1]!
  return colorValue(value, scheme)
}

function colorValue(value: string, scheme: 'light' | 'dark'): number[] {
  const pair = /^light-dark\((#[\da-f]+), (.+)\)$/.exec(value)
  const selected = pair ? pair[scheme === 'light' ? 1 : 2]! : value
  const variable = /^var\(--([\w-]+)\)$/.exec(selected)
  if (variable)
    return color(variable[1]!, scheme)

  const hex = selected.slice(1)
  const expanded = hex.length === 3 ? [...hex].map(digit => digit.repeat(2)).join('') : hex
  return Array.from(expanded.matchAll(/[\da-f]{2}/g), ([channel]) => Number.parseInt(channel, 16))
}

it.each(['light', 'dark'] as const)('contrasts the filled Integrations tab outline with its fill and adjacent canvas in %s mode', (scheme) => {
  const ring = color('color-filled-tab-focus', scheme)
  for (const surface of ['ink', 'canvas'])
    expect(textContrast(ring, color(`color-${surface}`, scheme)), surface).toBeGreaterThanOrEqual(3.5)
})

it.each(['light', 'dark'] as const)('keeps picker option metadata readable on each option background in %s mode', (scheme) => {
  const meta = /\.vs-option-copy > span\s*\{[^\n}]*\n\s*(?:[^\s}][^\n}]*\n\s*)*color: ([^;]+);/.exec(select)![1]!
  const active = /\.vs-option\.is-active\s*\{\s*background-color: ([^;]+);/.exec(select)![1]!
  const selectedActive = /\.vs-option\.is-selected\.is-active\s*\{\s*background-color: ([^;]+);/.exec(select)![1]!
  const foreground = colorValue(meta, scheme)

  for (const background of [color('color-raised', scheme), colorValue(active, scheme), colorValue(selectedActive, scheme)])
    expect(textContrast(foreground, background)).toBeGreaterThanOrEqual(4.5)
})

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
    ['danger', 'table-hover'],
    ['answer', 'table-hover'],
    ['warning', 'table-hover'],
    ['accent', 'table-hover'],
    ['muted', 'table-hover'],
    ['warning', 'warning-surface'],
  ] as const
  for (const [label, surface] of pairs)
    expect(textContrast(color(`color-${label}`, scheme), color(`color-${surface}`, scheme)), `${label} on ${surface}`).toBeGreaterThanOrEqual(4.5)
})

it.each(['light', 'dark'] as const)('keeps conversation panel statuses above 4.5:1 in %s mode', (scheme) => {
  const summary = readFileSync(new URL('../src/components/ConversationSummary.vue', import.meta.url), 'utf8')
  const status = /failed \? 'text-([\w-]+)' : working \? 'text-([\w-]+)' : ''/.exec(summary)
  // Any other status inherits the color of its line, which also holds the agent's name.
  const line = /<p [^>]*class="[^"]*\btext-(muted|ink)\b[^"]*">\s*<span[^>]*>\{\{ agentName \}\}/.exec(summary)
  expect(status).not.toBeNull()
  expect(line).not.toBeNull()
  for (const label of [...status!.slice(1), line![1]]) {
    for (const surface of ['raised', 'surface'])
      expect(textContrast(color(`color-${label}`, scheme), color(`color-${surface}`, scheme)), `${label} on ${surface}`).toBeGreaterThanOrEqual(4.5)
  }
})

it.each(['light', 'dark'] as const)('keeps the conversation composer focus border above 3.5:1 in %s mode', (scheme) => {
  const [, fill, border] = /class="chat-composer [^"]*\bbg-([\w-]+) [^"]*focus-within:border-([\w/-]+)/.exec(chats)!
  for (const surface of [fill, 'canvas'])
    expect(textContrast(color(`color-${border}`, scheme), color(`color-${surface}`, scheme)), surface).toBeGreaterThanOrEqual(3.5)
})

it.each(['light', 'dark'] as const)('keeps stopped rule labels readable on the badge and list backgrounds in %s mode', (scheme) => {
  const detail = /active \? 'bg-([\w-]+) text-([\w-]+)' : rule\.blocks\[0\]\.kind === 'disabled' \? 'bg-([\w-]+) text-([\w-]+)' : 'bg-([\w-]+) text-([\w-]+)'/.exec(ruleDetail)
  const list = /'font-semibold text-([\w-]+)': rule\.blocks\[0\]\.kind !== 'disabled'/.exec(ruleList)
  const metadata = /\.meta\s*\{[^}]*color: var\(--color-([\w-]+)\)/.exec(ruleList)
  expect(detail).not.toBeNull()
  expect(list).not.toBeNull()
  expect(metadata).not.toBeNull()
  const [, listText] = list!
  const [, disabledText] = metadata!

  for (let index = 1; index < detail!.length; index += 2)
    expect(textContrast(color(`color-${detail![index + 1]}`, scheme), color(`color-${detail![index]}`, scheme)), detail![index]).toBeGreaterThanOrEqual(4.5)
  for (const surface of ['canvas', 'surface', 'soft', 'hover']) {
    for (const label of [listText, disabledText])
      expect(textContrast(color(`color-${label}`, scheme), color(`color-${surface}`, scheme)), `${label} on ${surface}`).toBeGreaterThanOrEqual(4.5)
  }
})

it.each(['light', 'dark'] as const)('keeps editor and Settings section heading tokens readable in %s mode', (scheme) => {
  for (const [label, surface] of [['muted', 'canvas'], ['muted', 'table'], ['danger', 'canvas'], ['danger', 'table']] as const)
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

it.each(['light', 'dark'] as const)('keeps highlighted code readable on the changed lines of a rule in %s mode', (scheme) => {
  const content = readFileSync(new URL('../src/styles/content.css', import.meta.url), 'utf8')
  const input = readFileSync(new URL('../src/components/RuleCodeInput.vue', import.meta.url), 'utf8')
  const [, token, opacity] = /border-l-3 border-success bg-([\w-]+)\/(\d+)/.exec(input)!
  const [surface, tint] = [color('color-surface', scheme), color(`color-${token}`, scheme)]
  const fill = surface.map((channel, index) => channel + (tint[index]! - channel) * Number(opacity) / 100)
  // Deletions have their own background, and code of a rule never holds one.
  const inks = Array.from(content.matchAll(/^\.hljs-(?!deletion)[^{]*\{\s*color: ([^;]+);/gm), match => match[1]!)
  expect(inks.length).toBeGreaterThan(5)
  for (const ink of [...inks.map(value => colorValue(value, scheme)), color('color-ink', scheme)])
    expect(textContrast(ink, fill), String(ink)).toBeGreaterThanOrEqual(4.5)
})
