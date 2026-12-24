import { readFileSync } from 'node:fs'
import { expect, it } from 'vitest'

it('keeps the Machines header and row in the same grid at laptop and compact widths', () => {
  const source = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8')
  const view = source('views/Nodes.vue')
  const row = source('components/NodeRow.vue')
  const css = source('styles/nodes.css')

  expect(view).toContain('@container/machines')
  for (const column of ['node-grid', 'node-usage', 'node-agents']) {
    expect(view).toMatch(new RegExp(`class="${column}\\b`))
    expect(row).toMatch(new RegExp(`class="${column}\\b`))
  }

  const breakpoints = [...css.matchAll(/@container machines \(width <= max\((\d+)rem, (\d+)px\)\)/g)]
  const [details, meters] = breakpoints.map(match => Math.max(Number(match[1]) * 16, Number(match[2])))
  // Content widths after the rail, list and sheet margin, page and Nodes padding, and the Machines
  // border. The slots and usage columns need a 1200 px window beside the list.
  const laptopWidth = 1200 - (68 + 272 + 10) - 72 - 64 - 2
  const tabletWidth = 900 - (64 + 236 + 10) - 48 - 64 - 2
  const phoneWidth = 390 - 48 - 8 - 2
  expect(details).toBeLessThan(laptopWidth)
  expect(details).toBeGreaterThan(tabletWidth)
  expect(meters).toBeLessThan(tabletWidth)
  expect(meters).toBeGreaterThan(phoneWidth)
})
