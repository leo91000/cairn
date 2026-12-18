import { readFileSync } from 'node:fs'
import { compile } from 'tailwindcss'
import { expect, it } from 'vitest'

const view = (name: string) => readFileSync(new URL(`../src/views/${name}.vue`, import.meta.url), 'utf8')

it('coding agent settings stack until a field group has room for its input and help text', async () => {
  const source = view('CodingAgentConfiguration')
  const groups = /<section v-for="\[group, fields\] in groups"[^>]+class="([^"]+)"/.exec(source)
  const row = /<div v-for="field in fields"[^>]+class="([^"]+)"/.exec(source)
  expect(groups?.[1]?.split(' ')).toContain('@container')
  const { build } = await compile('@tailwind utilities;')
  const css = build(row![1]!.split(' '))

  expect(css).toContain('grid-template-columns: repeat(1, minmax(0, 1fr));')
  expect(css).toMatch(/@container \(width >= 520px\)\s*\{[^{}]+\{\s*grid-template-columns: minmax\(0,\s*1fr\) minmax\(180px,\s*260px\);/)
})

it('orders the MCP Overview before its compact section list in the template', () => {
  const source = view('McpPage')
  const overview = source.indexOf('aria-label="Overview"')
  const sections = source.indexOf('aria-label="MCP sections"')
  expect(overview).toBeGreaterThan(-1)
  expect(sections).toBeGreaterThan(overview)
  expect(source).not.toContain('order-first')
})
