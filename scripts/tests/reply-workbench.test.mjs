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

describe('linked selection export and nullable data', () => {
  const view = {
    kind: 'table',
    id: 'list',
    label: 'Results',
    source: 'Test',
    columns: [{
      id: 'text',
      label: 'Field',
      type: 'string',
      editable: true,
    }],
    rows: [{ id: 'a', cells: [null] }, { id: 'b', cells: ['null'] }],
  }
  it('accepts a null literal for equality transforms only', () => {
    const filtered = test => ({
      ...view,
      transform: [{
        op: 'filter',
        column: 'text',
        test,
        value: null,
      }],
    })
    const doc = { version: 1, id: 'check', summary: 'Example' }
    expect(run({ ...doc, nodes: [filtered('eq')] }).nodes[0].rows).toEqual([view.rows[0]])
    expect(run({ ...doc, nodes: [filtered('gt')] }).error).toContain('transform[0].value')
  })

  it('distinguishes a missing cell from the string null', () => {
    const doc = {
      version: 1,
      id: 'test',
      summary: 'Example',
      nodes: [view],
    }
    for (const [value, expected] of [[null, 'a'], ['null', 'b']]) {
      const result = run(doc, { list: { filter: { column: 'text', value } } })
      expect(result.nodes[0].rows.map(row => row.id)).toEqual([expected])
    }
  })
  it('exports no rows for an empty intersection with a linked selection', () => {
    const subset = {
      ...view,
      id: 'subset',
      link: 'list',
      rows: [view.rows[1]],
    }
    const doc = {
      version: 1,
      id: 'test',
      summary: 'Example',
      nodes: [view, subset],
    }
    const values = { list: { selected: ['a'] }, subset: { committed: [{ column: 'text', row: 'b', value: 'OMIT' }] } }
    expect(run(doc, values).nodes[1]).toMatchObject({ selection: ['a'], selected: [] })
    for (const format of ['csv', 'json', 'markdown']) {
      const file = run(doc, values, { export: format }).text
      expect(file).toContain('Example')
      expect(file).not.toContain('OMIT')
    }
  })
})

describe('agent repair locations and handoff', () => {
  function report(nodes) {
    return run({
      version: 1,
      id: 'test',
      summary: 'Test',
      nodes,
    })
  }

  it('distinguishes multiple ranges', () => {
    const range = {
      kind: 'range',
      min: 0,
      max: 10,
      value: [2, 8],
    }
    const result = report([{ ...range, label: 'Weight', id: 'weight' }, { ...range, label: 'Cost', id: 'cost' }])
    expect(result.draft).toContain('Weight · Min: 2')
    expect(result.review).toContain('Cost · Max: 8')
  })
  it('points to the authored field inside derived and nested structures', () => {
    const table = {
      kind: 'table',
      label: 'Data',
      id: 't',
      source: 'Example',
      rows: [{ id: 'one', cells: [null] }],
      columns: [{ id: 'c', label: 'C', type: 'number' }],
    }
    expect(report([{ ...table, transform: [{ op: 'sort', column: 'missing' }] }]).error).toContain('nodes[0].transform[0].column')
    expect(report([{ ...table, columns: [{ ...table.columns[0], formula: ['+', 2, ['cell', 'typo']] }] }]).error).toContain('nodes[0].columns[0].formula[2]')
    const event = { time: '10:00', severity: 'info', text: 'Task' }
    expect(report([{
      kind: 'logs',
      id: 'l',
      label: 'Log',
      events: [event, { ...event, bad: 1 }],
    }]).error).toContain('nodes[0].events[1].bad')
  })
})

