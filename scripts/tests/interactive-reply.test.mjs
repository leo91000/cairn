import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import interactive from '../../packages/interactive/reply.js'

const guide = readFileSync(new URL('../../packages/interactive/guide.md', import.meta.url), 'utf8')
const fixture = guide.split('```json\n')[1].split('\n```')[0]
const preview = request => JSON.parse(interactive(JSON.stringify(request)))

function run(nodes, values = {}) {
  return preview({
    source: JSON.stringify({
      version: 1,
      id: 'check',
      summary: 'Example',
      nodes,
    }),
    values,
  })
}

function metric(id, value) {
  return {
    kind: 'metric',
    id,
    label: id,
    value,
  }
}

const get = id => ['get', id]

describe('cairn-ui document semantics', () => {
  it('keeps the agent discovery example executable', () => {
    expect(preview({ source: fixture })).toMatchObject({ valid: true, draft: expect.stringContaining('Elapsed: 10 min') })
    expect(preview({ source: fixture, values: { parallel: false } }).draft).toContain('Elapsed: 14 min')
  })

  it('preserves prose, fenced examples, relative order and incomplete tails', () => {
    const fence = `\`\`\`cairn-ui\n${fixture}\n\`\`\``
    const text = ['A', fence, '~~~txt', fence, '~~~', fence].join('\r\n')
    const { parts } = preview({ text })
    expect(parts).toHaveLength(4)
    expect(parts[1]).toMatchObject({ source: fixture, pending: false, id: 'ci' })
    expect(parts[2].text).toContain('~~~txt')
    expect(parts[3].id).not.toBe('ci')
    expect(preview({ text }).parts).toEqual(parts)
    expect(preview({ text: fence.slice(0, -2) }).parts[0].pending).toBe(true)
    expect(preview({ text: Array.from({ length: 10 }).fill(fence).join('\n') }).parts.filter(p => p.source)).toHaveLength(8)
  })

  it('isolates conditional inputs and allows a visible field to validate itself', () => {
    const nodes = [
      { id: 'show', kind: 'toggle', label: 'Show' },
      {
        id: 'name',
        kind: 'input',
        label: 'Name',
        visible: get('show'),
        required: true,
        validate: ['gt', ['length', get('name')], 1],
        message: 'Too short',
      },
      {
        id: 'help',
        kind: 'callout',
        label: ['if', get('show'), 'Shown', 'Hidden'],
        tone: ['if', get('show'), 'accent', 'neutral'],
      },
    ]
    expect(run(nodes, { show: true, name: 'a' })).toMatchObject({ valid: false, errors: { name: 'Too short' }, draft: '' })
    const hidden = run(nodes, { name: 'private' })
    expect(hidden.draft).not.toContain('private')
    expect(hidden.nodes[1]).toMatchObject({ label: 'Hidden', tone: 'neutral' })
    expect(run(nodes, { show: true, name: 'Sam' }).draft).toContain('Name: Sam')
    expect(run(nodes).values).toEqual({ show: false, name: '' })
  })

  it('bounds time and output, rejects cycles and unsupported behavior', () => {
    const text = metric('value', 12)
    for (const nodes of [
      [metric('self', get('self'))],
      [text, text],
      [{ ...text, click: 'send' }],
      [metric('x', ['call', 'file'])],
      [metric('y', get('constructor'))],
      [metric('z', ['field', get('value'), 'prototype'])],
      [metric('y', ['+', 1, 2, 3])],
      [{ ...text, kind: 'script' }],
      Array.from({ length: 81 }, (_, i) => metric(`n${i}`, i)),
      [Array.from({ length: 6 }).reduce((child, _, i) => ({ id: `g${i}`, kind: 'stack', children: [child] }), text)],
    ]) {
      expect(run(nodes)).toHaveProperty('error')
    }

    expect(preview({ source: '['.repeat(15000) }).error).toContain('nesting')
    expect(preview({ source: 'a'.repeat(16385) }).error).toContain('shorten')
    expect(preview({ source: fixture, disabled: ['bar'] }).error).toContain('disabled')
  })

  it('propagates recoverable arithmetic errors without losing controls or creating drafts', () => {
    const nodes = [
      {
        id: 'n',
        kind: 'number',
        label: 'Count',
        min: 0,
        max: 10,
        value: 3,
      },
      metric('share', ['/', 10, get('n')]),
      metric('rounded', ['round', get('share'), 2]),
    ]
    expect(run(nodes).nodes[2].value).toBe(3.33)
    expect(run(nodes, { n: 0 })).toMatchObject({ valid: false, errors: { share: 'Division by zero' }, draft: '' })
    expect(run(nodes, { n: '' })).toMatchObject({ valid: false, draft: '' })
  })

  it('orders numeric cells, selects by key and exposes the filtered count', () => {
    const table = {
      id: 'jobs',
      label: 'Jobs',
      kind: 'table',
      columns: [{ id: 'ms', label: 'Time', type: 'number' }],
      rows: [{ id: 'a', cells: [10] }, { id: 'b', cells: [2] }, { id: 'c', cells: [null] }],
      source: 'Sample',
    }
    const result = run([table], { jobs: { sort: 'ms' } })
    expect(result.nodes[0].rows.map(row => row.id)).toEqual(['b', 'a', 'c'])
    const filtered = run([table, metric('count', ['field', get('jobs'), 'count'])], { jobs: { selected: ['a'], filter: { column: 'ms', value: '2' } } })
    expect(filtered.nodes[0].rows).toEqual([table.rows[1]])
    expect(filtered.draft).toContain('Jobs: a\ncount: 1')
    expect(run([table], { jobs: { selected: ['unknown'] } })).toHaveProperty('error')
  })
})

