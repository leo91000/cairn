import { describe, expect, it } from 'vitest'
import interactive from '../../packages/interactive/reply.js'

function run(nodes, values = {}, memo) {
  const source = JSON.stringify({
    version: 1,
    id: 'analysis',
    summary: 'Simulated',
    nodes,
  })
  return JSON.parse(interactive(JSON.stringify({ source, values, memo })))
}

function col(id, type = 'number', options = {}) {
  return {
    id,
    label: id,
    type,
    ...options,
  }
}

const rows = cells => cells.map((cells, i) => ({ id: `r${i}`, cells }))
const table = {
  kind: 'table',
  id: 'jobs',
  label: 'Jobs',
  source: 'Simulated',
  columns: [col('name', 'string'), col('ms')],
  rows: rows([['A', 3], ['B', 2], ['A', 9], ['C', 2]]),
}
const chart = plot => ({ ...table, kind: 'chart', plot })

function metric(id, value) {
  return {
    id,
    kind: 'metric',
    label: id,
    value,
  }
}

const values = expressions => run(expressions.map((expr, i) => metric(`answer${i}`, expr)))

describe('local grid and analysis', () => {
  it.each(['column', 'by', 'pivot'])('identifies a missing aggregate %s in the source or edits', (field) => {
    const aggregate = { op: 'sum', column: 'ms', [field]: 'missing' }
    expect(run([{ ...table, aggregate }]).error).toContain(`nodes[0].aggregate.${field}:`)
    expect(run([table], { jobs: { aggregate } }).error).toContain(`values.jobs.aggregate.${field}:`)
  })

  it('keeps pending changes out of formulas and linked views until committed', () => {
    const grid = { ...table, columns: [table.columns[0], col('ms', 'number', { editable: true, min: 0, max: 10 }), col('seconds', 'number', { formula: ['convert', ['cell', 'ms'], 'ms', 's'] })], rows: rows([['A', 3, null], ['B', 2, null]]) }
    const nodes = [grid, {
      id: 'time',
      kind: 'chart',
      plot: 'line',
      label: 'Time',
      from: 'jobs',
      link: 'jobs',
      linkedFilter: true,
    }]
    const change = { row: 'r0', column: 'ms', value: '7' }
    const invalid = { ...change, value: '11' }
    const preview = run(nodes, { jobs: { pending: [change] } }, {})
    expect(preview.valid).toBe(false)
    expect(preview.nodes[0].review).toEqual([{ ...change, valid: true, before: 3 }])
    expect(preview.nodes[1].rows[0].cells).toEqual(['A', 3, 0.003])
    const result = run(nodes, { jobs: { committed: [change], selected: ['r0'] } }, preview.memo)
    expect(result.valid).toBe(true)
    expect(result.nodes[1].rows).toEqual(rows([['A', 7, 0.007]]))
    expect(result.nodes[1].selected).toEqual(['r0'])
    expect(result.draft).toContain('"value":"7"')
    expect(run(nodes, { jobs: { pending: [invalid] } }).nodes[0].review[0].valid).toBe(false)
    for (const committed of [[invalid], [change, change], [{ ...change, column: 'seconds' }]])
      expect(run(nodes, { jobs: { committed } })).toHaveProperty('error')
    expect(run(nodes, { time: { selected: ['r0'] } })).toHaveProperty('error')
  })
  it('sorts stably and performs bounded left joins without matching nulls', () => {
    const transform = [{ op: 'sort', column: 'ms' }, { op: 'dedupe', column: 'name' }, {
      op: 'join',
      from: 'jobs',
      column: 'name',
      key: 'name',
      take: 'ms',
      as: 'cost',
    }]
    const right = {
      ...table,
      id: 'data',
      rows: rows([['A', 2], ['A', 1], ['B', 1], [null, null], ['D', null]]),
      transform,
    }
    const result = run([table, right])
    expect(result.nodes[1].rows.map(r => r.cells)).toEqual([['A', 1, 3], ['B', 1, 2], [null, null, null], ['D', null, null]])
    const search = {
      ...right,
      transform: [...transform, {
        op: 'filter',
        column: 'cost',
        test: 'gt',
        value: 1,
      }, { op: 'search', value: 'a' }],
    }
    expect(run([table, search]).nodes[1].rows.map(r => r.id)).toEqual(['r1'])
  })
  it('groups and pivots including null keys, retaining non-null sample counts', () => {
    const aggregate = {
      op: 'percentile',
      column: 'ms',
      p: 75,
      by: 'name',
      pivot: 'name',
    }
    const data = { ...table, aggregate, rows: [...table.rows, { id: 'empty', cells: [null, null] }] }
    const nodes = [data, metric('total', ['field', ['get', 'jobs'], 'result'])]
    const result = run(nodes)
    expect(result.nodes[0].analysis.headings).toEqual(['A', 'B', 'C', null])
    expect(result.nodes[0].analysis.groups[0].cells).toEqual([7.5, null, null, null])
    expect(result.nodes[1].value).toBe(4.5)
    expect(run(nodes, { jobs: { aggregate: { op: 'count', column: 'ms' } } }).nodes[1].value).toBe(4)
    expect(run([{ ...table, aggregate: { ...aggregate, p: -1 } }])).toHaveProperty('error')
  })
})
describe('explicit time and rate inputs', () => {
  const start = '2024-02-29T23:45:00Z'
  it('does calendar math across local midnight and validates calendar dates', () => {
    const expressions = [['dateAdd', start, 30, 'min'], ['duration', start, '2024-03-01T02:45+01:00', 'h'], ['dateGroup', start, '+01:00', 'day'], ['zoned', start, '-02:30'], ['convert', 1024, 'MiB', 'GiB']]
    expect(values(expressions).nodes.map(node => node.value)).toEqual(['2024-03-01T00:15:00.000Z', 2, '2024-03-01', '2024-02-29T21:15:00.000-02:30', 1])
    expect(values([['dateAdd', '2023-02-29T00:00Z', 1, 'd']]).valid).toBe(false)
    expect(values([['convert', 2, 'g', 'ft']])).toHaveProperty('error')
  })
  it('requires source, timestamp and a positive conversion rate', () => {
    const quote = {
      rate: 0.92,
      from: 'USD',
      to: 'EUR',
      at: start,
      source: 'Simulated',
    }
    expect(values([['exchange', 5, quote]]).nodes[0].value).toBe(4.6)
    for (const bad of [{ source: '' }, { at: 'today' }, { rate: 0 }]) {
      expect(values([['exchange', 5, { ...quote, ...bad }]])).toHaveProperty('error')
    }
  })
})
describe('accessible chart and graph geometry', () => {
  it.each(['histogram', 'distribution', 'box', 'waterfall', 'heatmap', 'funnel', 'treemap', 'composition', 'multiples', 'area', 'stacked', 'line', 'bar', 'sparkline'])('draws every sample in %s', (plot) => {
    const report = run([chart(plot)])
    expect(report.valid).toBe(true)
    const scene = report.nodes[0].scene
    const points = scene.marks.filter(m => m[1] >= 0)
    expect(points.map(m => m[1]).sort()).toEqual([0, 1, 2, 3])
    expect(points.every(mark => mark.slice(1).every(Number.isFinite))).toBe(true)
  })
  it('draws guides with tone 7, apart from the seven series tones and the danger tone', () => {
    const series = Array.from({ length: 7 }, (_, i) => col(`s${i}`))
    const wide = {
      ...chart('line'),
      targetLine: 5,
      columns: [col('x', 'string'), ...series],
      rows: rows([['A', ...series.map((_, i) => i)], ['B', ...series.map((_, i) => i + 1)]]),
    }
    const lines = run([wide]).nodes[0].scene.marks.filter(mark => mark[0] === 'l')
    // The zero axis, one line per series (tones 0–6) and the target in the danger tone 3.
    expect(lines.map(mark => mark[2])).toEqual([7, 0, 1, 2, 3, 4, 5, 6, 3])
    const panels = run([{ ...wide, plot: 'multiples', targetLine: undefined }]).nodes[0].scene.marks.filter(mark => mark[0] === 'l')
    expect(panels.filter(mark => mark[2] === 7)).toHaveLength(7)
    expect(panels.filter(mark => mark[2] !== 7).map(mark => mark[2])).toEqual([0, 1, 2, 3, 4, 5, 6])
    // Sequence lifelines and links outside the selection are guides too.
    const sequence = { ...chart('sequence'), edges: [['r0', 'r1']] }
    const lifelines = run([sequence]).nodes[0].scene.marks.filter(mark => mark[0] === 'l' && mark.length === 8)
    expect(lifelines.map(mark => mark[2])).toEqual([7, 7, 7, 7])
    const graph = { ...chart('graph'), edges: [['r0', 'r1'], ['r2', 'r3']] }
    const links = run([graph], { jobs: { selected: ['r0'] } }).nodes[0].scene.marks.filter(mark => mark[0] === 'l')
    expect(links.map(mark => mark[2])).toEqual([0, 7])
  })
  it('fills between bounds, draws targets and keeps at least one series visible', () => {
    const band = {
      ...chart('band'),
      targetLine: 12,
      columns: [col('x', 'string'), col('lo'), col('mid'), col('hi')],
      rows: rows([['A', 0, 2, 3], ['B', -1, 1, 9]]),
    }
    const { scene } = run([band]).nodes[0]
    expect(scene.marks.some(mark => mark[0] === 'p')).toBe(true)
    expect(scene.scale).toEqual([-1, 12])
    expect(run([{ ...band, plot: 'line' }], { jobs: { hidden: ['mid', 'hi'] } }).nodes[0].scene.scale).toEqual([-1, 12])
    expect(run([{ ...band, plot: 'line' }], { jobs: { hidden: ['lo', 'mid', 'hi'] } })).toHaveProperty('error')
  })
  it('uses the longest dependency chain and detects milestones and overlapping lanes', () => {
    const stamp = hour => `2024-05-01T0${hour}:00Z`
    const schedule = {
      ...chart('timeline'),
      zone: 'UTC',
      columns: ['name', 'start', 'end'].map(key => col(key, 'string')),
      rows: rows([['A', stamp(1), stamp(3)], ['B', stamp(1), stamp(5)], ['C', stamp(6), stamp(6)]]),
      edges: [['r0', 'r2'], ['r1', 'r2']],
    }
    const result = run([schedule]).nodes[0]
    expect(result.critical).toEqual(['r1', 'r2'])
    expect(result.scene.marks[0][5]).not.toBe(result.scene.marks[1][5])
    expect(result.scene.marks[2][0]).toBe('d')
    for (const plot of ['calendar', 'gantt'])
      expect(run([{ ...schedule, plot }]).valid).toBe(true)
    const cyclic = { ...schedule, edges: [...schedule.edges, ['r2', 'r0']] }
    expect(run([cyclic])).toHaveProperty('error')
    const transform = [{ op: 'search', value: 'absent' }]
    expect(run([{ ...cyclic, transform }]).error).toContain('nodes[0].edges: remove circular')
    expect(run([{ ...schedule, transform }]).valid).toBe(true)
  })
  it.each(['graph', 'architecture', 'sequence'])('collapses descendants and traces both directions in %s', (plot) => {
    const graph = { ...chart(plot), edges: [['r0', 'r1'], ['r1', 'r2']] }
    expect(run([graph], { jobs: { selected: ['r1'], trace: true } }).nodes[0].related).toEqual(['r0', 'r2'])
    expect(run([graph], { jobs: { collapsed: ['r0'] } }).nodes[0].rows.map(row => row.id)).toEqual(['r0', 'r3'])
  })
})