describe('snapshot handoff integrity', () => {
  it('uses the same revision in direct and embedded previews', () => {
    const source = JSON.stringify(examples[1], null, 2).replaceAll('\n', '\r\n')
    const text = `\`\`\`cairn-ui\n${source}\n\`\`\``
    const { parts } = JSON.parse(interactive(JSON.stringify({ text })))
    const report = raw => JSON.parse(interactive(JSON.stringify({ source: raw })))
    expect(report(parts[0].source).review).toEqual(report(source).review)
    expect(report(source).valid).toBe(true)
  })

  it('rejects invalid effective cells until corrected, even after input changes', () => {
    const nodes = [
      {
        kind: 'number',
        id: 'n',
        label: 'Count',
        min: 0,
        max: 30,
        value: 5,
      },
      {
        kind: 'table',
        id: 't',
        label: 'Order',
        source: 'Example',
        columns: [
          {
            id: 'name',
            type: 'string',
            label: 'Name',
            editable: true,
            required: true,
          },
          {
            id: 'cost',
            type: 'number',
            label: 'Price',
            editable: true,
            min: 1,
            max: 10,
          },
        ],
        rows: [{ id: 'a', cells: ['', ['get', 'n']] }],
      },
    ]
    const doc = {
      version: 1,
      id: 'validation',
      summary: 'Sample',
      nodes,
    }
    expect(run(doc).valid).toBe(false)
    const name = { row: 'a', column: 'name', value: 'Apple' }
    expect(run(doc, { t: { committed: [name] } }).valid).toBe(true)
    const result = run(doc, { n: 20, t: { committed: [name] } })
    expect(result.draft).toBe('')
    expect(result.errors.t).toContain('Price')
    const cost = { row: 'a', column: 'cost', value: '7' }
    expect(run(doc, { n: 20, t: { committed: [name, cost] } }).valid).toBe(true)
  })
})

it('retains edited cells and answers when JSON keys are reordered', () => {
  const options = [{ id: 'one', label: 'One' }]
  const rows = [{ id: 'a', cells: [10] }]
  const doc = {
    version: 1,
    id: 'form',
    summary: 'Example',
    nodes: [
      {
        id: 'which',
        kind: 'select',
        label: 'Choose',
        options,
      },
      {
        id: 'grid',
        kind: 'table',
        source: 'Example',
        label: 'Table',
        rows,
        columns: [{
          id: 'count',
          type: 'number',
          label: 'Number',
          editable: true,
        }],
      },
    ],
  }
  const values = { which: 'one', grid: { committed: [{ column: 'count', row: 'a', value: '12' }] } }
  const previous = JSON.stringify(doc)
  options[0] = { label: 'One', id: 'one' }
  rows[0] = { cells: [10], id: 'a' }
  const result = run(doc, values, { previous, reconcile: true })
  expect(result.values).toEqual(values)
  expect(result.discarded).toBeUndefined()
  expect(result.nodes[1].rows[0].cells).toEqual([12])
})

it('points to the authored nested range or individual template argument', () => {
  const pattern = structuredClone(examples[1])
  pattern.nodes[0].each[1].price = 'bad'
  expect(run(pattern).error).toContain('nodes[0].each[1].price:')
  const form = structuredClone(examples[0])
  form.nodes[0].children[0].children[2].value = [1, 1e10]
  expect(run(form).error).toContain('nodes[0].children[0].children[2].value[1]:')
  form.nodes[0].children[0].children[2].value = [1]
  expect(run(form).error).toContain('nodes[0].children[0].children[2].value:')
})

it('preserves local annotations across reserialized diffs and protects JSON ordinal selections', () => {
  const hunk = {
    id: 'h',
    path: 'file.txt',
    line: 1,
    severity: 'low',
    before: 'a',
    after: 'b',
  }
  const doc = {
    version: 1,
    id: 'review',
    summary: 'Example',
    nodes: [{
      id: 'patch',
      label: 'Patch',
      kind: 'diff',
      hunks: [hunk],
    }],
  }
  const previous = JSON.stringify(doc)
  const values = { patch: { reviews: { h: { note: 'keep' } } } }
  doc.nodes[0] = {
    kind: 'diff',
    id: 'patch',
    hunks: [hunk],
    label: 'Patch',
  }
  expect(run(doc, values, { previous, reconcile: true }).values.patch.reviews.h.note).toBe('keep')
  const json = payload => ({
    ...doc,
    nodes: [{
      id: 'tree',
      kind: 'json',
      label: 'Inspect',
      payload,
    }],
  })
  const before = JSON.stringify(json({ a: 1, b: 2 }))
  expect(run(json({ b: 2, a: 1 }), { tree: { focus: '1' } }, { previous: before, reconcile: true }).discarded).toEqual(['tree'])
})