describe('interactive reply revisions', () => {
  const count = {
    id: 'n',
    label: 'Count',
    kind: 'number',
    min: 0,
    max: 10,
    value: 3,
  }
  it('keeps controls while a chart input is empty, then recovers', () => {
    const chart = {
      id: 'trend',
      label: 'Counts',
      kind: 'chart',
      plot: 'line',
      source: 'Example',
      columns: [{ id: 'x', type: 'string', label: 'Name' }, { id: 'y', type: 'number', label: 'Value' }],
      rows: [{ id: 'a', cells: ['A', get('n')] }],
    }
    const empty = run([count, chart], { n: '' })
    expect(empty.nodes[0].value).toBeNull()
    expect(empty.errors.trend).toBe('Missing input')
    expect(empty.draft).toBe('')
    expect(run([count, chart], { n: '6' }).nodes[1].rows[0].cells).toEqual(['A', 6])
  })
  it('validates authored defaults even when an edit replaces one', () => {
    expect(run([{ ...count, value: 20 }], { n: 2 }).error).toContain('initial number')
    expect(run([{
      kind: 'input',
      id: 's',
      label: 'Name',
      value: 'a\nb',
    }], { s: 'x' }).error).toContain('textarea')
  })
  it('checks both branches without evaluating arithmetic faults in an unused alternative', () => {
    const select = alternative => run([metric('result', ['if', false, alternative, 0])])
    expect(select(['+', 1, '2']).error).toContain('nodes[0].value[2][2]')
    expect(select('wrong type').error).toContain('matching branch types')
    expect(select(['/', 1, 0])).toMatchObject({ valid: true, draft: 'Example\nresult: 0' })
  })
  it('rejects unreachable required choices', () => {
    const choice = {
      id: 'm',
      kind: 'multi',
      label: 'Scope',
      options: [{ id: 'x', label: 'X' }],
      required: true,
    }
    expect(run([{ ...choice, max: 0 }]).error).toContain('at least one')
    expect(run([{
      ...choice,
      kind: 'radio',
      disabled: true,
      help: 'Not available',
    }]).error).toContain('disabled')
  })
})

