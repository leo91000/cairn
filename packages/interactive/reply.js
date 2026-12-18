export default (function interactive(input) {
  // Static program shared by Vue, Compose and the two MCP surfaces. Keep this
  // self-contained and compatible with the Android interpreter. Inputs are data.
  const owns = (object, key) => Object.hasOwn(object, key)
  const record = value => value !== null && typeof value === 'object' && !Array.isArray(value)
  const number = value => typeof value === 'number' && Number.isFinite(value) && Math.abs(value) <= 1e12
  const dictionary = () => Object.create(null)
  const types = {
    layout: 'stack row grid wrap card tabs details',
    decoration: 'divider spacer',
    content: 'text heading quote badge code callout',
    output: 'metric bar progress',
    input: 'input textarea number slider checkbox toggle radio segmented select multi',
    data: 'chart table',
    other: 'list jump',
  }
  // Release switch shared by the two clients and headless previews. A disabled
  // component degrades its enclosing block, never the surrounding Markdown.
  const disabledComponents = []
  const limits = {
    nodes: 80,
    rows: 100,
    source: 16384,
    depth: 6,
  }
  const has = (words, token) => words.split(' ').includes(token)
  let summary = ''
  let path = 'request'

  function check(condition, message, property) {
    if (!condition)
      throw new Error(`${path}${property ? `.${property}` : ''}: ${message}`)
  }

  // Check depth before parsing, including on interpreters with recursive JSON readers.
  function parse(text, max) {
    check(typeof text === 'string' && text.length <= max, 'shorten the JSON')
    let depth = 0
    let quoted = false
    for (let i = 0; i < text.length; i++) {
      const c = text[i]
      if (quoted && c === '\\')
        i++
      else if (c === '"')
        quoted = !quoted
      else if (!quoted && (c === '[' || c === '{'))
        check(++depth <= 40, 'reduce nesting')
      else if (!quoted && (c === ']' || c === '}'))
        depth--
    }

    try {
      return JSON.parse(text)
    }
    catch {
      throw new Error(`${path}: supply valid JSON`)
    }
  }

  function string(value, max, empty, property) {
    // eslint-disable-next-line no-control-regex
    check(typeof value === 'string' && (empty || value.trim()) && value.length <= max && !/[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u202A-\u202E\u2066-\u2069]/.test(value), `use plain text up to ${max} characters`, property)
    return value
  }

  function id(value, property) {
    check(typeof value === 'string' && /^[a-z]\w{0,39}$/.test(value) && !owns(Object.prototype, value), 'use a unique short identifier starting with a lowercase letter', property)
    return value
  }

  function known(object, allowed) {
    for (const key of Object.keys(object)) {
      if (!has(allowed, key)) {
        path += `.${key.slice(0, 40)}`
        check(false, 'remove unexpected property')
      }
    }
  }

  // Only top-level agent reply fences opt in. Respect longer backtick and
  // tilde examples, and leave all other Markdown to the existing renderer.
  function parts(text) {
    if (!text.includes('```cairn-ui'))
      return { parts: [{ text }], snapshot: text }
    const result = []
    let snapshot = ''
    const ids = dictionary()
    let start = 0
    let marker = ''
    let open = -1
    let body = 0
    let blocks = 0
    let displayEnd = -1
    const fences = /(?:^|(?<=\n)) {0,3}(`{3,}|~{3,})([^\n]*)/g

    function add(end, pending) {
      snapshot += text.slice(start, open)
      if (open > start && blocks < 8)
        result.push({ text: text.slice(start, open) })
      if (blocks >= 8) {
        snapshot += '[Interactive reply]'
        return
      }

      const source = text.slice(body, end).replace(/\r\n/g, '\n').replace(/\n$/, '')
      let key = ''
      let description = ''
      try {
        const doc = parse(source, limits.source)
        description = string(doc.summary, 500, false, 'summary')
        key = id(doc.id, 'id')
      }
      catch { /* Incomplete or invalid blocks still get a source fallback. */ }

      if (!key || owns(ids, key))
        key = `#${blocks}`
      ids[key] = true
      snapshot += description || '[Interactive reply]'
      result.push({
        source,
        id: key,
        summary: description,
        pending,
      })
      blocks++
    }

    for (const match of text.matchAll(fences)) {
      const end = match.index + match[0].length
      if (marker) {
        if (match[1][0] === marker[0] && match[1].length >= marker.length && !match[2].trim()) {
          marker = ''
          if (open >= 0) {
            add(match.index, false)
            open = -1
            start = end
            if (blocks === 8 && displayEnd === -1)
              displayEnd = end
          }
        }
      }
      else {
        marker = match[1]
        if (/^```cairn-ui[ \t\r]*$/.test(match[0])) {
          open = match.index
          body = end + 1
        }
      }
    }

    if (open >= 0) {
      add(text.length, true)
    }
    else if (start < text.length) {
      snapshot += text.slice(start)
      if (displayEnd < 0)
        result.push({ text: text.slice(start) })
    }

    if (displayEnd >= 0 && displayEnd < text.length) {
      result.push({ text: text.slice(displayEnd) })
    }

    if (blocks && text.includes(']:')) {
      // The native Markdown renderers receive separate prose fragments.
      // Carry reference definitions across boundaries, leaving copied text
      // untouched and ignoring examples inside code fences.
      let definitions = ''
      for (const part of result) {
        if (!part.text)
          continue
        let code = ''
        for (const line of part.text.split('\n')) {
          const delimiter = /^ {0,3}(`{3,}|~{3,})(.*)/.exec(line)
          if (delimiter) {
            if (!code)
              code = delimiter[1]
            else if (delimiter[1][0] === code[0] && delimiter[1].length >= code.length && !delimiter[2].trim())
              code = ''
          }
          else if (!code && definitions.length + line.length < 16384 && /^ {0,3}\[[^\]\n]+\]:[ \t]*(?:<[^<>\n]+>|[^\s<>]+)(?:[ \t]+(?:"[^"]*"|'[^']*'|\([^()]*\)))?[ \t\r]*$/.test(line)) {
            definitions += `${line}\n`
          }
        }
      }

      if (definitions) {
        for (const part of result) {
          if (part.text && part.text.includes('['))
            part.text = `${definitions}\n${part.text}`
        }
      }
    }

    return { parts: result, snapshot }
  }

  // Compare authored controls, never their current answers. IDs alone do
  // not distinguish a repurposed field from an edit to explanatory prose.
  function signatures(doc) {
    const signatures = dictionary()

    function visit(nodes) {
      check(Array.isArray(nodes), 'reset incompatible edits')
      for (const node of nodes) {
        const key = id(node.id, 'id')
        if (has(types.input, node.kind) || has(types.data, node.kind)) {
          signatures[key] = JSON.stringify([
            node.kind,
            node.label,
            node.options,
            node.unit,
            node.min,
            node.max,
            node.step,
            node.required,
            node.disabled,
            node.rows,
            node.columns,
            node.validate,
          ])
        }

        if (node.children)
          visit(node.children)
      }
    }

    visit(doc.nodes)
    return signatures
  }

  const values = dictionary()
  const errors = dictionary()
  // This cache travels only between a mounted client and the evaluator,
  // never in Markdown, an authored document or an MCP response.
  let previous
  let memo
  let reads
  const changed = dictionary()
  const variables = dictionary()
  const bindings = dictionary()
  const seen = dictionary()
  const targets = []
  const anchors = dictionary()
  const draft = []
  let edits
  let disabled
  let current
  let budget = 2048
  let count = 0
  let rowsLeft = 200

  function issue(message) {
    if (!errors[current])
      errors[current] = message
    return null
  }

  // Check bindings independently of the current selection. Required options
  // are intentionally null when first rendered but still have a known type.
  function inferred(x, depth = 0) {
    check(depth <= 12, 'simplify this expression')
    if (!Array.isArray(x))
      return x === null ? 'null' : typeof x
    const op = x[0]
    if (op === 'get') {
      check(owns(bindings, id(x[1])), 'reference an earlier input or binding')
      return bindings[x[1]]
    }

    const parent = path
    const args = x.slice(1).map((child, i) => {
      path = `${parent}[${i + 1}]`
      return inferred(child, depth + 1)
    })
    path = parent

    function requireType(index, allowed) {
      if (args[index] !== 'null' && !has(allowed, args[index])) {
        path += `[${index + 1}]`
        check(false, `use ${allowed === 'number' ? 'numeric operands' : allowed}`)
      }
    }

    if (op === 'if') {
      requireType(0, 'boolean')
      check(args[1] === args[2] || args[1] === 'null' || args[2] === 'null', 'use matching branch types')
      return args[1] === 'null' ? args[2] : args[1]
    }

    if (op === 'field') {
      requireType(0, 'record')
      check(has('selected count total', x[2]), 'use an existing table field')
      return x[2] === 'selected' ? 'list' : 'number'
    }

    if (op === 'length') {
      requireType(0, 'string list')
      return 'number'
    }

    if (op === 'concat') {
      requireType(0, 'number boolean string')
      requireType(1, 'number boolean string')
      return 'string'
    }

    if (op === 'eq')
      return 'boolean'
    if (has('not and or', op)) {
      requireType(0, 'boolean')
      if (op !== 'not')
        requireType(1, 'boolean')
      return 'boolean'
    }

    requireType(0, 'number')
    requireType(1, 'number')
    return has('gt lt', op) ? 'boolean' : 'number'
  }

  function evaluate(binding, expected, property) {
    const parent = path
    if (property)
      path += `.${property}`
    const type = inferred(binding)
    check((type === 'null' && !property) || has(expected, type), `expected ${expected}`)
    const result = expr(binding)
    path = parent
    return result
  }

  // Expressions form a DAG in document order. No user-defined calls, implicit
  // coercion, property traversal on prototypes or repeated expansion of a tree.
  function expr(x, depth = 0, skip = false) {
    check(--budget >= 0 && depth <= 12, 'simplify this expression')
    if (x === null || typeof x === 'boolean' || number(x))
      return x
    if (typeof x === 'string')
      return string(x, 512, true)
    check(Array.isArray(x) && x.length >= 2 && x.length <= 4, 'use a literal or [operator, ...arguments]')
    const op = x[0]
    if (op === 'get') {
      check(x.length === 2 && owns(variables, id(x[1])), 'reference an earlier input or binding')
      if (reads && x[1] !== current)
        reads[x[1]] = true
      return variables[x[1]]
    }

    if (op === 'if') {
      check(x.length === 4, 'if needs a boolean and two branches')
      const condition = expr(x[1], depth + 1, skip)
      // Check names, arities and limits in *both* branches at authoring time.
      const parent = path
      path = `${parent}[2]`
      const yes = expr(x[2], depth + 1, skip || !condition)
      path = `${parent}[3]`
      const no = expr(x[3], depth + 1, skip || !!condition)
      path = parent
      check(yes === null || no === null || typeof yes === typeof no, 'use matching branch types')
      if (condition === null)
        return skip ? null : issue('Missing input')
      check(typeof condition === 'boolean', 'if needs a boolean condition')
      return condition ? yes : no
    }

    check(has('+ - * / min max lt gt round eq and or concat field not length', op), 'use a supported operator')
    check(x.length === (has('not length', op) ? 2 : 3), 'check the operator argument count')
    const parent = path
    const args = x.slice(1).map((item, index) => {
      path = `${parent}[${index + 1}]`
      return expr(item, depth + 1, skip)
    })
    path = parent
    const a = args[0]
    const b = args[1]
    if (op !== 'eq' && args.includes(null))
      return skip ? null : issue('Missing input')
    if (op === 'not' || op === 'length') {
      if (op === 'length') {
        check(Array.isArray(a) || typeof a === 'string', 'length needs a string or list')
        return a.length
      }

      check(typeof a === 'boolean', 'not needs a boolean')
      return !a
    }

    if (op === 'field') {
      check(record(a) && owns(a, id(b)), 'choose a declared field')
      return a[b]
    }

    if (op === 'eq')
      return a === b
    if (op === 'and' || op === 'or') {
      check(typeof a === 'boolean' && typeof b === 'boolean', 'use boolean operands')
      return op === 'and' ? a && b : a || b
    }

    if (op === 'concat') {
      check(!record(a) && !record(b) && !Array.isArray(a) && !Array.isArray(b), 'concatenate scalars')
      const value = String(a) + String(b)
      if (value.length > 512)
        return skip ? null : issue('Out of range')
      return value
    }

    if (!number(a) || !number(b)) {
      path += number(a) ? '[2]' : '[1]'
      check(false, 'use numeric operands')
    }

    let n
    switch (op) {
      case 'lt': return a < b
      case 'gt': return a > b
      case '+': n = a + b
        break
      case '-': n = a - b
        break
      case '*': n = a * b
        break
      case '/':
        if (!b)
          return skip ? null : issue('Division by zero')
        n = a / b
        break
      case 'max': n = Math.max(a, b)
        break
      case 'min': n = Math.min(a, b)
        break
      default: {
        if (!Number.isInteger(b) || b < 0 || b > 6) {
          if (Array.isArray(x[2]))
            return skip ? null : issue('Out of range')
          check(false, 'round to 0 through 6 decimal places')
        }

        const scale = 10 ** b
        n = Math.round(a * scale) / scale
      }
    }

    return number(n) ? Math.round(n * 1e6) / 1e6 : (skip ? null : issue('Out of range'))
  }

  // During an edit, a missing value is a field error, not a document
  // error. Keep dependent components mounted while the user is typing.
  function boundText(binding, max, property) {
    const value = evaluate(binding, 'string', property)
    if (value === null || (typeof value === 'string' && !value.trim() && Array.isArray(binding))) {
      issue('Missing input')
      return '—'
    }

    if (value.length > max && Array.isArray(binding)) {
      issue('Out of range')
      return '—'
    }

    return string(value, max, false, property)
  }

  function choices(list, max, property) {
    const parent = path
    path += `.${property}`
    check(Array.isArray(list) && list.length > 0 && list.length <= max, `provide 1 to ${max} entries`)
    const keys = dictionary()
    for (const [index, entry] of list.entries()) {
      path = `${parent}.${property}[${index}].id`
      check(record(entry) && !owns(keys, id(entry.id)), 'use unique entry IDs')
      keys[entry.id] = true
    }

    path = parent
    return keys
  }

  function field(node, out) {
    const kind = node.kind
    const key = out.id
    const edited = owns(edits, key)
    if (node.disabled === true)
      check(!node.required && node.validate === undefined && (kind !== 'multi' || !node.min), 'remove constraints from a permanently disabled input', 'disabled')
    if (node.validate !== undefined)
      string(node.message, 160, false, 'message')
    if (node.message !== undefined)
      check(node.validate !== undefined, 'provide a validation rule', 'message')
    let value = edited ? edits[key] : node.value
    if (kind === 'toggle' || kind === 'checkbox') {
      if (value === undefined)
        value = false
      check(node.value === undefined || typeof node.value === 'boolean', 'supply a boolean default', 'value')
      check(typeof value === 'boolean', 'supply a boolean', 'value')
    }
    else if (kind === 'number' || kind === 'slider') {
      const min = node.min
      const max = node.max
      const step = node.step === undefined ? 1 : node.step
      check(number(min), 'set a minimum', 'min')
      check(number(max) && max > min, 'choose a maximum above the minimum', 'max')
      check(number(step) && step > 0, 'use a positive step', 'step')
      out.min = min
      out.max = max
      out.step = step
      if (typeof value === 'string' && edited)
        value = /^-?\d+(?:[.,]\d+)?$/.test(value) ? Number(value.replace(',', '.')) : null
      // Compare integer micro-units, never a tolerance proportional to the
      // scale. A large step must not make unrelated numbers acceptable.
      const micros = n => Math.round(n * 1e6)
      const exact = n => number(n) && Number.isSafeInteger(micros(n)) && micros(n) / 1e6 === n
      check(exact(min), 'use at most six places', 'min')
      check(exact(max) && Number.isSafeInteger(micros(max) - micros(min)), 'use at most six places and a smaller range', 'max')
      check(exact(step), 'use at most six places', 'step')
      const span = micros(max) - micros(min)
      check(micros(step) <= span && span / micros(step) <= 10000, 'choose one to 10000 intervals', 'step')
      out.ticks = Math.floor(span / micros(step))
      const onScale = n => exact(n) && n >= min && n <= max && (micros(n) - micros(min)) % micros(step) === 0

      check(onScale(node.value), 'supply an initial number on the scale', 'value')
      if (!onScale(value)) {
        value = issue('Choose a number on the scale')
      }
    }
    else if (kind === 'input' || kind === 'textarea') {
      const initial = string(node.value === undefined ? '' : node.value, 1000, true, 'value')
      value = edited ? string(value, 1000, true, 'value') : initial
      if (kind === 'input')
        check(!/[\n\r\u2028\u2029]/.test(initial + value), 'use textarea for multiple lines', 'value')
    }
    else {
      const options = choices(node.options, 20, 'options')
      const parent = path
      for (const [index, option] of node.options.entries()) {
        const here = `${parent}.options[${index}]`
        path = here
        known(option, 'label id recommended')
        path = `${here}.label`
        string(option.label, 120)
        path = `${here}.recommended`
        check(option.recommended === undefined || typeof option.recommended === 'boolean', 'mark recommendations with a boolean')
      }

      path = parent
      out.options = node.options
      check(node.value === undefined, 'leave choices unselected', 'value')
      if (kind === 'multi') {
        const min = node.min === undefined ? 0 : node.min
        const max = node.max === undefined ? node.options.length : node.max
        check(Number.isInteger(min) && min >= 0 && min <= node.options.length, 'check choice bounds', 'min')
        check(Number.isInteger(max) && min <= max && max <= node.options.length, 'check choice bounds', 'max')
        check(!node.required || max > 0, 'allow at least one choice when required', 'max')
        value = value === undefined ? [] : value
        check(Array.isArray(value) && value.every((v, i) => typeof v === 'string' && owns(options, v) && value.indexOf(v) === i), 'select unique options', 'value')
        out.min = min
        out.max = max
        if (value.length < min || value.length > max)
          issue(`Choose ${min}–${max} options`)
      }
      else {
        value = value === undefined ? null : value
        check(value === null || (typeof value === 'string' && owns(options, value)), 'select a listed option', 'value')
      }
    }

    out.required = !!node.required
    const empty = value === false || value === null || (typeof value === 'string' && !value.trim()) || (Array.isArray(value) && !value.length)
    if (node.required && empty)
      issue('Required')
    bindings[key] = has('slider number', kind) ? 'number' : has('toggle checkbox', kind) ? 'boolean' : kind === 'multi' ? 'list' : 'string'
    values[key] = value
    variables[key] = value
    out.value = value
  }

  function dataset(node, out) {
    const keys = choices(node.columns, 8, 'columns')
    const chart = node.kind === 'chart'
    check(chart || node.plot === undefined, 'plot needs a chart', 'plot')
    if (chart) {
      check(has('bar stacked line area sparkline scatter', node.plot), 'choose a supported plot', 'plot')
      check(node.columns.length >= 2, 'include X and Y columns', 'columns')
      out.plot = node.plot
    }

    const rowKeys = choices(node.rows, limits.rows, 'rows')
    rowsLeft -= node.rows.length
    check(rowsLeft >= 0, 'use at most 200 rows per block', 'rows')
    out.source = string(node.source, 300, false, 'source')
    out.columns = node.columns
    const location = path
    node.columns.forEach((column, i) => {
      const here = `${location}.columns[${i}]`
      path = here
      known(column, 'type id label unit')
      path = `${here}.label`
      string(column.label, 80)
      path = `${here}.unit`
      if (column.unit !== undefined)
        string(column.unit, 24)
      if (chart && i > 1)
        check(column.unit === node.columns[1].unit, 'use the same unit for each series')
      path = `${here}.type`
      check(column.type === 'number' || (column.type === 'string' && (!chart || (i === 0 && node.plot !== 'scatter'))), 'declare numeric series and numeric scatter X')
    })
    path = location
    const state = owns(edits, node.id) ? edits[node.id] : {}
    check(record(state), 'provide table controls')
    known(state, 'query sort descending selected filter')
    if (state.query !== undefined)
      string(state.query, 200, true)
    if (state.filter !== undefined) {
      check(record(state.filter) && owns(keys, id(state.filter.column)), 'choose an existing filter column')
      known(state.filter, 'column value')
      string(state.filter.value, 200, true)
    }

    if (state.sort !== undefined)
      check(owns(keys, id(state.sort)), 'choose an existing sort column')
    if (state.descending !== undefined)
      check(typeof state.descending === 'boolean', 'supply a sort direction')
    const selected = state.selected === undefined ? [] : state.selected
    check(Array.isArray(selected) && selected.length <= node.rows.length && selected.every((v, i) => typeof v === 'string' && owns(rowKeys, v) && selected.indexOf(v) === i), 'select unique rows')
    const columns = node.columns.map(column => column.id)
    const filter = state.filter
    const query = (state.query || '').toLowerCase()
    const rows = node.rows.map((row, i) => {
      const parent = path
      path += `.rows[${i}]`
      known(row, 'id cells')
      check(Array.isArray(row.cells) && row.cells.length === columns.length, 'match column count', 'cells')
      const cells = row.cells.map((cell, j) => {
        path = `${parent}.rows[${i}].cells[${j}]`
        const value = evaluate(cell, node.columns[j].type)
        if (value === null && chart)
          return issue('Missing input')
        if (chart && j > 0 && value < 0)
          return issue('Out of range')
        return value
      })
      path = parent
      return { id: row.id, cells }
    })
    out.rows = rows.filter(row =>
      (!filter || String(row.cells[columns.indexOf(filter.column)]) === filter.value)
      && (!query || row.cells.some(cell => String(cell).toLowerCase().includes(query))))
    if (state.sort) {
      const index = columns.indexOf(state.sort)
      out.rows.sort((a, b) => {
        const left = a.cells[index]
        const right = b.cells[index]
        if (left === right)
          return 0
        if (left === null || right === null)
          return left === null ? 1 : -1
        return (left < right ? -1 : 1) * (state.descending ? -1 : 1)
      })
    }

    out.total = rows.length
    out.value = state
    values[node.id] = state
    bindings[node.id] = 'record'
    variables[node.id] = { selected, count: out.rows.length, total: rows.length }
  }

  const props = {
    layout: 'children columns',
    decoration: '',
    content: '',
    output: 'value unit max detail',
    input: 'value unit required min max step options validate message',
    data: 'columns rows source plot',
    other: 'target items',
  }

  function renderNode(node, group, key, kind, shown, here) {
    const out = { id: key, kind, label: '' }
    const show = node.visible === undefined ? true : (evaluate(node.visible, 'boolean', 'visible') ?? !!errors[key])
    check(typeof show === 'boolean', 'use boolean visibility', 'visible')
    const active = show && shown
    if (node.label !== undefined || !has('layout decoration', group))
      out.label = boundText(node.label, 512, 'label')
    if (node.help !== undefined)
      out.help = string(node.help, 200, false, 'help')
    if (node.tone !== undefined) {
      out.tone = evaluate(node.tone, 'string', 'tone') ?? 'neutral'
      if (!has('neutral accent warning', out.tone)) {
        check(Array.isArray(node.tone), 'use a semantic tone', 'tone')
        issue('Out of range')
        out.tone = 'neutral'
      }
    }

    if (node.disabled !== undefined) {
      check(node.help !== undefined, 'explain the disabled state in help', 'help')
      out.disabled = evaluate(node.disabled, 'boolean', 'disabled') ?? true
      check(typeof out.disabled === 'boolean', 'use a boolean disabled flag', 'disabled')
    }

    if (node.unit !== undefined)
      out.unit = string(node.unit, 24, false, 'unit')
    if (group === 'layout') {
      check(kind === 'grid' || node.columns === undefined, 'columns needs a grid', 'columns')
      if (kind === 'grid') {
        check(Number.isInteger(node.columns) && node.columns >= 1 && node.columns <= 4, 'use one to four columns', 'columns')
        out.columns = node.columns
      }

      if (kind === 'tabs')
        check(Array.isArray(node.children) && node.children.every(child => record(child) && has(types.layout, child.kind) && child.label), 'label each tab container', 'children')
    }
    else if (group === 'input') {
      if (node.required !== undefined)
        check(typeof node.required === 'boolean', 'use a boolean required flag', 'required')
      field(node, out)
      if (node.validate !== undefined) {
        const pass = evaluate(node.validate, 'boolean', 'validate') ?? false
        check(typeof pass === 'boolean', 'supply a boolean validation rule')
        if (!pass)
          issue(string(node.message, 160, false, 'message'))
      }
    }
    else if (group === 'output') {
      path = `${here}.value`
      const value = evaluate(node.value, kind === 'metric' ? 'string number' : 'number')
      path = here
      if (value === null)
        issue('Missing input')
      check(number(value) || value === null || (kind === 'metric' && typeof value === 'string'), 'provide a numeric value or text metric', 'value')
      if (kind !== 'metric') {
        path = `${here}.max`
        out.max = evaluate(node.max, 'number')
        path = here
        if (!number(out.max) || out.max <= 0 || value < 0 || value > out.max) {
          issue('Out of range')
          out.max = 1
        }
      }

      out.value = errors[key] ? null : value
      if (node.detail !== undefined)
        out.detail = boundText(node.detail, 200, 'detail')
      bindings[key] = inferred(node.value)
      variables[key] = out.value
    }
    else if (group === 'data') {
      dataset(node, out)
    }
    else if (kind === 'jump') {
      out.target = id(node.target, 'target')
    }
    else if (kind === 'list') {
      check(Array.isArray(node.items) && node.items.length > 0 && node.items.length <= 40, 'use a short list', 'items')
      out.items = node.items.map((item, i) => boundText(item, 200, `items[${i}]`))
    }

    return { out, active }
  }

  function build(nodes, parent, depth, shown) {
    path = parent
    check(depth <= limits.depth && Array.isArray(nodes) && nodes.length && nodes.length <= limits.nodes, 'use 1–80 nodes and at most six levels')
    const result = []
    nodes.forEach((node, index) => {
      const here = `${parent}[${index}]`
      path = here
      check(record(node) && ++count <= limits.nodes, 'provide at most 80 nodes')
      const key = id(node.id, 'id')
      current = key
      check(!owns(seen, key), 'use a unique id', 'id')
      seen[key] = true
      const kind = node.kind
      const group = Object.keys(types).find(k => has(types[k], kind))
      check(group, 'choose a supported component', 'kind')
      check(!disabledComponents.includes(kind) && !disabled.includes(kind), 'component disabled', 'kind')
      known(node, `id kind label help visible disabled tone ${props[group]}`)
      if (node.max !== undefined && kind === 'metric') {
        path += '.max'
        check(false, 'remove max from metric')
      }

      if (node.target !== undefined && kind !== 'jump')
        check(false, 'target requires jump', 'target')
      if (node.items !== undefined && kind !== 'list')
        check(false, 'items requires list', 'items')
      if (node.disabled !== undefined)
        check(group === 'input' || group === 'data' || kind === 'jump', 'disable individual controls', 'disabled')
      if (group === 'input') {
        const numeric = has('slider number', kind)
        check(numeric || node.step === undefined, 'step needs a numeric field', 'step')
        check(numeric || kind === 'multi' || (node.min === undefined && node.max === undefined), 'bounds need a numeric field or multi')
        check(has('multi radio segmented select', kind) || node.options === undefined, 'options need a choice field', 'options')
      }

      const cached = previous?.entries[key]
      const reuse = cached && cached.shown === shown
        && JSON.stringify(edits[key]) === JSON.stringify(previous.edits[key])
        && cached.reads.every(input => !changed[input])

      let entry
      if (reuse) {
        entry = cached
        if (cached.error)
          errors[key] = cached.error
        if (cached.binding) {
          bindings[key] = cached.binding
          variables[key] = cached.variable
        }

        if (owns(cached, 'value'))
          values[key] = cached.value
      }
      else {
        reads = dictionary()
        const { out, active } = renderNode(node, group, key, kind, shown, here)
        entry = {
          out,
          active,
          shown,
          reads: Object.keys(reads),
          error: errors[key],
          binding: bindings[key],
          variable: variables[key],
          value: values[key],
        }
        if (!cached || JSON.stringify(cached.variable) !== JSON.stringify(entry.variable))
          changed[key] = true
        if (memo)
          memo.evaluated.push(key)
      }

      if (memo)
        memo.entries[key] = entry
      const { active } = entry
      const out = { ...entry.out }
      if (group === 'layout')
        out.children = build(node.children, `${here}.children`, depth + 1, active)
      if (kind === 'jump')
        targets.push({ out, here })
      if (active) {
        anchors[key] = true
        result.push(out)
        if (group === 'input' || group === 'output') {
          const value = out.value
          const selected = Array.isArray(value) ? value : [value]
          const display = out.options ? out.options.filter(o => selected.includes(o.id)).map(o => o.label).join(', ') : value
          draft.push(`${out.label}: ${display === null || display === '' ? '—' : display}${out.unit ? ` ${out.unit}` : ''}`)
        }

        if (group === 'data' && out.value.selected && out.value.selected.length)
          draft.push(`${out.label}: ${out.value.selected.join(', ')}`)
      }
      else {
        delete errors[key]
      }
    })
    return result
  }

  try {
    const request = JSON.parse(input)
    check(record(request), 'provide an object')
    if (typeof request.text === 'string')
      return JSON.stringify(parts(request.text))
    path = 'source'
    const doc = parse(request.source, limits.source)
    check(record(doc), 'provide a document')
    summary = string(doc.summary, 500, false, 'summary')
    check(doc.version === 1, 'unsupported version, use 1', 'version')
    known(doc, 'version id summary nodes')
    id(doc.id, 'id')
    edits = request.values === undefined ? {} : request.values
    disabled = request.disabled === undefined ? [] : request.disabled
    check(record(edits) && JSON.stringify(edits).length <= 16384 && Array.isArray(disabled), 'limit edits to 16384 characters')
    // Validate the authored snapshot independently of any retained controls.
    // The preview tools use the same path for hypothetical inputs.
    if (request.memo) {
      if (request.memo.source === request.source && JSON.stringify(disabled) === JSON.stringify(request.memo.disabled))
        previous = request.memo
      memo = {
        source: request.source,
        disabled,
        edits,
        entries: dictionary(),
        evaluated: [],
      }
    }

    if (!previous && Object.keys(edits).length) {
      const initial = interactive(JSON.stringify({ source: request.source, disabled }))
      if (JSON.parse(initial).error)
        return initial
    }

    if (request.previous !== undefined && request.previous !== request.source && Object.keys(edits).length) {
      const before = signatures(parse(request.previous, limits.source))
      const after = signatures(doc)
      check(Object.keys(edits).every(key => owns(before, key) && before[key] === after[key]), 'reset incompatible edits')
    }

    draft.push(summary)
    const nodes = build(doc.nodes, 'nodes', 1, true)
    path = 'values'
    check(Object.keys(edits).every(key => owns(values, key)), 'remove stale inputs')
    for (const { out: jump, here } of targets) {
      path = `${here}.target`
      check(owns(seen, jump.target), 'choose an existing anchor')
      if (!owns(anchors, jump.target))
        jump.disabled = true
    }

    const valid = Object.keys(errors).length === 0
    const output = JSON.stringify({
      id: doc.id,
      summary,
      nodes,
      values,
      errors,
      valid,
      draft: valid ? draft.join('\n') : '',
    })
    check(output.length <= 100000, 'reduce repeated content')
    if (memo && JSON.stringify(memo).length <= 256000)
      return JSON.stringify({ ...JSON.parse(output), memo })
    return output
  }
  catch (error) {
    return JSON.stringify({ error: error.message, summary })
  }
})