it('keeps literal JSON and cell sequences opaque in reusable patterns', () => {
  const data = {
    id: 'order123',
    kind: 'order',
    details: ['local', 'a'],
    more: { param: 'price' },
  }
  const doc = {
    version: 1,
    id: 'test',
    summary: 'Example',
    templates: {
      example: {
        params: {},
        nodes: [
          {
            id: 'viewer',
            kind: 'json',
            label: 'Order',
            payload: data,
            compare: { ...data, id: 'before' },
          },
          {
            id: 'grid',
            kind: 'table',
            label: 'Keywords',
            source: 'Example',
            columns: [{ id: 'a', type: 'string', label: 'A' }, { id: 'b', type: 'string', label: 'B' }],
            rows: [{ id: 'row', cells: ['local', 'a'] }],
          },
        ],
      },
    },
    nodes: [{ id: 'report', kind: 'use', template: 'example' }],
  }
  const result = run(doc, { report_0_viewer: { focus: '1' } })
  expect(result.valid).toBe(true)
  expect(result.nodes[0].inspect.entries.find(row => row.label.startsWith('/id'))).toMatchObject({ copy: '"order123"', previous: '"before"' })
  expect(result.nodes[1].rows[0].cells).toEqual(['local', 'a'])
})

it('validates the effective edited cell without propagating errors from replaced values', () => {
  const doc = {
    version: 1,
    id: 'preview',
    summary: 'Example',
    nodes: [
      {
        kind: 'number',
        id: 'qty',
        label: 'Quantity',
        min: 0,
        max: 3,
        value: 1,
      },
      {
        kind: 'table',
        id: 'grid',
        label: 'Cost',
        source: 'Example',
        columns: [{
          id: 'price',
          type: 'number',
          label: 'Price',
          editable: true,
        }],
        rows: [{ id: 'item', cells: [['/', 1, ['get', 'qty']]] }],
      },
    ],
  }
  expect(run(doc, { qty: 0 }).valid).toBe(false)
  const result = run(doc, { qty: 0, grid: { committed: [{ column: 'price', row: 'item', value: '2' }] } })
  expect(result.valid).toBe(true)
  expect(result.nodes[1].rows[0].cells).toEqual([2])
})

it('never carries an edit into a different item in the same template slot', () => {
  const example = {
    version: 1,
    id: 'order',
    summary: 'Items',
    templates: {
      item: {
        params: { name: 'string' },
        nodes: [
          {
            kind: 'card',
            id: 'product',
            label: { param: 'name' },
            children: [
              {
                kind: 'number',
                id: 'qty',
                label: 'Quantity',
                min: 0,
                max: 20,
                value: 0,
              },
            ],
          },
        ],
      },
    },
    nodes: [{
      kind: 'use',
      id: 'items',
      template: 'item',
      each: [{ name: 'Laptops' }, { name: 'Phones' }],
    }],
  }
  const edits = { items_0_qty: 9 }
  const before = run(example, edits)
  expect(before.draft).toContain('Laptops · Quantity: 9')
  const previous = JSON.stringify(example)
  example.nodes[0].each.reverse()
  const next = run(example, edits, { previous, reconcile: true })
  expect(next.discarded).toEqual(['items_0_qty'])
  expect(next.draft).toContain('Phones · Quantity: 0')
})