describe('interactive reply type and display boundaries', () => {
  const count = {
    kind: 'number',
    label: 'Count',
    id: 'n',
    min: 100,
    max: 200,
    value: 100,
  }
  it('lets a dependent label wait for a number in progress', () => {
    const nodes = [count, { ...metric('m', 10), label: ['if', ['gt', get('n'), 150], 'Large', 'Small'] }]
    for (const n of ['', '1', '16']) {
      const result = run(nodes, { n })
      expect(result.valid).toBe(false)
      expect(result.nodes[1].label).toBe('—')
    }

    expect(run(nodes, { n: '162' }).nodes[1].label).toBe('Large')
  })
  it('rejects off-step edits independently of scale', () => {
    const scale = {
      ...count,
      value: 0,
      min: 0,
      max: 10000000,
      step: 10000000,
    }
    expect(run([scale], { n: 1 }).valid).toBe(false)
    expect(run([scale], { n: 10000000 }).valid).toBe(true)
  })
  it('rejects invalid operand types even for initially unanswered fields', () => {
    const field = {
      kind: 'radio',
      id: 'pick',
      label: 'Pick',
      required: true,
      options: [{ id: 'x', label: 'X' }],
    }
    expect(run([field, metric('m', ['+', get('pick'), 1])]).error).toContain('nodes[1].value[1]')
    expect(run([{ ...metric('m', 1), max: get('unknown') }]).error).toContain('nodes[0].max')
  })
  it('retains the conclusion even after the rendering limit', () => {
    const block = `\`\`\`cairn-ui\n${fixture}\n\`\`\`\n`
    const result = preview({ text: `${block.repeat(9)}Conclusion` })
    expect(result.parts.filter(p => p.source)).toHaveLength(8)
    expect(result.snapshot).toMatch(/Conclusion$/)
    expect(result.snapshot).not.toContain('cairn-ui')
  })
})

describe('reactive reply updates', () => {
  const scale = {
    kind: 'slider',
    id: 'scale',
    label: 'Price',
    min: 0.2,
    max: 0.3,
    step: 0.1,
    value: 0.3,
  }
  it('uses the same exact decimal scale for bounds and edits', () => {
    expect(run([scale], { scale: '0,2' })).toMatchObject({ valid: true, draft: 'Example\nPrice: 0.2' })
    expect(run([scale], { scale: 0.25 }).valid).toBe(false)
  })
  it('checks properties even when the initial value is null', () => {
    const field = {
      kind: 'select',
      id: 'pick',
      label: 'Pick',
      options: [{ id: 'x', label: 'Option' }],
    }
    const hidden = { ...scale, visible: get('pick') }
    expect(run([field, hidden]).error).toContain('nodes[1].visible')
  })
  it('preserves the fallback of an unfamiliar format and identifier', () => {
    const text = '```cairn-ui\n{"version":2,"id":"2026-sales","summary":"Summary"}\n```'
    expect(preview({ text }).snapshot).toBe('Summary')
  })
  it('recomputes only changed inputs and dependent bindings, never reusing an old revision', () => {
    const source = JSON.stringify({
      version: 1,
      id: 'memo',
      summary: 'Example',
      nodes: [
        scale,
        metric('twice', ['*', get('scale'), 2]),
        metric('delta', ['-', 1, get('twice')]),
        { kind: 'textarea', id: 'notes', label: 'Notes' },
      ],
    })
    let result = preview({ source, memo: {} })
    expect(result.memo.evaluated).toEqual(['scale', 'twice', 'delta', 'notes'])
    result = preview({ source, memo: result.memo, values: { notes: 'x' } })
    expect(result.memo.evaluated).toEqual(['notes'])
    const values = { notes: 'x', scale: 0.2 }
    result = preview({ source, memo: result.memo, values })
    expect(result.memo.evaluated).toEqual(['scale', 'twice', 'delta'])
    expect(result.draft).toContain('delta: 0.6')
    expect(result.nodes).toEqual(preview({ source, values }).nodes)
    const updated = source.replace('Example', 'Revision')
    expect(preview({ source: updated, values, memo: result.memo }).memo.evaluated).toHaveLength(4)
  })
})