it('recovers after replacing a pivot that became too large following a local edit', () => {
  const grid = {
    ...table,
    columns: [col('key'), col('category', 'number', { editable: true }), col('cost')],
    rows: rows(Array.from({ length: 21 }, (_, i) => [i, i % 18, 1])),
    aggregate: {
      op: 'sum',
      column: 'cost',
      by: 'key',
      pivot: 'category',
    },
  }
  const committed = [18, 19].map(i => ({ row: `r${i}`, column: 'category', value: String(i) }))
  const initial = run([grid], {}, {})
  expect(initial.valid).toBe(true)
  const oversized = run([grid], { jobs: { committed } }, initial.memo)
  expect(oversized.errors.jobs).toContain('400')
  const result = run([grid], { jobs: { committed, aggregate: { op: 'sum', column: 'cost' } } }, oversized.memo)
  expect(result.nodes[0].analysis.total).toBe(21)
  expect(result.errors).toEqual({})
  expect(result.valid).toBe(true)
  expect(result.draft).toContain('category')
})

it('locks links to hidden selection owners without destroying personal edits', () => {
  const values = { jobs: { selected: ['r0'] } }
  const nodes = [
    {
      id: 'show',
      kind: 'toggle',
      label: 'Show table',
      value: true,
    },
    { ...table, visible: ['get', 'show'] },
    {
      id: 'detail',
      kind: 'table',
      label: 'Detail',
      from: 'jobs',
      link: 'jobs',
    },
  ]
  const visible = run(nodes, values, {})
  expect(visible.nodes.at(-1)).toMatchObject({ selection: ['r0'], locked: false })
  const hidden = run(nodes, { ...values, show: false }, visible.memo)
  expect(hidden.nodes.at(-1)).toMatchObject({ selection: [], locked: true })
  expect(JSON.parse(hidden.review.split('\n\n').at(-1)).selected).toEqual({})
  expect(run(nodes, values, hidden.memo).nodes.at(-1)).toMatchObject({ selection: ['r0'], locked: false })
})