it('hidden edits do not affect calculations until restored', () => {
  const doc = {
    version: 1,
    id: 'price',
    summary: 'Estimate',
    nodes: [
      {
        kind: 'toggle',
        id: 'show',
        label: 'Enable',
        value: true,
      },
      {
        kind: 'number',
        id: 'extra',
        label: 'Extra',
        value: 1,
        min: 0,
        max: 10,
        validate: ['lt', ['get', 'extra'], 5],
        message: 'Too high',
        visible: ['get', 'show'],
      },
      {
        kind: 'metric',
        id: 'sum',
        label: 'Total',
        value: ['+', 2, ['get', 'extra']],
      },
    ],
  }
  const visible = run(doc, { extra: 8 }, { memo: {} })
  expect(visible.valid).toBe(false)
  const hidden = run(doc, { extra: 8, show: false }, { memo: visible.memo })
  expect(hidden.draft).toContain('Total: 3')
  expect(hidden.review).toEqual(run(doc, { show: false }).review)
  const restored = run(doc, { extra: 8, show: true }, { memo: hidden.memo })
  expect(restored.errors.extra).toBe('Too high')
})

it('resets answers when a transitive label binding repurposes the control', () => {
  const product = {
    id: 'product',
    kind: 'metric',
    label: 'Item',
    value: 'Laptops',
  }
  const doc = {
    version: 1,
    id: 'order',
    summary: 'Order',
    nodes: [
      product,
      {
        id: 'name',
        kind: 'metric',
        label: 'Description',
        value: ['get', 'product'],
      },
      {
        id: 'qty',
        kind: 'number',
        label: ['concat', 'Order qty for ', ['get', 'name']],
        min: 0,
        max: 20,
        value: 0,
      },
      {
        id: 'note',
        kind: 'input',
        label: 'Note',
        value: '',
      },
    ],
  }
  const previous = JSON.stringify(doc)
  const edits = { qty: 9, note: 'Keep' }
  doc.summary = 'Updated'
  expect(run(doc, edits, { previous, reconcile: true }).discarded).toBeUndefined()
  product.value = 'Phones'
  const result = run(doc, edits, { previous, reconcile: true })
  expect(result.discarded).toEqual(['qty'])
  expect(result.values).toMatchObject({ qty: 0, note: 'Keep' })
  expect(result.review).not.toContain('Order qty for Phones: 9')
})

it.each(['cells', 'formula', 'transform'])('tracks %s dependencies through linked rows and labels', (source) => {
  const product = {
    id: 'product',
    kind: 'metric',
    label: 'Item',
    value: 'Laptop',
  }
  const ref = ['get', 'product']
  const catalog = {
    id: 'catalog',
    label: 'Catalog',
    kind: 'table',
    source: 'Example',
    columns: [
      {
        id: 'item',
        label: 'Item',
        type: 'string',
        formula: source === 'formula' ? ref : undefined,
      },
      {
        id: 'qty',
        label: 'Qty',
        type: 'number',
        editable: true,
      },
    ],
    rows: [{ id: 'first', cells: [source === 'formula' ? null : source === 'cells' ? ref : 'Laptop', 1] }],
    transform: source === 'transform' ? [{ op: 'search', value: ref }] : undefined,
    aggregate: { op: 'sum', column: 'qty' },
  }
  const doc = {
    version: 1,
    id: 'order',
    summary: 'Example',
    nodes: [
      product,
      catalog,
      {
        id: 'detail',
        kind: 'table',
        label: 'Detail',
        from: 'catalog',
      },
      { id: 'answer', kind: 'input', label: ['if', ['eq', ['field', ['get', 'catalog'], 'result'], 1], 'A', 'B'] },
      { id: 'note', kind: 'input', label: 'Notes' },
    ],
  }
  const previous = JSON.stringify(doc)
  const edits = {
    catalog: { selected: ['first'], committed: [{ row: 'first', column: 'qty', value: '9' }] },
    detail: { selected: ['first'] },
    answer: '9',
    note: 'Keep',
  }
  expect(run(doc, edits).valid).toBe(true)
  product.value = 'Phone'
  const result = run(doc, edits, { previous, reconcile: true })
  expect(result.discarded).toEqual(['catalog', 'detail', 'answer'])
  expect(result.values.note).toBe('Keep')
  expect(result.nodes[1].selected).toEqual([])
})