describe('authoring feedback and units', () => {
  it('validates references in inactive controls', () => {
    const show = { kind: 'toggle', label: 'Show', id: 'show' }
    const jump = {
      kind: 'jump',
      label: 'Go',
      id: 'go',
      visible: get('show'),
      target: 'missing',
    }
    expect(run([show, jump]).error).toContain('nodes[1].target')
  })

  it('reports the exact option and column, including hidden choices', () => {
    const one = { id: 'a', label: 'A' }
    const options = second => run([{
      id: 's',
      kind: 'radio',
      label: 'Choice',
      options: [one, second],
    }])
    expect(options(one).error).toContain('nodes[0].options[1].id')
    expect(options({ id: 'b', label: 'B', foo: true }).error).toContain('nodes[0].options[1].foo')
    const columns = [
      { id: 'name', type: 'string', label: 'Name' },
      {
        id: 'cost',
        type: 'number',
        label: 'Cost',
        unit: 'EUR',
      },
      {
        id: 'time',
        type: 'number',
        label: 'Duration',
        unit: 'min',
      },
    ]
    const rows = [{ id: 'a', cells: ['A', 4, 10] }]
    const chart = {
      id: 'sum',
      kind: 'chart',
      plot: 'stacked',
      label: 'Jobs',
      source: 'Example',
      columns,
      rows,
    }
    expect(run([chart]).error).toContain('nodes[0].columns[2].unit')
  })

  it('does not interpolate an unanswered selection as literal null', () => {
    const pick = {
      kind: 'radio',
      label: 'Plan',
      id: 'plan',
      options: [{ id: 'small', label: 'Small' }],
    }
    const nodes = [pick, metric('result', ['concat', 'Selected ', get('plan')])]
    expect(run(nodes)).toMatchObject({ valid: false, draft: '' })
    expect(run(nodes, { plan: 'small' }).draft).toContain('Selected small')
  })
})

describe('value-dependent failures', () => {
  const count = {
    kind: 'number',
    label: 'Count',
    id: 'n',
    min: 0,
    max: 10,
    value: 0,
  }
  it('keeps errors in visibility expressions and suppresses intentionally hidden constraints', () => {
    const conditional = { ...metric('m', 10), visible: ['gt', ['/', 1, get('n')], 2] }
    expect(run([count, conditional])).toMatchObject({ valid: false, draft: '', errors: { m: 'Division by zero' } })
    expect(run([count, conditional], { n: 1 }).valid).toBe(true)
  })

  it('does not execute invalid dynamic precision in the unused branch', () => {
    const rounded = ['round', 10.12, get('n')]
    const calculated = ['if', ['gt', get('n'), 6], 12, rounded]
    expect(run([count, metric('m', calculated)], { n: 7 }).draft).toContain('m: 12')
    expect(run([count, metric('m', rounded)], { n: 7 })).toMatchObject({ valid: false, draft: '' })
  })

  it('reports the offending property on an invalid document', () => {
    expect(run([{ ...count, value: 40 }]).error).toContain('nodes[0].value')
    expect(run([{ ...count, kind: 'unknown' }]).error).toContain('nodes[0].kind')
    expect(run([{ ...count, id: '42' }]).error).toContain('nodes[0].id')
  })
})

describe('mixed prose and revisions', () => {
  it('resolves late references across a preview without copying definitions twice', () => {
    const text = `See [source][docs].\n\n\`\`\`cairn-ui\n${fixture}\n\`\`\`\n\n[docs]: https://example.com/doc`
    const result = preview({ text })
    expect(result.parts[0].text).toContain('[docs]: https://example.com/doc')
    expect(result.snapshot.match(/https:/g)).toHaveLength(1)
    expect(preview({ text: text.replace('[docs]:', '```md\n[docs]:') }).parts[0].text).not.toContain('https:')
  })
  it('does not silently retain edits in a newly locked field', () => {
    const count = {
      kind: 'number',
      id: 'n',
      label: 'Count',
      min: 0,
      max: 10,
      value: 3,
    }
    const document = node => JSON.stringify({
      version: 1,
      id: 'example',
      summary: 'Test',
      nodes: [node],
    })
    const previous = document(count)
    const source = document({
      ...count,
      value: 4,
      disabled: true,
      help: 'Fixed',
    })
    expect(preview({ source, previous, values: { n: 5 } })).toHaveProperty('error')
    expect(preview({ source }).values.n).toBe(4)
  })
  it('supplies exact slider indices even with a large offset', () => {
    const scale = {
      kind: 'slider',
      id: 'n',
      label: 'Count',
      min: 100000000,
      max: 100000000.000001,
      value: 100000000,
      step: 0.000001,
    }
    expect(run([scale]).nodes[0].ticks).toBe(1)
  })
})
