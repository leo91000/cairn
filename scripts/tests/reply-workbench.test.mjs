import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import interactive from '../../packages/interactive/reply.js'

const examples = JSON.parse(readFileSync(new URL('../../packages/interactive/examples.json', import.meta.url), 'utf8'))

function run(doc, values = {}, extra = {}) {
  return JSON.parse(interactive(JSON.stringify({ source: JSON.stringify(doc), values, ...extra })))
}

describe('composable workbooks', () => {
  it('scopes template bindings per instance and reveals the inputs behind a result', () => {
    const report = run(examples[1], { estimate_0_units: 4 })
    expect(report.draft).toContain('Total: 194 EUR')
    expect(report.explanation).toContain('Worker nodes = 4')
    const payload = JSON.parse(report.review.split('\n\n').at(-1))
    expect(payload).toMatchObject({ blockId: 'budget', revision: report.revision, changes: { estimate_0_units: 4 } })
    expect(run(examples[1]).revision).toBe(report.revision)
    expect(run({ ...examples[1], summary: 'Updated' }).revision).not.toBe(report.revision)
  })
  it('validates ranges and repeatable groups and preserves ranking order', () => {
    const values = { day: '2028-02-29', priority: ['docs', 'server'] }
    const report = run(examples[0], values)
    expect(report.valid).toBe(true)
    expect(report.draft).toContain('Documentation, API')
    expect(run(examples[0], { ...values, checks: [{ id: 'check' }] }).errors.checks).toBe('Required')
    expect(run(examples[0], { ...values, day: '2027-02-29' }).valid).toBe(false)
    expect(run(examples[0], { ...values, hours_from: 18 }).valid).toBe(false)
  })
  it('excludes hidden fields and preserves the authored source and selection in exports', () => {
    const doc = structuredClone(examples[2])
    doc.nodes.push({
      kind: 'input',
      label: 'Hidden',
      visible: false,
      id: 'hidden',
    })
    const values = { hidden: 'OMIT', chart: { selected: ['setup'] } }
    expect(run(doc, values).review).not.toContain('OMIT')
    for (const format of ['csv', 'json', 'markdown']) {
      const output = run(doc, values, { export: format }).text
      expect(output).toContain('Setup')
      expect(output).toContain('Simulated')
      expect(output).not.toContain('Browser')
      expect(output).not.toContain('OMIT')
    }
  })
  it('rejects recursive patterns, invalid slots and incorrect parameter types', () => {
    const doc = structuredClone(examples[1])
    doc.nodes[0].each[0].price = '42'
    expect(run(doc).error).toMatch(/price/)
    doc.nodes[0].each[0].price = 50
    doc.templates.service.nodes = [{ slot: 'body' }]
    expect(run(doc).error).toMatch(/slot/)
    doc.templates.service.nodes = [{ kind: 'use', id: 'again', template: 'service' }]
    expect(run(doc).error).toMatch(/recursive/)
  })
})

describe('linked data snapshots', () => {
  const table = {
    kind: 'table',
    id: 'grid',
    label: 'Budget',
    source: 'Example',
    columns: [{
      id: 'cost',
      type: 'string',
      label: 'Cost',
      editable: true,
    }],
    rows: [{ id: 'first', cells: ['Visible'] }, { id: 'second', cells: ['Other'] }],
  }
  it('does not export unselected edits as metadata or draft text', () => {
    const doc = {
      version: 1,
      id: 'test',
      summary: 'Example',
      nodes: [table],
    }
    const values = { grid: { selected: ['first'], committed: [{ column: 'cost', row: 'second', value: 'OMIT' }] } }
    for (const format of ['csv', 'json', 'markdown']) {
      const file = run(doc, values, { export: format }).text
      expect(file).toContain('Visible')
      expect(file).not.toContain('OMIT')
    }
  })
  it('invalidates inherited data without losing unrelated notes', () => {
    const doc = {
      version: 1,
      id: 'test',
      summary: 'Example',
      nodes: [table, {
        id: 'inherited',
        kind: 'table',
        label: 'Details',
        from: 'grid',
      }, { kind: 'input', label: 'Notes', id: 'notes' }],
    }
    const previous = JSON.stringify(doc)
    const next = structuredClone(doc)
    next.nodes[0].rows[0].id = 'changed'
    const result = run(next, { inherited: { selected: ['first'] }, notes: 'Keep' }, { previous, reconcile: true })
    expect(result.discarded).toEqual(['inherited'])
    expect(result.values.notes).toBe('Keep')
  })
})