it.each(['parent', 'condition', 'instance'])('invalidates dependent labels when the source %s changes', (change) => {
  const product = {
    id: 'product',
    kind: 'input',
    label: 'Product',
    value: 'Laptop',
  }
  const customer = { name: 'East' }
  const gate = {
    kind: 'toggle',
    id: 'gate',
    label: 'Enabled',
    value: true,
  }
  const group = {
    kind: 'stack',
    id: 'group',
    visible: ['get', 'gate'],
    children: [product],
  }
  const template = change === 'instance'
  const id = template ? 'shop_0_product' : 'product'
  const doc = {
    version: 1,
    id: 'order',
    summary: 'Example',
    templates: { shop: { params: { name: 'string' }, nodes: [product] } },
    nodes: [
      gate,
      template
        ? {
            kind: 'use',
            id: 'shop',
            template: 'shop',
            args: customer,
          }
        : group,
      {
        id: 'qty',
        kind: 'number',
        label: ['concat', 'Qty for ', ['get', id]],
        min: 0,
        max: 10,
        value: 0,
      },
      { id: 'note', kind: 'input', label: 'Notes' },
    ],
  }
  const previous = JSON.stringify(doc)
  const edits = { [id]: 'Phone', qty: 9, note: 'Keep' }
  expect(run(doc, edits).draft).toContain('Qty for Phone: 9')
  if (change === 'condition')
    gate.value = false
  else if (template)
    customer.name = 'West'
  else
    group.visible = false
  const result = run(doc, edits, { previous, reconcile: true })
  expect(result.discarded).toEqual(template ? [id, 'qty'] : ['qty'])
  expect(result.values).toMatchObject({ qty: 0, note: 'Keep' })
})

it.each(['payload', 'compare'])('keeps ordinal %s identity for controls derived from an inspector', (key) => {
  const tree = {
    id: 'tree',
    kind: 'json',
    label: 'Inspect',
    payload: {},
    [key]: { a: 1, b: 2 },
  }
  const doc = {
    version: 1,
    id: 'feedback',
    summary: 'Notes',
    nodes: [
      tree,
      { id: 'note', kind: 'input', label: ['if', ['gt', ['length', ['field', ['get', 'tree'], 'selected']], 0], 'Note for selection', 'General note'] },
      { id: 'other', kind: 'input', label: 'Other' },
    ],
  }
  const edits = { tree: { focus: '1' }, note: 'For a', other: 'Keep' }
  expect(run(doc, edits).draft).toContain('Note for selection: For a')
  const previous = JSON.stringify(doc)
  tree[key] = { b: 2, a: 1 }
  const result = run(doc, edits, { previous, reconcile: true })
  expect(result.discarded).toEqual(['tree', 'note'])
  expect(result.values.other).toBe('Keep')
  expect(result.review).not.toContain('For a')
})

it.each(['markdown', 'json', 'csv'])('exports the selected source and snapshot provenance in %s', (format) => {
  const snapshot = 'Snapshot · job:job-id · 2026-03-01T10:00:00Z'
  const doc = {
    version: 1,
    id: 'assets',
    summary: 'Example',
    nodes: [
      {
        id: 'image',
        kind: 'visual',
        label: 'UI',
        artifact: 'after',
        before: 'before',
        help: 'Snapshot · artifact:after',
      },
      {
        id: 'job',
        kind: 'json',
        label: 'Job',
        payload: { count: 1 },
        help: snapshot,
      },
      {
        id: 'source',
        kind: 'sourceTree',
        label: 'Code',
        files: [{ path: 'a', text: 'line', artifact: 'file-ref' }],
      },
      {
        id: 'logs',
        kind: 'logs',
        label: 'Tests',
        events: [{
          time: 'now',
          text: 'pass',
          severity: 'info',
          artifact: 'log-ref',
        }],
      },
    ],
  }
  const values = {
    image: { image: 'before' },
    job: { focus: '1' },
    source: { focus: '0:1' },
    logs: { focus: '0' },
  }
  const file = run(doc, values, { export: format }).text
  expect(file).toContain(snapshot)
  expect(file).toContain('file-ref')
  expect(file).toContain('log-ref')
  expect(file).not.toContain('after')
  if (format === 'json')
    expect(JSON.parse(file).rows.find(row => row[2] === 'image').at(-1)).toBe('before')
})