it('points to named data in the source while keeping controls on the consuming node', () => {
  const jobs = { source: 'Tests', columns: [col('cost')], rows: rows([['bad']]) }
  const node = {
    kind: 'table',
    id: 'list',
    label: 'Results',
    dataset: 'jobs',
  }
  const doc = {
    version: 1,
    id: 'test',
    summary: 'Example',
    datasets: { jobs },
    nodes: [node],
  }
  const error = () => JSON.parse(interactive(JSON.stringify({ source: JSON.stringify(doc) }))).error
  expect(error()).toContain('datasets.jobs.rows[0].cells[0]:')
  jobs.rows[0].cells = [null]
  jobs.columns[0].formula = 'bad'
  expect(error()).toContain('datasets.jobs.columns[0].formula:')
  jobs.columns[0].formula = 5
  jobs.source = ''
  expect(error()).toContain('datasets.jobs.source:')
  jobs.source = 'Test'
  node.aggregate = { op: 'sum', column: 'missing' }
  expect(error()).toContain('nodes[0].aggregate.column:')
})

it('reports the exact authored entry for inspector paths and chart annotations', () => {
  for (const [kind, field] of [['sourceTree', 'files'], ['diff', 'hunks']]) {
    const node = {
      kind,
      id: 'changes',
      label: 'Changes',
      [field]: [{ path: 'a' }, { path: '' }],
    }
    expect(run([node]).error).toContain(`nodes[0].${field}[1].path:`)
  }

  const annotations = [{ row: 'r0', label: 'One' }, { row: 'missing', label: 'Two' }]
  expect(run([{ ...chart('line'), annotations }]).error).toContain('nodes[0].annotations[1].row:')
})

it('points to nested field definitions and individual edge endpoints', () => {
  const fields = ['a', 'b', 'c'].map(id => ({ id, label: id }))
  fields[2].label = ''
  expect(run([{
    kind: 'repeat',
    id: 'list',
    label: 'List',
    fields,
  }]).error).toContain('nodes[0].fields[2].label:')
  const edges = [['r0', 'r1'], ['r1', 'absent']]
  expect(run([{ ...chart('graph'), edges }]).error).toContain('nodes[0].edges[1][1]:')
})

it.each([['date', '2026-02-29'], ['tags', 'a,a'], ['zone', 'UTC+20:00'], ['color', 'green'], ['time', '24:00']])('rejects invalid fixed %s defaults while allowing editable corrections', (format, value) => {
  const field = {
    kind: 'input',
    id: 'fixed',
    label: 'Default',
    format,
    value,
    help: 'Fixed',
  }
  expect(run([{ ...field, disabled: true }]).error).toContain('nodes[0].value:')
  expect(run([field])).toMatchObject({ valid: false, errors: { fixed: expect.any(String) } })
})
