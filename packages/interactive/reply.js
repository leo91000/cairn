export default (function interactive(input) {
  // Static program shared by Vue, Compose and the two MCP surfaces. Keep this
  // self-contained and compatible with the Android interpreter. Inputs are data.
  const owns = (object, key) => Object.hasOwn(object, key)
  const record = value => value !== null && typeof value === 'object' && !Array.isArray(value)
  const number = value => typeof value === 'number' && Number.isFinite(value) && Math.abs(value) <= 1e12
  const dictionary = () => Object.create(null)
  const types = {
    layout: 'stack row grid wrap card tabs steps details',
    repeating: 'repeat',
    decoration: 'divider spacer',
    content: 'text heading quote badge code callout',
    output: 'metric bar progress',
    input: 'input textarea number slider checkbox toggle radio segmented select multi',
    inspection: 'sourceTree diff json logs visual media upload',
    data: 'chart table',
    explorer: 'map trace machine',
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

  // Limits count UTF-16 units. Never leave a high surrogate at the cut.
  function prefix(text, limit) {
    const last = text.charCodeAt(limit - 1)
    return text.slice(0, last >= 0xD800 && last <= 0xDBFF ? limit - 1 : limit)
  }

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
        path += `.${prefix(key, 40)}`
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
    const fence = /^ {0,3}(`{3,}|~{3,})([^\n]*)/

    // HTML and list-item code blocks own their lines, including fence examples.
    // Start fresh for each prose fragment scanned for reference definitions.
    function literalScanner() {
      let end = ''
      let listIndent = 0
      let listMarker = ''
      return (line) => {
        if (listIndent) {
          if (!line.trim())
            return true
          if (/^[ \t]*/.exec(line)[0].length >= listIndent) {
            const closing = fence.exec(line.slice(listIndent))
            if (closing?.[1].startsWith(listMarker) && !closing[2].trim())
              listIndent = 0
            return true
          }

          listIndent = 0
        }

        if (!end) {
          const item = /^( {0,3}(?:[-+*]|\d{1,9}[.)])[ \t]{1,4})(`{3,}|~{3,})([^\n]*)/.exec(line)
          if (item && !(item[2][0] === '`' && item[3].includes('`'))) {
            listIndent = item[1].length
            listMarker = item[2]
            return true
          }

          const opening = fence.exec(line)
          if (opening?.[1][0] === '`' && opening[2].includes('`'))
            return true

          const tag = /^ {0,3}<(pre|code|script|style|textarea)(?=[\s>]|$)/i.exec(line)
          if (tag)
            end = `</${tag[1].toLowerCase()}>`
          else if (/^ {0,3}<!--/.test(line))
            end = '-->'
          else if (/^ {0,3}<!\[CDATA\[/.test(line))
            end = ']]>'
          else if (/^ {0,3}<\?/.test(line))
            end = '?>'
          else
            return false
        }

        if (line.toLowerCase().includes(end))
          end = ''
        return true
      }
    }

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

    const literal = literalScanner()
    for (const line of text.matchAll(/[^\n]+/g)) {
      if (!marker && literal(line[0]))
        continue
      const match = fence.exec(line[0])
      if (!match)
        continue
      const end = line.index + line[0].length
      if (marker) {
        if (match[1][0] === marker[0] && match[1].length >= marker.length && !match[2].trim()) {
          marker = ''
          if (open >= 0) {
            add(line.index, false)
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
          open = line.index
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
        const inLiteral = literalScanner()
        for (const line of part.text.split('\n')) {
          if (!code && inLiteral(line))
            continue
          const delimiter = fence.exec(line)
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

  // Track authored locations separately from the expanded, serializable tree.
  const locations = new WeakMap()
  const dataLocations = new WeakMap()
  const rangeEnds = new WeakMap()
  const instances = new WeakMap()

  // Instantiate literal patterns before type checking. No recursion through
  // templates, property interpolation or expansion of reader-supplied values.
  function expand(doc) {
    const templates = doc.templates ?? {}
    const datasets = doc.datasets ?? {}
    check(record(templates) && record(datasets), 'use named template and dataset objects')
    let remaining = 96000

    function instantiate(pattern, args, slots, prefix, origin, template, instance) {
      path = template
      check(record(pattern) && record(pattern.params) && Array.isArray(pattern.nodes), 'provide params and nodes for each template')
      known(pattern, 'params nodes')
      path = instance
      check(record(slots), 'use named slots', 'slots')
      path = origin
      check(record(args), 'use named arguments')
      for (const [name, type] of Object.entries(pattern.params)) {
        path = `${template}.params`
        id(name, name)
        check(has('string boolean number', type), 'choose a scalar parameter type', name)
        path = origin
        const supplied = typeof args[name]
        check(owns(args, name) && supplied === type, `supply a ${type} for ${name}`, name)
      }

      for (const key of Object.keys(args))
        check(owns(pattern.params, key), 'remove unknown template argument', key)

      function replace(value, position, context) {
        path = position
        if (Array.isArray(value)) {
          if (context === 'expression' && value[0] === 'local' && value.length === 2)
            return ['get', prefix + id(value[1])]
          const element = context === 'children' ? 'node' : context === 'expressions' ? 'expression' : context
          return value.map((child, i) => replace(child, `${position}[${i}]`, element))
        }

        if (!record(value))
          return value
        if (owns(value, 'param')) {
          check(owns(args, id(value.param)), 'supply the template parameter')
          return args[value.param]
        }

        if (context === 'node' && owns(value, 'slot')) {
          const supplied = slots[id(value.slot)]
          path = `${instance}.slots.${value.slot}`
          check(record(supplied), 'supply a component for each slot')
          const slot = { ...supplied }
          locations.set(slot, path)
          return slot
        }

        const item = dictionary()
        for (const [k, v] of Object.entries(value)) {
          // Data in an inspector is literal even if it happens to contain
          // component-shaped records or expression-shaped arrays.
          if (context === 'node' && value.kind === 'json' && has('payload compare hints', k)) {
            item[k] = v
            continue
          }

          let next = 'literal'
          if (context === 'node' && k === 'children')
            next = 'children'
          else if (has('label visible disabled tone validate formula detail max', k) || (k === 'value' && value.kind !== 'range'))
            next = 'expression'
          else if (k === 'items' || k === 'cells')
            next = 'expressions'
          item[k] = replace(v, `${position}.${k}`, next)
        }

        path = position
        if (context === 'node' && item.id)
          item.id = prefix + id(item.id)
        return item
      }

      return pattern.nodes.map((item, i) => replace(item, `${template}.nodes[${i}]`, 'node'))
    }

    function compile(nodes, allowUse, depth, parent) {
      path = parent
      check(Array.isArray(nodes) && nodes.length <= limits.nodes && depth <= limits.depth, 'limit expanded layouts to six levels and 80 nodes')
      const result = []
      for (const [ordinal, raw] of nodes.entries()) {
        const here = locations.get(raw) ?? `${parent}[${ordinal}]`
        path = here
        check(record(raw), 'use objects for nodes')
        if (raw.kind === 'use') {
          known(raw, 'id kind template args slots each')
          check(allowUse && owns(templates, id(raw.template, 'template')), 'choose a non-recursive template', 'template')
          check(!owns(raw, 'each') || !owns(raw, 'args'), 'use either each or args', 'each')
          const items = owns(raw, 'each') ? raw.each : [owns(raw, 'args') ? raw.args : {}]
          check(Array.isArray(items) && items.length > 0 && items.length <= limits.nodes, 'repeat one to 80 times', 'each')
          items.forEach((args, index) => {
            path = here
            const prefix = `${id(raw.id, 'id')}_${index}_`
            const template = `templates.${raw.template}`
            const origin = here + (raw.each ? `.each[${index}]` : '.args')
            const children = instantiate(templates[raw.template], args, raw.slots ?? {}, prefix, origin, template, here)
            const identity = signature([raw.id, raw.template, args])

            function identify(item) {
              instances.set(item, identity)
              if (Array.isArray(item.children))
                item.children.forEach(identify)
            }

            const expanded = compile(children, false, depth, `${template}.nodes`)
            expanded.forEach(identify)
            result.push(...expanded)
          })
          continue
        }

        const node = { ...raw }
        locations.set(node, here)
        if (owns(node, 'dataset')) {
          const data = datasets[id(node.dataset, 'dataset')]
          check(has('table chart', node.kind) && record(data), 'choose a named table dataset', 'dataset')
          path = `datasets.${node.dataset}`
          dataLocations.set(node, path)
          known(data, 'columns rows source')
          path = here
          check(!owns(node, 'columns') && !owns(node, 'rows') && !owns(node, 'source'), 'use one data source')
          delete node.dataset
          Object.assign(node, data)
        }

        if (node.children)
          node.children = compile(node.children, allowUse, depth + 1, `${here}.children`)
        path = here
        if (node.kind === 'range') {
          const key = id(node.id, 'id')
          known(node, 'id kind label min max step value unit')
          check(Array.isArray(node.value) && node.value.length === 2, 'supply both range ends', 'value')
          string(node.label, 150, false, 'label')
          const field = { kind: 'number', min: node.min, max: node.max }
          if (node.step !== undefined)
            field.step = node.step
          if (node.unit !== undefined)
            field.unit = node.unit
          result.push({
            kind: 'row',
            id: key,
            label: node.label,
            children: [
              {
                ...field,
                id: `${key}_from`,
                label: ['concat', node.label, ' · Min'],
                value: node.value[0],
              },
              {
                ...field,
                id: `${key}_to`,
                label: ['concat', node.label, ' · Max'],
                value: node.value[1],
                validate: ['not', ['lt', ['get', `${key}_to`], ['get', `${key}_from`]]],
                message: 'Check the range',
              },
            ],
          })
          const range = result.at(-1)
          locations.set(range, here)
          range.children.forEach((child, index) => {
            locations.set(child, here)
            rangeEnds.set(child, index)
          })
          continue
        }

        remaining -= JSON.stringify({ ...node, children: undefined }).length
        check(remaining >= 0 && result.length < limits.nodes, 'shorten the expanded document')
        result.push(node)
      }

      return result
    }

    doc.nodes = compile(doc.nodes, true, 1, 'nodes')
    path = 'source'
    return doc
  }

  function specialized(node, out) {
    if (node.format === undefined && node.suggestions === undefined)
      return
    const format = node.format ?? 'search'
    if (node.suggestions !== undefined) {
      check(node.kind === 'input' && Array.isArray(node.suggestions) && node.suggestions.length <= 30, 'use up to 30 suggestions on a text field', 'suggestions')
      out.suggestions = node.suggestions.map((item, i) => string(item, 120, false, `suggestions[${i}]`))
    }

    out.format = format
    const value = out.value
    if (has('money percent rating duration', format)) {
      check(has('number slider', node.kind), 'choose a numeric field', 'format')
      if (format === 'money' || format === 'duration')
        check(!!node.unit, 'supply the currency or time unit', 'unit')
      if (format === 'percent')
        out.unit = '%'
      if (format === 'rating')
        check(node.min >= 0 && node.max <= 10 && node.step !== 0 && Number.isInteger(node.min) && Number.isInteger(node.max) && out.step === 1, 'rate on an integer scale from 0 to 10')
      return
    }

    if (has('gallery rank search', format) && node.kind !== 'input') {
      check(format === 'rank' ? node.kind === 'multi' : has('radio select multi segmented', node.kind), 'choose a choice field, multi for ranking', 'format')
      return
    }

    check(node.kind === 'input' && has('date time zone color tags search', format), 'choose a supported input format', 'format')
    if (!value)
      return
    const formats = {
      date: /^\d{4}-\d{2}-\d{2}$/,
      time: /^(?:[01]\d|2[0-3]):[0-5]\d$/,
      zone: /^UTC(?:[+-](?:(?:0\d|1[0-3]):[0-5]\d|14:00))?$/,
      color: /^#[0-9a-f]{6}$/i,
    }

    function invalid(message) {
      check(node.disabled !== true, message, 'value')
      issue(message)
    }

    if (format === 'tags') {
      const tags = value.split(',').map(s => s.trim())
      if (tags.length > 20 || tags.some((tag, i) => !tag || tag.length > 40 || tags.indexOf(tag) !== i))
        invalid('Use up to 20 unique tags')
    }
    else if (format !== 'search' && (!formats[format].test(value) || (format === 'date' && (!Number.isFinite(Date.parse(`${value}T00:00:00Z`)) || new Date(`${value}T00:00:00Z`).toISOString().slice(0, 10) !== value)))) {
      invalid(`Invalid ${format}`)
    }
  }

  // JSON object order has no meaning. Keep array order, because a reordered
  // option or column can change what an existing decision refers to.
  function signature(value) {
    return JSON.stringify(value, (_, item) => {
      if (!record(item))
        return item
      const ordered = dictionary()
      for (const key of Object.keys(item).sort())
        ordered[key] = item[key]
      return ordered
    })
  }

  function signatures(doc) {
    const signatures = dictionary()
    const earlier = dictionary()
    const contexts = dictionary()

    // Inspector navigation and its dependents can refer to an ordinal JSON entry.
    function definition(node) {
      return node.kind === 'json'
        ? { ...node, payload: JSON.stringify(node.payload), compare: JSON.stringify(node.compare) }
        : node
    }

    // A computed label or row can change meaning without changing its expression.
    // Keep references flat so repeated joins and expressions never multiply the tree.
    function identitySources(node, labels) {
      const visited = new Set()

      function include(key) {
        if (!owns(earlier, key) || visited.has(key))
          return
        visited.add(key)
        const source = earlier[key]
        collect(source.value)
        collect(source.visible)
        collect(source.label)
        collect(source.max)
        collect(source.disabled)
        collect(source.validate)
        contexts[key].labels.forEach(collect)
        contexts[key].visibility.forEach(collect)
        collectData(source)
      }

      function collect(expression) {
        if (!Array.isArray(expression))
          return
        if (expression[0] === 'get')
          include(expression[1])
        else
          expression.forEach(collect)
      }

      function collectData(source) {
        if (!has(types.data, source.kind))
          return
        include(source.from)
        include(source.link)
        for (const step of source.transform ?? []) {
          include(step.from)
          collect(step.value)
        }

        for (const row of source.rows ?? [])
          row.cells.forEach(collect)
        for (const column of source.columns ?? [])
          collect(column.formula)
      }

      collect(node.label)
      labels.forEach(collect)
      collectData(node)
      return [...visited].map(key => [definition(earlier[key]), contexts[key]])
    }

    function visit(nodes, labels = [], visibility = []) {
      check(Array.isArray(nodes), 'reset incompatible edits')
      for (const node of nodes) {
        const key = id(node.id, 'id')
        if (has(types.inspection, node.kind) || has(types.data, node.kind) || has(types.explorer, node.kind))
          signatures[key] = signature(definition(node))

        if (node.kind === 'repeat' || has(types.input, node.kind)) {
          signatures[key] = signature([
            node.kind,
            node.label,
            node.options,
            node.unit,
            node.min,
            node.max,
            node.step,
            node.required,
            node.format,
            node.fields,
            node.suggestions,
            node.link,
            node.transform,
            node.disabled,
            node.rows,
            node.columns,
            node.validate,
          ])
        }

        // Preserve a hidden edit for later restoration. A dependent control
        // must account for the default that replaces that edit while hidden.
        const instance = instances.get(node)
        if (owns(signatures, key))
          signatures[key] += signature([instance, labels, identitySources(node, labels)])

        earlier[key] = node
        contexts[key] = { instance, labels, visibility }
        if (node.children) {
          visit(node.children, node.label === undefined ? labels : [...labels, node.label], node.visible === undefined ? visibility : [...visibility, node.visible])
        }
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
  const exportExclusions = new Set()
  const authoredErrors = []
  let edits
  let disabled
  let current
  let budget = 2048
  let count = 0
  let rowsLeft = 200
  let rowScope
  const conversions = 'convert duration dateAdd dateGroup zoned exchange'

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

    if (op === 'cell') {
      check(rowScope && x.length === 2 && owns(rowScope, id(x[1])), 'choose an earlier column')
      return rowScope[x[1]].type
    }

    if (has(conversions, op)) {
      requireType(0, has('convert exchange', op) ? 'number' : 'string')
      if (op !== 'exchange')
        requireType(1, op === 'dateAdd' ? 'number' : 'string')
      return has('convert duration exchange', op) ? 'number' : 'string'
    }

    if (op === 'if') {
      requireType(0, 'boolean')
      check(args[1] === args[2] || args[1] === 'null' || args[2] === 'null', 'use matching branch types')
      return args[1] === 'null' ? args[2] : args[1]
    }

    if (op === 'field') {
      requireType(0, 'record')
      check(has('selected count total result', x[2]), 'use an existing table field')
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

    if (op === 'cell')
      return rowScope[x[1]].value
    if (has(conversions, op))
      return conversion(x, depth, skip)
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

  function repeatGroup(node, out) {
    const keys = choices(node.fields, 6, 'fields')
    const min = node.min ?? 0
    const max = node.max ?? 8
    check(Number.isInteger(min) && min >= 0 && min <= 12, 'use 0–12 repeatable rows', 'min')
    check(Number.isInteger(max) && max >= 1 && max >= min && max <= 12, 'use 1–12 repeatable rows', 'max')
    check(node.disabled !== true || !min, 'allow an empty disabled group', 'min')
    const parent = path
    out.fields = node.fields.map((item, i) => {
      path = `${parent}.fields[${i}]`
      known(item, 'id label required')
      check(item.id !== 'id', 'use a unique field name', 'id')
      check(item.required === undefined || typeof item.required === 'boolean', 'use a boolean required flag', 'required')
      string(item.label, 80, false, 'label')
      return item
    })
    path = parent
    out.min = min
    out.max = max
    const rows = edits[node.id] ?? []
    check(Array.isArray(rows) && rows.length <= max, 'use a list of rows')
    if (rows.length < min)
      issue('Add more rows')
    const ids = dictionary()
    for (const [i, row] of rows.entries()) {
      path = `values.${node.id}[${i}]`
      check(record(row) && !owns(ids, id(row.id, 'id')) && Object.keys(row).every(k => k === 'id' || owns(keys, k)), 'provide unique row IDs and named fields')
      ids[row.id] = true
      for (const field of node.fields) {
        const value = string(row[field.id] ?? '', 120, true, field.id)
        if (field.required && !value.trim())
          issue('Required')
      }
    }

    path = parent
    out.value = rows
    variables[node.id] = rows
    values[node.id] = rows
    bindings[node.id] = 'list'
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

      check(onScale(node.value), 'supply an initial number on the scale', rangeEnds.has(node) ? `value[${rangeEnds.get(node)}]` : 'value')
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
        known(option, 'label id recommended caption resource')
        if (option.resource !== undefined)
          string(option.resource, 200, false, 'resource')
        if (option.caption !== undefined)
          string(option.caption, 200, false, 'caption')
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

  // Inspection surfaces consume only bounded snapshots. The renderer can resolve
  // an opaque file ID in the current chat after an explicit local action.
  function inspection(node, out) {
    const location = path
    const { kind, id: key } = node
    const state = owns(edits, key) ? edits[key] : {}
    check(record(state), 'provide inspection controls')
    const view = { controls: [], entries: [] }
    out.inspect = view
    out.value = values[key] = state

    function spec(properties, controls) {
      known(node, `id kind label help visible disabled tone ${properties}`)
      known(state, controls)
    }

    function artifact(value) {
      check(typeof value === 'string' && /^[\w-]{1,80}$/.test(value), 'supply a chat artifact ID')
      return value
    }

    function list(items, limit) {
      check(Array.isArray(items) && items.length && items.length <= limit && items.every(record), `provide 1–${limit} records`)
      return items
    }

    function integer(value, min = 1, max = 1000000, property) {
      check(Number.isInteger(value) && value >= min && value <= max, `use a whole number from ${min} to ${max}`, property)
      return value
    }

    function range(field, fallback, min, max) {
      const value = state[field] === undefined ? fallback : integer(state[field], min, max)
      view.controls.push({
        field,
        value,
        min,
        max,
      })
      return value
    }

    function text(field) {
      const value = state[field] === undefined ? '' : string(state[field], 160, true, field)
      view.controls.push({ field, value })
      return value
    }

    function choice(field, options) {
      const unique = [...new Set(options)]
      const value = state[field] === undefined ? unique[0] : state[field]
      check(unique.includes(value), 'select an available option', field)
      view.controls.push({ field, value, options: unique })
      return value
    }

    function filePath(item, index) {
      path = `${location}.${kind === 'diff' ? 'hunks' : 'files'}[${index}].path`
      const name = string(item.path, 160)
      const parts = name.split('/')
      check(parts.length <= 10 && parts.every(p => p.trim() && p !== '.' && p !== '..') && !/[\r\n]/.test(name), 'use a relative display path')
      path = location
      return name
    }

    const foldable = []
    const toggled = state.toggled === undefined ? [] : state.toggled
    check(Array.isArray(toggled) && toggled.length <= 200, 'toggle at most 200 sections')
    const indexed = []
    const focus = state.focus
    const query = has('sourceTree diff json logs media', kind) ? text('query').toLowerCase() : ''
    const matches = value => value.toLowerCase().includes(query)
    const selection = []

    function add(entry, visible, summary) {
      indexed.push(entry.id)
      if (visible) {
        view.entries.push(entry)
        if (entry.id === focus) {
          selection.push(focus)
          view.selection = prefix(summary, 500)
        }
      }
    }

    if (kind === 'sourceTree') {
      spec('files', 'file focus through query toggled')
      const files = list(node.files, 20)
      const names = files.map(filePath)
      check(new Set(names).size === names.length, 'use unique paths')
      const file = choice('file', names)
      view.breadcrumb = file.split('/').join(' › ')
      let lineCount = 0
      files.forEach((item, index) => {
        path = `${location}.files[${index}]`
        known(item, 'path text start symbols artifact')
        const start = item.start === undefined ? 1 : integer(item.start, 1, 1000000, 'start')
        const lines = string(item.text, 12000, true, 'text').split('\n')
        lineCount += lines.length
        check(lineCount <= 200, 'provide excerpts of at most 200 lines in total')
        const last = start + lines.length - 1
        const currentFile = file === item.path
        if (item.artifact !== undefined && artifact(item.artifact) && currentFile)
          view.source = item.artifact
        const symbols = item.symbols === undefined ? [] : list(item.symbols, 40)
        const names = dictionary()
        const hidden = []
        for (const [j, symbol] of symbols.entries()) {
          path = `${location}.files[${index}].symbols[${j}]`
          known(symbol, 'line name end')
          const line = integer(symbol.line, start, last, 'line')
          names[line] = string(symbol.name, 80, false, 'name')
          if (symbol.end !== undefined) {
            const end = integer(symbol.end, line + 1, last, 'end')
            const mark = `${index}:${line}`
            foldable.push(mark)
            if (toggled.includes(mark))
              hidden.push([line, end])
          }
        }

        if (!currentFile)
          return
        const chosen = lines.findIndex((_, i) => focus === `${index}:${start + i}`)
        const through = chosen < 0 ? undefined : range('through', start + chosen, start + chosen, last)
        check(through !== undefined || state.through === undefined, 'select a starting line')
        view.symbols = []
        lines.forEach((line, i) => {
          const n = start + i
          const id = `${index}:${n}`
          const symbol = names[n] || (/\.md$/i.test(file) && /^#{1,6} /.test(line) ? prefix(line, 80) : '')
          if (symbol)
            view.symbols.push({ id, label: `${n} · ${symbol}` })
          const folded = hidden.some(([first, end]) => n > first && n <= end)
          const visible = query ? matches(line) || matches(symbol) || matches(String(n)) : !folded
          const entry = {
            id,
            label: String(n),
            text: line,
            inRange: i >= chosen && n <= through,
          }
          if (foldable.includes(id))
            entry.folded = toggled.includes(id)
          add(entry, visible, id === focus ? `${file}#L${n}-L${through} · ${lines.slice(i, through - start + 1).join('\n')}` : '')
        })
      })
      view.tree = names.map(name => ({ path: name, parts: name.split('/') }))
    }
    else if (kind === 'diff') {
      spec('hunks', 'file focus query mode reviews review')
      const hunks = list(node.hunks, 40)
      const file = choice('file', ['', ...hunks.map(filePath)])
      const mode = choice('mode', ['unified', 'split', 'inline'])
      const reviews = state.reviews === undefined ? {} : state.reviews
      check(record(reviews) && (state.review === undefined || typeof state.review === 'boolean'), 'provide a patch review draft')
      const notes = []
      for (const [i, hunk] of hunks.entries()) {
        path = `${location}.hunks[${i}]`
        known(hunk, 'id path line severity before after')
        const anchor = id(hunk.id, 'id')
        check(!indexed.includes(anchor), 'use unique hunk IDs')
        const label = `${hunk.path}#L${integer(hunk.line, 1, 1000000, 'line')} · ${string(hunk.severity, 32, false, 'severity')}`
        const before = string(hunk.before, 6000, true, 'before')
        const after = string(hunk.after, 6000, true, 'after')
        const entry = {
          id: anchor,
          label,
          before,
          after,
          mode,
        }
        if (owns(reviews, anchor)) {
          const review = reviews[anchor]
          check(record(review), 'use a hunk review')
          known(review, 'decision note')
          if (review.decision !== undefined)
            check(review.decision === 'accept' || review.decision === 'reject', 'accept or reject the hunk')
          if (review.note !== undefined)
            string(review.note, 300, true)
          if (review.decision || review.note)
            notes.push(`${label} [${anchor}] · ${review.decision || 'comment'} ${review.note || ''}`.trim())
        }

        add(entry, (!file || hunk.path === file) && matches(label + before + after), `${label} [${anchor}]\n− ${before}\n+ ${after}`)
      }

      check(Object.keys(reviews).every(k => indexed.includes(k)), 'review existing hunks')
      if (state.review && notes.length)
        view.review = notes.join('\n')
    }
    else if (kind === 'json') {
      spec('payload compare hints', 'toggled focus query')
      check(owns(node, 'payload'), 'supply a JSON payload')
      const hints = node.hints === undefined ? {} : node.hints
      check(record(hints), 'key hints by JSON pointer')
      for (const hint of Object.values(hints))
        string(hint, 120)
      const compare = owns(node, 'compare')
      const nested = value => record(value) || Array.isArray(value)

      function visit(value, before, pointer, depth, shown) {
        check(indexed.length < 200 && depth <= 10 && pointer.length <= 240, 'shorten the JSON tree')
        for (const item of [value, before]) {
          if (typeof item === 'string')
            string(item, 12000, true)
          if (typeof item === 'number')
            check(number(item), 'supply finite, bounded numbers')
        }

        const id = String(indexed.length)
        const keys = [...new Set([value, before].flatMap(v => nested(v) ? Object.keys(v) : []))]
        const expandable = keys.length > 0
        const collapsed = (depth > 0) !== toggled.includes(id)
        const display = v => nested(v) ? (Array.isArray(v) ? `[${v.length}]` : `{${Object.keys(v).length}}`) : JSON.stringify(v) ?? '—'
        const content = display(value)
        const label = `${pointer || '$'} · ${value === null ? 'null' : Array.isArray(value) ? 'array' : value === undefined ? 'removed' : typeof value}`
        const entry = {
          id,
          label,
          depth,
          text: content,
        }
        if (owns(hints, pointer))
          entry.hint = hints[pointer]
        if (compare && display(before) !== content)
          entry.previous = display(before)
        const large = content.length > 120 || entry.previous?.length > 120
        if (expandable || large) {
          foldable.push(id)
          entry.folded = expandable ? collapsed : !toggled.includes(id)
          if (large && entry.folded) {
            entry.text = `${prefix(content, 100)}…`
            if (entry.previous)
              entry.previous = `${prefix(entry.previous, 100)}…`
          }
        }

        if (focus === id && (!large || !entry.folded))
          entry.copy = JSON.stringify(value === undefined ? before : value, null, 2)
        add(entry, query ? matches(pointer) || matches(content) : shown, `${label} · ${entry.text}`)
        for (const name of keys) {
          string(name, 100, true)
          visit(nested(value) && owns(value, name) ? value[name] : undefined, nested(before) && owns(before, name) ? before[name] : undefined, `${pointer}/${name.replace(/~/g, '~0').replace(/\//g, '~1')}`, depth + 1, shown && !collapsed)
        }
      }

      visit(node.payload, node.compare, '', 0, true)
    }
    else if (kind === 'logs') {
      spec('events', 'focus query severity attempt from to mode toggled')
      const events = list(node.events, 100)
      events.forEach((event, index) => {
        path = `${location}.events[${index}]`
        check(record(event), 'provide a log entry')
        string(event.severity, 24, false, 'severity')
        if (event.attempt !== undefined)
          string(event.attempt, 32, false, 'attempt')
      })
      path = location
      const severity = choice('severity', ['', ...events.map(e => e.severity)])
      const attempt = choice('attempt', ['', ...events.map(e => e.attempt ?? '')])
      const from = text('from')
      const to = text('to')
      const mode = choice('mode', ['timeline', 'group', 'compare'])
      const groups = new Map()
      events.forEach((event, index) => {
        path = `${location}.events[${index}]`
        known(event, 'time text severity attempt evidence artifact')
        const time = string(event.time, 40, false, 'time')
        const message = string(event.text, 3000, false, 'text')
        const entry = { id: String(index), label: [time, event.severity, event.attempt].filter(Boolean).join(' · '), text: message }
        if (event.evidence !== undefined)
          entry.evidence = string(event.evidence, 3000, false, 'evidence')
        if (event.artifact !== undefined)
          entry.source = artifact(event.artifact)
        const visible = (!severity || event.severity === severity) && (!attempt || event.attempt === attempt)
          && (!from || time >= from) && (!to || time <= to) && matches(`${entry.label} ${message} ${entry.evidence || ''}`)
        if (visible && mode !== 'timeline') {
          const groupKey = JSON.stringify([event.severity, message])
          const previous = groups.get(groupKey)
          if (previous) {
            previous.count++
            previous.related.push(entry)
            indexed.push(entry.id)
            return
          }

          groups.set(groupKey, entry)
          entry.related = []
          entry.count = 1
          entry.folded = (mode === 'group') !== toggled.includes(entry.id)
        }

        add(entry, visible, `${entry.label} · ${message}`)
      })
      foldable.push(...indexed)
    }
    else if (kind === 'media') {
      spec('artifact cues pages', 'focus query page start end')
      view.artifact = artifact(node.artifact)
      if (node.pages !== undefined) {
        check(node.cues === undefined && state.start === undefined && state.end === undefined, 'use either PDF pages or timed captions')
        view.controls.pop()
        check(state.query === undefined, 'provide a transcript for search')
        view.page = range('page', 1, 1, integer(node.pages, 1, 10000, 'pages'))
        view.selection = `${view.artifact} · p. ${view.page}`
      }
      else {
        check(state.page === undefined, 'provide a PDF page count')
        const cues = node.cues === undefined ? [] : list(node.cues, 100)
        let previous = -1
        cues.forEach((cue, index) => {
          path = `${location}.cues[${index}]`
          known(cue, 'at text')
          previous = integer(cue.at, previous + 1, 86400, 'at')
          const caption = string(cue.text, 500, false, 'text')
          add({
            id: String(index),
            label: `${cue.at}s`,
            at: cue.at,
            text: caption,
          }, matches(caption), caption)
        })
        view.cues = cues
        const cue = cues.find((_, index) => String(index) === focus)
        view.start = range('start', cue?.at ?? 0, 0, 86400)
        if (cue && cue.at !== view.start) {
          selection.length = 0
          delete view.selection
        }

        view.end = range('end', view.start, view.start, 86400)
        view.selection = `${view.artifact} · ${view.start}s–${view.end}s ${view.selection || ''}`.trim()
      }
    }
    else {
      spec(kind === 'visual' ? 'artifact before' : '', `${kind === 'visual' ? 'mode split zoom panX panY image' : ''} x y width height note`)
      if (kind === 'visual') {
        view.artifact = artifact(node.artifact)
        if (node.before !== undefined) {
          view.before = artifact(node.before)
          view.mode = choice('mode', ['wipe', 'overlay', 'split'])
          view.split = range('split', 50, 0, 100)
          view.image = choice('image', [view.artifact, view.before])
        }
        else {
          check(state.mode === undefined && state.split === undefined && state.image === undefined, 'supply a before image')
          view.image = view.artifact
        }

        view.zoom = range('zoom', 100, 100, 400)
        view.panX = range('panX', 50, 0, 100)
        view.panY = range('panY', 50, 0, 100)
      }

      const x = range('x', 0, 0, 99)
      const y = range('y', 0, 0, 99)
      const width = range('width', 100 - x, 1, 100 - x)
      const height = range('height', 100 - y, 1, 100 - y)
      const note = text('note')
      view.region = {
        x,
        y,
        width,
        height,
      }
      view.selection = `${view.image || ''} · x ${x}%, y ${y}% · ${width}% × ${height}% ${note}`.trim()
    }

    check(focus === undefined || indexed.includes(focus), 'select an existing entry')
    check(toggled.every(mark => foldable.includes(mark)), 'toggle an existing section')
    bindings[key] = 'record'
    out.selected = selection
    variables[key] = { selected: selection, count: view.entries.length, total: indexed.length }
  }

  // Row expressions can only read already computed cells. Time calculations
  // always use an explicit offset, including on hosts with no Intl database.
  const datasets = dictionary()
  const measures = {
    ms: ['time', 1],
    s: ['time', 1000],
    min: ['time', 60000],
    h: ['time', 3600000],
    d: ['time', 86400000],
    mm: ['length', 0.001],
    cm: ['length', 0.01],
    m: ['length', 1],
    km: ['length', 1000],
    mi: ['length', 1609.344],
    ft: ['length', 0.3048],
    in: ['length', 0.0254],
    g: ['mass', 1],
    kg: ['mass', 1000],
    lb: ['mass', 453.59237],
    B: ['bytes', 1],
    KiB: ['bytes', 1024],
    MiB: ['bytes', 1048576],
    GiB: ['bytes', 1073741824],
  }

  function zoneOffset(zone) {
    if (zone === 'Z' || zone === 'UTC')
      return 0
    const parts = typeof zone === 'string' && /^(?:UTC)?([+-])(0\d|1[0-4]):([0-5]\d)$/.exec(zone)
    if (!parts || (parts[2] === '14' && parts[3] !== '00'))
      return null
    return (parts[1] === '-' ? -1 : 1) * (Number(parts[2]) * 60 + Number(parts[3])) * 60000
  }

  function instant(text) {
    const parts = typeof text === 'string' && /^(\d{4}-\d\d-\d\d)T([01]\d|2[0-3]):([0-5]\d)(?::([0-5]\d)(?:\.(\d{3}))?)?(Z|[+-]\d\d:\d\d)$/.exec(text)
    if (!parts)
      return null
    const offset = zoneOffset(parts[6])
    const stamp = Date.parse(`${parts[1]}T${parts[2]}:${parts[3]}:${parts[4] || '00'}.${parts[5] || '000'}Z`)
    if (offset === null || !Number.isFinite(stamp) || new Date(stamp).toISOString().slice(0, 10) !== parts[1])
      return null
    return stamp - offset
  }

  function rounded(value) {
    return Math.round(value * 1e6) / 1e6
  }

  function conversion(x, depth, skip) {
    const [op, left, right, unit] = x
    const fail = () => skip ? null : issue('Check the date, unit or range')
    const a = expr(left, depth + 1, skip)
    if (op === 'exchange') {
      check(x.length === 3 && record(right), 'provide rate metadata')
      known(right, 'from to rate source at')
      check(/^[A-Z]{3}$/.test(string(right.from, 3)) && /^[A-Z]{3}$/.test(string(right.to, 3)) && right.from !== right.to, 'use two currency codes')
      check(number(right.rate) && right.rate > 0 && instant(right.at) !== null, 'provide a positive rate and timestamp')
      string(right.source, 200)
      return number(a) && number(a * right.rate) ? rounded(a * right.rate) : fail()
    }

    const b = expr(right, depth + 1, skip)
    if (op === 'convert') {
      check(x.length === 4 && owns(measures, string(right, 10)) && owns(measures, string(unit, 10)) && measures[right][0] === measures[unit][0], 'use compatible units')
      const result = a * measures[right][1] / measures[unit][1]
      return number(a) && number(result) ? rounded(result) : fail()
    }

    const start = instant(a)
    if (op === 'duration' || op === 'dateAdd') {
      check(x.length === 4 && has('ms s min h d', string(unit, 3)), 'use a time unit')
      const scale = measures[unit][1]
      if (op === 'duration') {
        const end = instant(b)
        const result = (end - start) / scale
        return start !== null && end !== null && number(result) ? rounded(result) : fail()
      }

      const result = start + b * scale
      return start !== null && number(b) && result >= -62167219200000 && result < 253402300800000 ? new Date(result).toISOString() : fail()
    }

    check(op === 'zoned' ? x.length === 3 : x.length === 4 && has('year month day hour', string(unit, 5)), 'choose a date grouping')
    const offset = zoneOffset(b)
    if (start === null || offset === null)
      return fail()
    const label = new Date(start + offset).toISOString()
    if (label.length !== 24)
      return fail()
    if (op === 'zoned')
      return label.slice(0, -1) + (offset ? b.slice(-6) : 'Z')
    return label.slice(0, {
      year: 4,
      month: 7,
      day: 10,
      hour: 13,
    }[unit])
  }

  function percentile(values, p) {
    const sorted = [...values].sort((a, b) => a - b)
    const index = (sorted.length - 1) * p / 100
    const low = sorted[Math.floor(index)]
    return low + (sorted[Math.ceil(index)] - low) * (index % 1)
  }

  function sortedRows(rows, index, descending) {
    return [...rows].sort((a, b) => {
      const left = a.cells[index]
      const right = b.cells[index]
      if (left === right)
        return 0
      if (left === null || right === null)
        return left === null ? 1 : -1
      return (left < right ? -1 : 1) * (descending ? -1 : 1)
    })
  }

  function columnIndex(columns, key, property) {
    id(key, property)
    const index = columns.findIndex(c => c.id === key)
    check(index >= 0, 'use an existing column', property)
    return index
  }

  // Transformations never fan out. A left lookup keeps the first matching
  // row in stable order. Group and pivot appear beside the original rows.
  function transformRows(steps, columns, rows) {
    check(Array.isArray(steps) && steps.length <= 8, 'use at most eight transforms')
    const parent = path
    for (const [i, step] of steps.entries()) {
      const here = `${parent}.transform[${i}]`
      path = here
      check(record(step), 'provide a transformation')
      const op = string(step.op, 16, false, 'op')
      check(has('filter sort search dedupe join', op), 'choose filter, sort, search, dedupe or join')
      if (op === 'search') {
        known(step, 'op value')
        const query = evaluate(step.value, 'string', 'value')?.toLowerCase()
        rows = rows.filter(row => row.cells.some(cell => cell !== null && String(cell).toLowerCase().includes(query ?? '')))
        continue
      }

      path = `${here}.column`
      const j = columnIndex(columns, step.column)
      path = here
      if (op === 'join') {
        known(step, 'op column from key take as')
        path = `${here}.from`
        const other = earlierData(step.from)
        check(other && columns.length < 8, 'join an earlier table within the column limit')
        path = `${here}.key`
        const key = columnIndex(other.columns, step.key)
        path = `${here}.take`
        const take = columnIndex(other.columns, step.take)
        path = `${here}.as`
        const as = id(step.as)
        check(columns[j].type === other.columns[key].type && !columns.some(col => col.id === as), 'match key types and choose a new column ID')
        const { type, label, unit } = other.columns[take]
        columns.push({
          id: as,
          type,
          label,
          unit,
        })
        rows = rows.map((row) => {
          const match = row.cells[j] === null ? undefined : other.rows.find(r => row.cells[j] === r.cells[key])
          return { ...row, cells: [...row.cells, match?.cells[take] ?? null] }
        })
      }
      else if (op === 'filter') {
        known(step, 'op column test value')
        check(has('eq gt lt', string(step.test, 2)), 'use eq, gt or lt')
        const match = step.test === 'eq' && step.value === null ? null : evaluate(step.value, columns[j].type, 'value')
        rows = rows.filter((row) => {
          const value = row.cells[j]
          if (step.test === 'eq')
            return value === match
          return value !== null && match !== null && (step.test === 'gt' ? value > match : value < match)
        })
      }
      else if (op === 'sort') {
        known(step, 'op column descending')
        check(step.descending === undefined || typeof step.descending === 'boolean', 'use boolean descending')
        rows = sortedRows(rows, j, step.descending)
      }
      else {
        known(step, 'op column')
        const unique = new Set()
        rows = rows.filter(({ cells }) => {
          if (unique.has(cells[j]))
            return false
          unique.add(cells[j])
          return true
        })
      }
    }

    path = parent
    return rows
  }

  function aggregate(rows, columns, spec) {
    check(record(spec), 'provide an aggregation')
    known(spec, 'op by pivot column p')
    const { op, p } = spec
    check(has('sum count min max mean percentile', string(op, 12, false, 'op')), 'choose a supported aggregation', 'op')
    check(op === 'percentile' ? number(p) && p >= 0 && p <= 100 : p === undefined, 'provide p from 0 to 100 for percentile', 'p')
    const value = columnIndex(columns, spec.column, 'column')
    check(columns[value].type === 'number' || op === 'count', 'aggregate numeric values', 'column')
    const by = spec.by === undefined ? -1 : columnIndex(columns, spec.by, 'by')
    const pivot = spec.pivot === undefined ? -1 : columnIndex(columns, spec.pivot, 'pivot')
    const groups = new Map()
    const headings = new Set()
    const all = []

    function summarize(numbers) {
      if (op === 'count')
        return numbers.length
      if (!numbers.length)
        return null
      if (op === 'min')
        return Math.min(...numbers)
      if (op === 'max')
        return Math.max(...numbers)
      if (op === 'percentile')
        return rounded(percentile(numbers, p))
      const total = numbers.reduce((a, b) => a + b, 0)
      const result = op === 'mean' ? total / numbers.length : total
      return number(result) ? rounded(result) : issue('Out of range')
    }

    for (const { cells } of rows) {
      const key = cells[by] ?? null
      const heading = cells[pivot] ?? null
      headings.add(heading)
      if (!groups.has(key))
        groups.set(key, new Map())
      const group = groups.get(key)
      if (!group.has(heading))
        group.set(heading, [])
      if (cells[value] !== null) {
        group.get(heading).push(cells[value])
        all.push(cells[value])
      }
    }

    const truncated = groups.size * headings.size > 400
    if (truncated)
      issue('Narrow the pivot to 400 cells')
    return {
      spec,
      total: summarize(all),
      headings: [...headings],
      groups: truncated ? [] : [...groups].map(([key, group]) => ({ key, cells: [...headings].map(h => summarize(group.get(h) ?? [])) })),
    }
  }

  function validCell(column, value) {
    if (column.type === 'number')
      return number(value) && value >= (column.min ?? -1e12) && value <= (column.max ?? 1e12)
    return !column.required || !!value?.trim()
  }

  function gridChanges(state, rowKeys, columns, out) {
    const changes = new Map()
    out.review = []

    function apply(list, pending) {
      check(Array.isArray(list) && list.length <= 100, 'limit grid changes to 100 cells')
      const applied = new Set()
      for (const change of list) {
        check(record(change), 'provide a cell change')
        known(change, 'column row value')
        const column = columns[columnIndex(columns, change.column)]
        const key = `${id(change.row)}.${column.id}`
        check(column.editable && owns(rowKeys, change.row) && !applied.has(key), 'choose a unique editable cell')
        applied.add(key)
        const raw = string(change.value, 200, true)
        const value = column.type === 'number' ? (/^-?\d+(?:[.,]\d+)?$/.test(raw) ? Number(raw.replace(',', '.')) : null) : raw
        const valid = validCell(column, value)
        if (pending) {
          if (!valid)
            issue(`Check ${change.row} · ${column.label}`)
          out.review.push({ ...change, valid })
        }
        else {
          check(valid, 'correct invalid cells before committing')
          changes.set(key, value)
        }
      }
    }

    if (state.committed !== undefined)
      apply(state.committed, false)
    if (state.pending !== undefined)
      apply(state.pending, true)
    return changes
  }

  function earlierData(key) {
    const data = datasets[id(key)]
    check(data, 'use an earlier table or chart')
    if (reads)
      reads[key] = true
    return data
  }

  function dataset(node, out, active) {
    const state = owns(edits, node.id) ? edits[node.id] : {}
    check(record(state), 'provide table controls')
    known(state, 'query sort descending selected filter hidden collapsed trace zoom drill pending committed aggregate')
    const inherited = node.from === undefined ? null : earlierData(node.from)
    if (inherited)
      check(node.columns === undefined && node.rows === undefined && node.source === undefined, 'use from without inline data')
    const chart = node.kind === 'chart'
    const columns = inherited
      ? inherited.columns.map(({
          id,
          type,
          unit,
          label,
        }) => ({
          id,
          type,
          unit,
          label,
        }))
      : node.columns
    const location = path
    const dataPath = dataLocations.get(node) ?? location
    path = dataPath
    choices(columns, 8, 'columns')
    const rows = inherited ? inherited.rows : node.rows
    const rowKeys = inherited ? inherited.keys : choices(rows, limits.rows, 'rows')
    rowsLeft -= rows.length
    check(rowsLeft >= 0, 'use at most 200 rows per block', 'rows')
    out.source = string(inherited ? inherited.source : node.source, 300, false, 'source')
    columns.forEach((column, i) => {
      const here = `${dataPath}.columns[${i}]`
      path = here
      known(column, 'type id label unit editable min max required formula')
      string(column.label, 80, false, 'label')
      if (column.unit !== undefined)
        string(column.unit, 24, false, 'unit')
      check(typeof column.type === 'string' && has('string number', column.type), 'declare string or number', 'type')
      if (column.editable !== undefined)
        check(column.editable === true && !chart && column.formula === undefined, 'edit ordinary table columns', 'editable')
      if (column.min !== undefined || column.max !== undefined)
        check(column.editable && column.type === 'number' && number(column.min ?? -1e12) && number(column.max ?? 1e12) && (column.min ?? -1e12) <= (column.max ?? 1e12), 'check numeric editing bounds')
      if (column.required !== undefined)
        check(column.editable && column.type === 'string' && typeof column.required === 'boolean', 'require editable strings')
    })
    path = location
    const changes = gridChanges(state, rowKeys, columns, out)
    const evaluated = inherited
      ? rows
      : rows.map((row, i) => {
          path = `${dataPath}.rows[${i}]`
          known(row, 'id cells')
          check(Array.isArray(row.cells) && row.cells.length === columns.length, 'match column count', 'cells')
          rowScope = dictionary()
          const cells = row.cells.map((cell, j) => {
            path = `${dataPath}.rows[${i}].cells[${j}]`
            const column = columns[j]
            const key = `${row.id}.${column.id}`
            if (column.formula !== undefined)
              check(cell === null, 'use null placeholders for formula columns')
            if (column.formula !== undefined)
              path = `${dataPath}.columns[${j}].formula`
            // The authored pass validated the expression. A locally committed
            // replacement takes its place, including in downstream formulas.
            const value = changes.has(key) ? changes.get(key) : evaluate(column.formula === undefined ? cell : column.formula, column.type)
            if (column.editable && !validCell(column, value))
              issue(`Check ${row.id} · ${column.label}`)
            rowScope[column.id] = { value, type: column.type }
            const review = out.review.find(change => change.row === row.id && change.column === column.id)
            if (review)
              review.before = value
            return value
          })
          rowScope = undefined
          path = location
          return { id: row.id, cells }
        })
    out.columns = [...columns]
    let view = node.transform === undefined ? evaluated : transformRows(node.transform, out.columns, evaluated)
    const owner = node.link === undefined ? null : earlierData(node.link)
    if (owner) {
      check(!owner.link && state.selected === undefined && Object.keys(rowKeys).every(k => owns(owner.keys, k)), 'link matching IDs directly to one selection owner')
      out.selectionId = node.link
      out.locked = owner.locked
    }

    if (node.linkedFilter !== undefined)
      check(owner && typeof node.linkedFilter === 'boolean', 'linkedFilter requires link')
    const selected = owner ? owner.selected : state.selected === undefined ? [] : state.selected
    check(owner || (Array.isArray(selected) && selected.length <= Object.keys(rowKeys).length && selected.every((v, i) => typeof v === 'string' && owns(rowKeys, v) && selected.indexOf(v) === i)), 'select unique rows')
    // A linked projection can have no matching selected rows even when
    // there is an active selection in the owner. Keep both meanings.
    out.selection = selected
    out.selected = selected.filter(key => owns(rowKeys, key))
    out.total = evaluated.length
    const query = state.query === undefined ? '' : string(state.query, 200, true).toLowerCase()
    const filter = state.filter
    if (filter !== undefined) {
      check(record(filter), 'provide a filter')
      known(filter, 'column value')
      if (filter.value !== null)
        string(filter.value, 200, true)
      const j = columnIndex(out.columns, filter.column)
      view = view.filter(row => row.cells[j] === null ? filter.value === null : String(row.cells[j]) === filter.value)
    }

    if (query)
      view = view.filter(row => row.cells.some(cell => cell !== null && String(cell).toLowerCase().includes(query)))
    if (state.descending !== undefined)
      check(typeof state.descending === 'boolean', 'supply a sort direction')
    if (state.sort !== undefined)
      view = sortedRows(view, columnIndex(out.columns, state.sort), state.descending)
    if (state.drill !== undefined)
      check(typeof state.drill === 'boolean', 'use boolean drill')
    if (selected.length && (state.drill || node.linkedFilter))
      view = view.filter(row => selected.includes(row.id))
    out.rows = view
    if (chart) {
      chartScene(node, out, rowKeys, state)
    }
    else {
      for (const key of ['plot', 'annotations', 'targetLine', 'edges', 'zone'])
        check(node[key] === undefined, 'use with chart', key)
      check(state.hidden === undefined && state.collapsed === undefined && state.trace === undefined && state.zoom === undefined, 'use chart controls on a chart')
    }

    // The initial pass checks the authored default. A replacement must
    // report only errors from the calculation the reader actually sees.
    const calculation = state.aggregate === undefined ? node.aggregate : state.aggregate
    if (calculation !== undefined) {
      path = state.aggregate === undefined ? `${location}.aggregate` : `values.${node.id}.aggregate`
      out.analysis = aggregate(out.rows, out.columns, calculation)
      path = location
    }

    out.value = state
    values[node.id] = state
    bindings[node.id] = 'record'
    variables[node.id] = {
      selected: out.selected,
      count: out.rows.length,
      total: evaluated.length,
      result: out.analysis?.total ?? null,
    }
    datasets[node.id] = {
      rows: out.rows,
      columns: out.columns,
      source: out.source,
      keys: rowKeys,
      selected: out.selected,
      link: node.link,
      locked: !active || !!out.disabled,
    }
    if (out.review.length)
      issue('Commit or discard pending cells')
  }

  // Coordinates use a fixed logical width. The tuple format keeps even dense
  // plots within the preview envelope. Labels and paint are separate so the
  // native clients never interpret authored SVG, paths or CSS.
  function chartScene(node, out, rowKeys, state) {
    const { columns, selected } = out
    const plot = string(node.plot, 24, false, 'plot')
    const schedule = has('calendar timeline gantt', plot)
    const graph = has('graph architecture sequence', plot)
    const metric = has('line bar stacked scatter area sparkline multiples heatmap distribution box histogram waterfall funnel treemap composition band', plot)
    check(metric || graph || schedule, 'choose a supported plot', 'plot')
    out.plot = plot
    if (metric) {
      check(columns.length >= 2 && (plot !== 'scatter' || columns[0].type === 'number'), 'include X and Y columns and numeric scatter X', 'columns')
      if (has('histogram waterfall funnel treemap', plot))
        check(columns.length === 2, 'use a label and one series', 'columns')
      if (plot === 'band')
        check(columns.length === 4, 'use X, lower, estimate, upper', 'columns')
      columns.slice(1).forEach((col, i) => {
        check(col.unit === columns[1].unit, 'use the same unit for each series', `columns[${i + 1}].unit`)
        check(col.type === 'number', 'declare numeric series', `columns[${i + 1}].type`)
      })
    }
    else if (schedule) {
      check(columns.length === 3 && columns.every(c => c.type === 'string'), 'use label, start and end timestamp strings')
      check(zoneOffset(node.zone) !== null, 'provide UTC or a signed offset', 'zone')
      out.zone = node.zone
    }
    else {
      check(columns[0].type === 'string', 'provide node labels')
    }

    check(schedule || node.zone === undefined, 'zone needs a schedule')
    const target = node.targetLine
    if (target !== undefined) {
      check(has('line bar stacked scatter area sparkline band', plot) && number(target), 'use a numeric target on a Cartesian plot')
      out.targetLine = target
    }

    if (node.annotations !== undefined) {
      check(Array.isArray(node.annotations) && node.annotations.length <= 20, 'use up to 20 annotations')
      const parent = path
      out.annotations = node.annotations.map((annotation, i) => {
        path = `${parent}.annotations[${i}]`
        check(record(annotation), 'provide an annotation')
        check(owns(rowKeys, id(annotation.row, 'row')), 'choose an existing annotation row', 'row')
        known(annotation, 'row label')
        string(annotation.label, 120, false, 'label')
        return annotation
      })
      path = parent
    }

    if (state.zoom !== undefined)
      check([1, 2, 4].includes(state.zoom), 'zoom 1, 2 or 4 times')
    const hidden = state.hidden === undefined ? [] : state.hidden
    check(Array.isArray(hidden) && hidden.length < columns.length && hidden.every((key, i) => columnIndex(columns, key) > 0 && hidden.indexOf(key) === i), 'hide unique series')
    const series = columns.map((col, i) => i).slice(1).filter(i => !hidden.includes(columns[i].id))
    out.toggleSeries = metric && columns.length > 2 && plot !== 'band'
    check(!hidden.length || (out.toggleSeries && series.length), 'keep a visible series')
    const edges = node.edges === undefined ? [] : node.edges
    check(Array.isArray(edges) && edges.length <= 100 && (graph || schedule || !edges.length), 'use up to 100 dependency edges', 'edges')
    const edgeParent = path
    for (const [i, pair] of edges.entries()) {
      path = `${edgeParent}.edges[${i}]`
      check(Array.isArray(pair) && pair.length === 2, 'supply a pair of row IDs')
      for (const [j, key] of pair.entries()) {
        path = `${edgeParent}.edges[${i}][${j}]`
        check(owns(rowKeys, id(key)) && (j === 0 || key !== pair[0]), 'connect existing, different row IDs')
      }
    }

    path = edgeParent
    if (schedule && edges.length) {
      // Validate every declared dependency, even for filtered or collapsed jobs.
      const parents = new Map()
      for (const [from, to] of edges) {
        if (!parents.has(to))
          parents.set(to, [])
        parents.get(to).push(from)
      }

      const visiting = new Set()

      function visit(job) {
        check(!visiting.has(job), 'remove circular schedule dependencies', 'edges')
        if (!parents.has(job))
          return
        visiting.add(job)
        parents.get(job).forEach(visit)
        visiting.delete(job)
        parents.delete(job)
      }

      for (const job of parents.keys())
        visit(job)
    }

    if (edges.length)
      out.edges = edges

    function reachable(seeds, reverse) {
      const reached = new Set()
      const queue = [...seeds]
      while (queue.length) {
        const key = queue.pop()
        for (const edge of edges) {
          const next = edge[reverse ? 0 : 1]
          if (edge[reverse ? 1 : 0] === key && !reached.has(next)) {
            reached.add(next)
            queue.push(next)
          }
        }
      }

      return [...reached]
    }

    if (state.collapsed !== undefined) {
      const roots = state.collapsed
      check(edges.length && Array.isArray(roots) && roots.length <= limits.rows && roots.every((key, i) => owns(rowKeys, id(key)) && roots.indexOf(key) === i), 'collapse existing nodes')
      const descendants = reachable(roots, false)
      out.rows = out.rows.filter(row => roots.includes(row.id) || !descendants.includes(row.id))
    }

    if (state.trace !== undefined)
      check(edges.length && typeof state.trace === 'boolean', 'trace dependencies')
    if (state.trace)
      out.related = [...new Set([...reachable(selected, true), ...reachable(selected, false)])]
    const rows = out.rows
    if (!rows.length)
      return
    if (rows.some(row => row.cells.includes(null)))
      return issue('Missing input')
    const data = rows.map(row => row.cells)
    const n = rows.length
    const width = 480
    const step = width / n
    const scene = {
      height: 180,
      marks: [],
      labels: [],
      notes: [],
    }
    const marks = scene.marks

    // Each mark is [kind, row, tone, opacity, ...geometry]: kind r (rect x, y, w, h),
    // d (dot x, y), l (line through x, y pairs) or p (filled polygon); row is the data row
    // index, or -1 for decoration. Tones: 0–6 are data series (series j draws with tone
    // j - 1); tone 3 also marks danger (the target line, negative waterfall steps and the
    // critical path); tone 7 is a muted guide (axes, lifelines, unselected links) that
    // never shares a colour with a series.
    function rect(row, color, x, y, w, h, opacity = 1) {
      marks.push(['r', row, color, opacity, x, y, w, h])
    }

    function dot(row, color, x, y) {
      marks.push(['d', row, color, 1, x, y])
    }

    function line(color, points, alpha = 1) {
      marks.push(['l', -1, color, alpha, ...points])
    }

    function label(x, y, text, max = 14) {
      const chars = Array.from(String(text))
      scene.labels.push([x, y, chars.length <= max ? String(text) : `${chars.slice(0, max - 1).join('')}…`])
    }

    function arrow(from, to, color) {
      const [x, y] = to
      const angle = Math.atan2(y - from[1], x - from[0])
      const wing = offset => [x - 7 * Math.cos(angle + offset), y - 7 * Math.sin(angle + offset)]
      line(color, [...from, x, y, ...wing(-0.5), x, y, ...wing(0.5)])
    }

    const links = edges.map(pair => pair.map(key => rows.findIndex(row => row.id === key))).filter(pair => !pair.includes(-1))
    const primary = data.map(cells => cells[1])
    if (graph || schedule) {
      const times = schedule ? data.map(cells => [instant(cells[1]), instant(cells[2])]) : []
      if (schedule && times.some(([a, b]) => a === null || b === null || b < a))
        return issue('Use valid timestamps in start–end order')
      const positions = []
      const ends = []
      const order = []
      const level = []
      const duration = []
      const parent = []
      // Longest dependency chain by work duration, independent of lane order.
      for (let k = 0; k < n; k++) {
        const i = data.findIndex((_, j) => !order.includes(j) && links.every(([a, b]) => b !== j || order.includes(a)))
        if (i < 0)
          break
        const inputs = links.filter(pair => pair[1] === i).map(pair => pair[0])
        const first = inputs.sort((a, b) => duration[b] - duration[a])[0]
        parent[i] = first
        duration[i] = (duration[first] || 0) + (schedule ? times[i][1] - times[i][0] : 1)
        level[i] = 1 + Math.max(-1, ...inputs.map(a => level[a]))
        order.push(i)
      }

      if (schedule && links.length) {
        out.critical = []
        // Prefer terminal milestones when several jobs finish together.
        const finish = Math.max(...duration)
        let index = order.filter(i => duration[i] === finish).at(-1)
        while (index !== undefined) {
          out.critical.unshift(rows[index].id)
          index = parent[index]
        }
      }

      if (plot === 'calendar') {
        const offset = zoneOffset(node.zone)
        const days = times.map(([start]) => Math.floor((start + offset) / 86400000))
        const weeks = [...new Set(days.map(day => day - ((day + 4) % 7 + 7) % 7))].sort((a, b) => a - b)
        const w = width / 7
        const counts = new Map()
        const weekHeight = []
        for (let j = 0; j < 7; j++)
          label((j + 0.5) * w, 10, ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'][j])
        let top = 24
        for (const week of weeks) {
          const lines = Math.max(...days.slice().filter(day => day >= week && day < week + 7).map(day => days.filter(d => d === day).length))
          weekHeight.push(top)
          for (let j = 0; j < 7; j++)
            label((j + 0.5) * w, top + 8, new Date((week + j) * 86400000).toISOString().slice(5, 10))
          top += 26 + lines * 20
        }

        days.forEach((day, i) => {
          const j = weeks.findIndex(week => day >= week && day < week + 7)
          const line = counts.get(day) || 0
          const x = (day - weeks[j]) * w
          const y = weekHeight[j] + 18 + line * 20
          rect(i, 0, x + 1, y, w - 2, 18, 0.22)
          label(x + w / 2, y + 9, data[i][0], 8)
          counts.set(day, line + 1)
        })
        scene.height = top
      }
      else if (schedule) {
        const start = Math.min(...times.map(pair => pair[0]))
        const end = Math.max(...times.map(pair => pair[1]))
        const offset = zoneOffset(node.zone)
        const local = t => new Date(t + offset).toISOString().slice(0, 19).replace('T', ' ')
        scene.axis = [local(start), local(end)]
        const x = stamp => 6 + (stamp - start) / (end - start || 1) * (width - 12)
        const lanes = []
        for (const i of data.map((_, i) => i).sort((a, b) => times[a][0] - times[b][0])) {
          const [a, b] = times[i]
          const free = lanes.findIndex(stop => stop + 85 <= x(a))
          const lane = plot === 'timeline' && free >= 0 ? free : lanes.length
          const y = lane * 40 + 27
          lanes[lane] = x(b)
          const color = out.critical?.includes(rows[i].id) ? 3 : 0
          label(Math.max(42, Math.min(438, x(a) + 32)), y - 16, data[i][0], 10)
          if (a === b)
            dot(i, color, x(a), y)
          else
            rect(i, color, x(a), y - 6, Math.max(1, x(b) - x(a)), 12)
          positions[i] = [x(a), y]
          ends[i] = [x(b), y]
        }

        scene.height = lanes.length * 40
      }
      else if (plot === 'sequence') {
        const spacing = width / n
        scene.height = 40 + links.length * 26
        data.forEach((cells, i) => {
          const x = spacing * (i + 0.5)
          rect(i, 0, i * spacing + 1, 0, Math.max(1, spacing - 2), 24, 0.2)
          label(x, 12, cells[0], Math.max(1, Math.floor(spacing / 8)))
          line(7, [x, 24, x, scene.height], 0.5)
        })
        links.forEach(([a, b], i) => {
          const y = 40 + i * 26
          arrow([(a + 0.5) * spacing, y], [(b + 0.5) * spacing, y], 0)
          dot(b, 0, (b + 0.5) * spacing, y)
        })
      }
      else {
        const ranks = new Map()
        data.forEach((cells, i) => {
          const key = order.length === n && links.length ? level[i] : Math.floor(i / 3)
          if (!ranks.has(key))
            ranks.set(key, [])
          ranks.get(key).push(i)
        })
        let top = 0
        for (const rank of [...ranks.keys()].sort((a, b) => a - b)) {
          const indices = ranks.get(rank)
          const w = width / Math.min(3, indices.length)
          indices.forEach((i, j) => {
            const x = w * ((j % 3) + 0.5)
            const y = top + Math.floor(j / 3) * 64
            rect(i, rank % 3, x - 68, y, 136, 34, 0.25)
            label(x, y + 17, data[i][0], 16)
            positions[i] = [x, y]
            ends[i] = [x, y + 34]
          })
          top += Math.ceil(indices.length / 3) * 64
        }

        scene.height = top - 26
      }

      if (ends.length) {
        for (const [a, b] of links)
          arrow(ends[a], positions[b], selected.includes(rows[a].id) || selected.includes(rows[b].id) ? 0 : 7)
      }
    }
    else if (plot === 'histogram') {
      const lo = Math.min(...primary)
      const hi = Math.max(...primary)
      const count = lo === hi ? 1 : Math.ceil(Math.sqrt(n))
      const bins = Array.from({ length: count }, () => [])
      primary.forEach((v, i) => bins[Math.min(count - 1, Math.floor((v - lo) / (hi - lo || 1) * count))].push(i))
      const unit = 180 / Math.max(...bins.map(bin => bin.length))
      bins.forEach((bin, i) => {
        bin.forEach((index, j) => rect(index, 0, i * width / count + 1, 180 - (j + 1) * unit, width / count - 2, unit))
        scene.notes.push(`${rounded(lo + i * (hi - lo) / count)}–${rounded(lo + (i + 1) * (hi - lo) / count)} · ${bin.length}`)
      })
      scene.axis = [lo, hi]
      scene.scale = [0, Math.max(...bins.map(bin => bin.length))]
    }
    else if (plot === 'box' || plot === 'distribution') {
      const samples = data.flatMap(cells => series.map(j => cells[j]))
      const lo = Math.min(...samples)
      const hi = Math.max(...samples)
      const x = value => hi === lo ? width / 2 : 5 + (width - 10) * (value - lo) / (hi - lo)
      scene.axis = [lo, hi]
      scene.height = 60 * series.length
      series.forEach((j, k) => {
        const y = k * 60 + 30
        const values = data.map(cells => cells[j])
        const summary = [0, 25, 50, 75, 100].map(p => percentile(values, p))
        const [low, q1, median, q3, high] = summary.map(x)
        if (plot === 'box') {
          line(j - 1, [low, y, high, y])
          rect(-1, j - 1, q1, y - 15, q3 - q1, 30, 0.3)
          line(j - 1, [median, y - 15, median, y + 15])
        }

        values.forEach((v, i) => dot(i, j - 1, x(v), plot === 'box' ? y : y + 6 * (i % 7 - 3)))
        scene.notes.push(`${columns[j].label} · min / Q1 / median / Q3 / max · ${summary.map(rounded).join(' / ')}`)
      })
    }
    else if (plot === 'treemap' || plot === 'funnel') {
      if (primary.some(v => v < 0))
        return issue('Use positive sizes')
      const total = primary.reduce((sum, value) => sum + value, 0)
      if (!total)
        return issue('Include a non-zero size')
      if (plot === 'funnel') {
        scene.height = n * 32
        primary.forEach((value, i) => {
          const w = width * value / Math.max(...primary)
          rect(i, 0, (width - w) / 2, i * 32, w, 30, 0.32)
          label(width / 2, i * 32 + 15, `${data[i][0]} · ${value}`, 44)
        })
      }
      else {
        const queue = [{
          x: 0,
          y: 0,
          w: width,
          h: 230,
          sum: total,
          items: primary.map((_, i) => i).filter(i => primary[i] > 0),
        }]
        scene.height = 230
        while (queue.length) {
          const {
            x,
            y,
            w,
            h,
            items,
            sum,
          } = queue.pop()
          if (items.length === 1) {
            const i = items[0]
            rect(i, i % 6, x, y, Math.max(0, w - 1), Math.max(0, h - 1), 0.36)
            if (w >= 28 && h >= 22)
              label(x + w / 2, y + h / 2, data[i][0], Math.floor(w / 9))
            continue
          }

          const split = Math.floor(items.length / 2)
          const parts = [items.slice(0, split), items.slice(split)]
          let offset = 0
          for (const part of parts) {
            const weight = part.reduce((s, i) => s + primary[i], 0)
            const f = weight / sum
            queue.push({
              x: x + (w >= h ? w * offset : 0),
              y: y + (w < h ? h * offset : 0),
              w: w >= h ? w * f : w,
              h: w >= h ? h : h * f,
              items: part,
              sum: weight,
            })
            offset += f
          }
        }
      }
    }
    else {
      const stacked = plot === 'stacked' || plot === 'composition'
      const values = data.map(cells => series.map(j => cells[j]))
      const sums = values.map(row => row.reduce((sum, v) => sum + v, 0))
      if (stacked && values.some(row => row.some(v => v < 0)))
        return issue('Use nonnegative sizes')
      if (plot === 'band' && values.some(([a, b, c]) => a > b || b > c))
        return issue('Check lower, estimate and upper values')
      const waterfall = [0]
      for (const value of primary)
        waterfall.push(waterfall.at(-1) + value)
      const domain = plot === 'waterfall' ? waterfall : plot === 'composition' ? [100] : stacked ? sums : values.flat()
      const min = Math.min(0, target ?? 0, ...domain)
      const max = Math.max(0, target ?? 0, ...domain) || (min ? 0 : 1)
      scene.scale = [min, max]
      const xValues = data.map(cells => cells[0])
      const scatter = plot === 'scatter'
      const left = scatter ? Math.min(...xValues) : xValues[0]
      const right = scatter ? Math.max(...xValues) : xValues[n - 1]
      scene.axis = [left, right]
      const x = i => scatter && left !== right ? width * (xValues[i] - left) / (right - left) : scatter ? width / 2 : step * (i + 0.5)
      const panels = plot === 'multiples'
      const heat = plot === 'heatmap'
      const h = panels ? 80 : heat ? 38 : 180
      scene.height = panels || heat ? h * series.length : h
      const y = value => (max - value) / (max - min) * h
      if (!heat && !panels)
        line(7, [0, y(0), width, y(0)], 0.55)
      if (plot === 'band') {
        const points = k => values.map((row, i) => [x(i), y(row[k])])
        marks.push(['p', -1, 1, 0.2, ...points(0).flat(), ...points(2).reverse().flat()])
      }

      series.forEach((j, k) => {
        const top = panels || heat ? k * h : 0
        if (panels)
          line(7, [0, top + y(0), width, top + y(0)], 0.5)
        if (has('line area sparkline multiples band', plot)) {
          const points = values.flatMap((row, i) => [x(i), top + y(row[k])])
          if (plot === 'area')
            marks.push(['p', -1, j - 1, 0.15, x(0), y(0), ...points, x(n - 1), y(0)])
          line(j - 1, points, plot === 'band' && k !== 1 ? 0.4 : 1)
        }

        values.forEach((row, i) => {
          if (heat) {
            rect(i, j - 1, i * step, top, Math.max(1, step - 1), h - 1, 0.1 + 0.9 * ((row[k] - min) / (max - min)))
          }
          else if (stacked || plot === 'waterfall' || plot === 'bar') {
            const scale = plot === 'composition' ? 100 / (sums[i] || 1) : 1
            const base = plot === 'waterfall' ? waterfall[i] : stacked ? row.slice(0, k).reduce((sum, v) => sum + v, 0) * scale : 0
            const w = step * 0.85 / (stacked ? 1 : series.length)
            const a = y(base)
            const b = y(base + row[k] * scale)
            rect(i, plot === 'waterfall' && row[k] < 0 ? 3 : j - 1, step * (i + 0.075) + (stacked ? 0 : w * k), Math.min(a, b), w, Math.abs(a - b))
          }
          else {
            dot(i, j - 1, x(i), top + y(row[k]))
          }
        })
      })
      if (target !== undefined)
        line(3, [0, y(target), width, y(target)])
    }

    for (const mark of marks) {
      for (let i = 3; i < mark.length; i++) {
        check(Number.isFinite(mark[i]), 'reduce the chart range')
        mark[i] = Math.round(mark[i] * 100) / 100
      }
    }

    out.scene = scene
  }

  // Geometry is a bounded, normalized scene. Every visible item has a text
  // equivalent, even when several markers share a cluster or a span is tiny.
  function explorer(node, out) {
    const location = path
    const map = node.kind === 'map'
    const trace = node.kind === 'trace'
    const field = map ? 'features' : trace ? 'spans' : 'states'
    const items = node[field]
    const keys = choices(items, 60, field)
    const source = string(node.source, 300, false, 'source')
    const interval = node.intervalMs === undefined ? 1500 : node.intervalMs
    check(Number.isInteger(interval) && interval >= 500 && interval <= 10000, 'choose 500 to 10000 milliseconds', 'intervalMs')
    known(node, `id kind label help visible disabled tone source intervalMs ${field}${trace ? ' resourceUnit' : ''}`)
    for (const [i, item] of items.entries()) {
      path = `${location}.${field}[${i}]`
      string(item.label, 100, false, 'label')
      if (item.detail !== undefined)
        string(item.detail, 500, false, 'detail')
    }

    const edit = owns(edits, node.id) ? edits[node.id] : {}
    const controls = `values.${node.id}`
    path = controls
    check(record(edit), 'provide view settings')
    known(edit, map ? 'focus zoom hidden measure' : trace ? 'focus zoom mode' : 'focus')
    const zoom = edit.zoom === undefined ? 1 : edit.zoom
    check([1, 2, 4].includes(zoom), 'choose zoom 1, 2 or 4', 'zoom')
    const view = {
      source,
      interval,
      zoom,
      entries: [],
      marks: [],
    }
    if (edit.focus !== undefined)
      check(owns(keys, id(edit.focus, 'focus')), 'choose an existing item', 'focus')
    path = location

    if (map) {
      spatial(node, edit, view)
    }
    else if (trace) {
      profile(node, edit, view)
    }
    else {
      const reached = new Set([items[0].id])
      const links = new Map()
      for (const [i, item] of items.entries()) {
        path = `${location}.states[${i}]`
        known(item, 'id label detail next')
        const next = item.next === undefined ? [] : item.next
        check(Array.isArray(next) && next.length <= 8, 'provide up to eight transitions', 'next')
        for (const [j, key] of next.entries()) {
          path = `${location}.states[${i}].next[${j}]`
          check(owns(keys, id(key)) && key !== item.id && next.indexOf(key) === j, 'link distinct other states')
        }

        links.set(item.id, next)
        view.entries.push({ ...item, next })
      }

      // Cycles are allowed. Playback is user-started and bounded by the host.
      for (const key of reached)
        links.get(key).forEach(target => reached.add(target))
      path = location
      check(reached.size === items.length, 'connect every state to the first state', 'states')
    }

    path = controls
    const currentItem = edit.focus === undefined ? view.entries[0] : view.entries.find(item => item.id === edit.focus)
    check(currentItem, 'choose a visible item', 'focus')
    view.focus = currentItem.id
    view.selection = [currentItem.label, currentItem.caption, currentItem.source].filter(Boolean).join(' · ')
    out.selected = [view.focus]
    out.explorer = view
    out.value = values[node.id] = edit
    bindings[node.id] = 'record'
    variables[node.id] = {
      selected: out.selected,
      total: items.length,
      count: view.entries.length,
      result: trace ? currentItem.duration : map ? currentItem.distance : null,
    }
    path = location
  }

  function spatial(node, edit, view) {
    const location = path
    const layers = new Set()
    const vertices = []
    const controls = `values.${node.id}`
    for (const [i, item] of node.features.entries()) {
      const here = `${location}.features[${i}]`
      path = here
      known(item, 'id label detail shape layer points')
      check(has('point path region', item.shape), 'use point, path or region', 'shape')
      layers.add(string(item.layer, 60, false, 'layer'))
      check(Array.isArray(item.points) && (item.shape === 'point' ? item.points.length === 1 : item.points.length >= (item.shape === 'region' ? 3 : 2)), 'use one marker, at least two path vertices or three region vertices', 'points')
      for (const [j, pair] of item.points.entries()) {
        path = `${here}.points[${j}]`
        check(Array.isArray(pair) && pair.length === 2, 'supply [longitude, latitude]')
        path = `${here}.points[${j}][0]`
        check(number(pair[0]) && Math.abs(pair[0]) <= 180, 'use a longitude in degrees')
        path = `${here}.points[${j}][1]`
        check(number(pair[1]) && Math.abs(pair[1]) <= 90, 'use a latitude in degrees')
        vertices.push(pair)
      }

      path = here
      check(vertices.length <= 240, 'use up to 240 vertices per map', 'points')
    }

    view.layers = [...layers]
    path = controls
    const hidden = edit.hidden === undefined ? [] : edit.hidden
    check(Array.isArray(hidden) && hidden.length < layers.size && hidden.every((name, i) => layers.has(name) && hidden.indexOf(name) === i), 'keep at least one layer and hide each layer once', 'hidden')
    const visible = node.features.filter(item => !hidden.includes(item.layer))
    const origin = visible.find(item => item.id === edit.measure)
    check(edit.measure === undefined || origin?.shape === 'point', 'measure from a visible marker', 'measure')
    // Unwrap across the largest empty arc so Pacific routes cross the date
    // line locally. Keep a stable extent as the reader toggles layers.
    const radians = Math.PI / 180
    const lons = vertices.map(p => p[0]).sort((a, b) => a - b)
    const lats = vertices.map(p => p[1])
    const north = Math.max(...lats)
    const south = Math.min(...lats)
    let cut = lons[0]
    let gap = cut + 360 - lons.at(-1)
    for (let i = 1; i < lons.length; i++) {
      if (lons[i] - lons[i - 1] > gap) {
        gap = lons[i] - lons[i - 1]
        cut = lons[i]
      }
    }

    const ratio = Math.cos((north + south) / 2 * radians)
    const span = (360 - gap) * ratio
    const scale = 0.86 / Math.max(span, (north - south) * 2, 1e-8)

    function projectPoint([lon, lat]) {
      const east = (lon < cut ? lon + 360 : lon) - cut
      return [rounded(0.5 + (east * ratio - span / 2) * scale), rounded(0.5 + (north + south - lat * 2) * scale)]
    }

    function km([x, y], [a, b]) {
      const h = Math.sin((b - y) * radians / 2) ** 2 + Math.cos(y * radians) * Math.cos(b * radians) * Math.sin((a - x) * radians / 2) ** 2
      return 12742 * Math.asin(Math.sqrt(Math.min(1, h)))
    }

    const clusters = new Map()
    for (const item of visible) {
      let distance = 0
      const points = item.points
      for (let i = 1; i < points.length; i++)
        distance += km(points[i - 1], points[i])
      if (item.shape === 'region')
        distance += km(points.at(-1), points[0])
      if (item.shape === 'point' && origin)
        distance = km(origin.points[0], points[0])

      // Read like the hosts' measure pill. The program has no locale, so the decimal
      // separator is a dot; distance keeps the measured value for expressions.
      const shown = distance >= 100 ? Math.round(distance) : Math.round(distance * 10) / 10
      const caption = item.shape === 'point'
        ? `${item.layer} · ${points[0][0]}°, ${points[0][1]}°${origin ? ` · ${shown} km (${origin.label})` : ''}`
        : `${item.layer} · ${shown} km`
      const xy = points.flatMap(projectPoint)
      const mark = {
        id: item.id,
        shape: item.shape,
        xy,
        color: view.layers.indexOf(item.layer),
      }
      if (item.shape === 'point') {
        const cell = `${Math.floor(xy[0] * 16 * view.zoom)}:${Math.floor(xy[1] * 8 * view.zoom)}`
        const shared = clusters.get(cell)
        if (shared) {
          shared.count++
          if (item.id === edit.focus)
            Object.assign(shared, mark)
        }
        else {
          mark.count = 1
          clusters.set(cell, mark)
        }
      }
      else {
        view.marks.push(mark)
      }

      view.entries.push({ ...item, caption, distance: rounded(distance) })
    }

    view.marks.push(...clusters.values())
  }

  function profile(node, edit, view) {
    const location = path
    const roots = []
    const tree = new Map()
    const unit = node.resourceUnit === undefined ? undefined : string(node.resourceUnit, 32, false, 'resourceUnit')
    let end = 0
    let peak = 0
    for (const [i, item] of node.spans.entries()) {
      path = `${location}.spans[${i}]`
      known(item, 'id label detail start duration parent resource logs source snippet')
      check(number(item.start) && item.start >= 0, 'use a nonnegative millisecond offset', 'start')
      check(number(item.duration) && item.duration >= 0.001 && item.start + item.duration <= 1e12, 'provide 0.001 ms or more within the timeline', 'duration')
      if (item.logs !== undefined) {
        check(Array.isArray(item.logs) && item.logs.length <= 12, 'provide at most twelve related log lines', 'logs')
        item.logs.forEach((v, j) => string(v, 300, false, `logs[${j}]`))
      }

      if (item.source !== undefined)
        string(item.source, 180, false, 'source')
      if (item.snippet !== undefined)
        string(item.snippet, 1500, false, 'snippet')
      if (unit || item.resource !== undefined) {
        check(unit && number(item.resource) && item.resource >= 0, 'declare resourceUnit and nonnegative values for every span', 'resource')
        peak = Math.max(peak, item.resource)
      }

      const parent = tree.get(item.parent)
      const level = parent ? parent.level + 1 : 0
      check(item.parent === undefined || (parent && level < 12), 'choose an earlier parent up to twelve levels deep', 'parent')
      const caption = `${item.start} ms + ${item.duration} ms${unit ? ` · ${item.resource} ${unit}` : ''}`
      const branch = { item: { ...item, level, caption }, level, children: [] }
      tree.set(item.id, branch)
      ;(parent ? parent.children : roots).push(branch)
      end = Math.max(end, item.start + item.duration)
    }

    const mode = edit.mode === undefined ? 'waterfall' : edit.mode
    path = `values.${node.id}`
    check(mode === 'waterfall' || mode === 'flame' || (unit && mode === 'resources'), 'use waterfall, flame or available resources', 'mode')
    view.mode = mode
    view.resourceUnit = unit
    const levels = Math.max(...[...tree.values()].map(item => item.level)) + 1
    const n = tree.size

    // Flame widths scale children by their parent's duration, leaving its own
    // time as a gap. Concurrent children that exceed the parent divide its slot
    // by duration instead, so they never draw on top of a sibling.
    function bars(branches, left, width, parentDuration) {
      const sum = branches.reduce((total, b) => total + b.item.duration, 0)
      const scale = Math.max(sum, parentDuration)
      for (const branch of branches) {
        const item = branch.item
        const share = item.duration / scale * width
        const index = view.entries.length
        const position = mode === 'flame' ? levels - 1 - item.level : index
        const step = 1 / (mode === 'flame' ? levels : n)
        const x = mode === 'flame' ? left : mode === 'resources' ? 0 : item.start / end
        const w = mode === 'flame' ? share : mode === 'resources' ? peak ? item.resource / peak : 0 : item.duration / end
        view.entries.push(item)
        view.marks.push({
          id: item.id,
          shape: 'bar',
          color: item.level,
          xy: [x, (position + 0.08) * step, w, step * 0.84].map(rounded),
        })
        bars(branch.children, left, share, item.duration)
        left += share
      }
    }

    bars(roots, 0, 1, 0)
  }

  const props = {
    layout: 'children columns',
    repeating: 'fields min max',
    decoration: '',
    content: '',
    output: 'value unit max detail',
    input: 'value unit required min max step options validate message format suggestions',
    inspection: 'files hunks payload compare hints events artifact before pages cues',
    data: 'columns rows source plot from link linkedFilter transform aggregate edges annotations targetLine zone',
    explorer: 'source features spans states intervalMs resourceUnit',
    other: 'target items',
  }

  function renderNode(node, group, key, kind, shown, here) {
    const out = { id: key, kind, label: '' }
    const show = node.visible === undefined ? true : (evaluate(node.visible, 'boolean', 'visible') ?? !!errors[key])
    check(typeof show === 'boolean', 'use boolean visibility', 'visible')
    const active = show && shown
    // The host retains private edits for later restoration. This call has a
    // fresh copy, so inactive fields can evaluate from authored defaults.
    if (!active && owns(edits, key))
      delete edits[key]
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

      if (kind === 'tabs' || kind === 'steps')
        check(Array.isArray(node.children) && node.children.every(child => record(child) && has(types.layout, child.kind) && child.label), 'label each tab container', 'children')
    }
    else if (group === 'input') {
      if (node.required !== undefined)
        check(typeof node.required === 'boolean', 'use a boolean required flag', 'required')
      field(node, out)
      specialized(node, out)
      if (node.validate !== undefined) {
        const pass = evaluate(node.validate, 'boolean', 'validate') ?? false
        check(typeof pass === 'boolean', 'supply a boolean validation rule')
        if (!pass && !errors[key]) {
          out.customError = true
          issue(string(node.message, 160, false, 'message'))
        }
      }
    }
    else if (group === 'explorer') {
      explorer(node, out)
    }
    else if (group === 'repeating') {
      repeatGroup(node, out)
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
    else if (group === 'inspection') {
      inspection(node, out)
    }
    else if (group === 'data') {
      dataset(node, out, active)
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

  function build(nodes, parent, depth, shown, region = '') {
    path = parent
    check(depth <= limits.depth && Array.isArray(nodes) && nodes.length && nodes.length <= limits.nodes, 'use 1–80 nodes and at most six levels')
    const result = []
    nodes.forEach((node, index) => {
      const here = locations.get(node) ?? `${parent}[${index}]`
      path = here
      check(record(node) && ++count <= limits.nodes, 'provide at most 80 nodes')
      const key = id(node.id, 'id')
      current = key
      check(!owns(seen, key), 'use a unique id', 'id')
      seen[key] = true
      const kind = node.kind
      const group = Object.keys(types).find(k => has(types[k], kind))
      check(group, 'choose a supported component', 'kind')
      if (node.disabled === true && owns(edits, key))
        check(false, 'omit edits for permanently disabled controls', 'disabled')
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
        check(group === 'input' || group === 'data' || group === 'inspection' || group === 'explorer' || kind === 'jump', 'disable individual controls', 'disabled')
      if (group === 'input') {
        const numeric = has('slider number', kind)
        check(numeric || node.step === undefined, 'step needs a numeric field', 'step')
        check(numeric || kind === 'multi' || (node.min === undefined && node.max === undefined), 'bounds need a numeric field or multi')
        check(has('multi radio segmented select', kind) || node.options === undefined, 'options need a choice field', 'options')
      }

      const cached = previous?.entries[key]
      const reuse = group !== 'data' && cached && cached.shown === shown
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
        out.children = build(node.children, `${here}.children`, depth + 1, active, out.label || region)
      if (kind === 'jump')
        targets.push({ out, here })
      if (active) {
        anchors[key] = true
        if (out.customError)
          authoredErrors.push(key)
        result.push(out)
        const title = instances.has(node) ? `${region || key} · ${out.label}` : out.label
        if (group === 'input' || group === 'output') {
          const value = out.value
          const selected = Array.isArray(value) ? value : [value]
          const display = out.options
            ? selected.filter(v => v !== null).map((v) => {
                const option = out.options.find(o => o.id === v)
                return option.label + (option.resource ? ` (${option.resource})` : '')
              }).join(', ')
            : value
          draft.push(`${title}: ${display === null || display === '' ? '—' : display}${out.unit ? ` ${out.unit}` : ''}`)
        }

        if (group === 'repeating') {
          for (const [index, row] of out.value.entries())
            draft.push(`${title} ${index + 1} · ${out.fields.map(f => `${f.label} = ${row[f.id] ?? ''}`).join(', ')}`)
        }

        if (group === 'explorer')
          draft.push(`${title}: ${out.explorer.selection}`)

        if (group === 'inspection' && out.inspect.review)
          draft.push(`${title}: ${out.inspect.review}`)

        if (group === 'data') {
          const selected = out.selected ?? out.value.selected
          // Exports already serialize the projected cells. Do not copy
          // private edits to other rows through a second, unfiltered path.
          if (selected?.length) {
            exportExclusions.add(draft.length)
            draft.push(`${title}: ${selected.join(', ')}`)
          }

          if (out.value.committed?.length) {
            exportExclusions.add(draft.length)
            draft.push(`${title} · ${JSON.stringify(out.value.committed)}`)
          }
        }
      }
      else {
        delete errors[key]
      }
    })
    return result
  }

  // Only renderable, visible state enters a follow-up. No memo, inactive field,
  // draft cell or host action ever crosses the conversation boundary here.
  function project(doc, source, nodes, valid) {
    let fingerprint = 2166136261
    for (let i = 0; i < source.length; i++)
      fingerprint = Math.imul(fingerprint ^ source.charCodeAt(i), 16777619)
    const revision = (fingerprint >>> 0).toString(16).padStart(8, '0')
    const changes = dictionary()
    const resources = []
    const selected = dictionary()
    const explanation = []
    const visible = dictionary()

    function inspect(items) {
      for (const node of items) {
        visible[node.id] = node
        if (owns(edits, node.id) && owns(values, node.id)) {
          const value = values[node.id]
          if (has(types.data, node.kind)) {
            const { pending, ...applied } = value
            changes[node.id] = applied
          }
          else if (node.inspect) {
            // Search and fold state, local attachments and unreviewed patch
            // decisions never form part of a structured return.
            if (node.kind === 'diff' && node.inspect.review)
              changes[node.id] = { reviews: value.reviews }
            if (node.kind === 'visual' || node.kind === 'media')
              changes[node.id] = { selection: node.inspect.selection }
            if (node.kind === 'sourceTree' && node.inspect.selection)
              changes[node.id] = { selection: node.inspect.selection }
          }
          else {
            changes[node.id] = value
          }
        }

        if (node.options) {
          const ids = Array.isArray(node.value) ? node.value : node.value === null ? [] : [node.value]
          if (ids.length)
            selected[node.id] = ids
          for (const option of node.options) {
            if (ids.includes(option.id) && option.resource)
              resources.push(option.resource)
          }
        }

        if (node.selected?.length)
          selected[node.id] = node.selected
        if (node.children)
          inspect(node.children)
      }
    }

    inspect(nodes)

    function describe(items) {
      for (const node of items) {
        const rendered = visible[node.id]
        if (!rendered)
          continue
        if (Array.isArray(node.value) && has(types.output, node.kind)) {
          const dependencies = []

          function explain(value) {
            if (!Array.isArray(value))
              return
            if (value[0] === 'get') {
              const control = visible[value[1]]
              if (control && !record(control.value))
                dependencies.push(`${control.label} = ${control.value ?? '—'}`)
            }
            else {
              value.slice(1).forEach(explain)
            }
          }

          explain(node.value)
          explanation.push(`${rendered.label} = ${JSON.stringify(node.value)} → ${rendered.value ?? '—'} ${rendered.unit ?? ''}\n${[...new Set(dependencies)].join(' · ')}`)
        }

        if (rendered.explorer)
          explanation.push(`${rendered.label} · ${rendered.explorer.entries.length} · ${rendered.explorer.source}`)
        if (rendered.source && rendered.columns)
          explanation.push(`${rendered.label} · ${rendered.rows.length}/${rendered.total} · ${rendered.source}`)
        if (node.children)
          describe(node.children)
      }
    }

    if (doc.assumptions)
      explanation.push(doc.assumptions)
    describe(doc.nodes)
    const fields = {
      blockId: doc.id,
      revision,
      changes,
      selected,
      resources,
    }
    const text = draft.join('\n')
    const review = `${text}\n\n${JSON.stringify(fields)}`
    const details = prefix(explanation.join('\n\n'), 12000)
    return {
      revision,
      explanation: details,
      questionId: doc.questionId,
      questionField: doc.questionField,
      review: valid && review.length <= 32000 ? review : '',
    }
  }

  function portable(result, format) {
    const rows = [['block', 'revision', 'section', 'key', 'value', 'unit', 'source']]
    rows.push([result.id, result.revision, 'Summary', 'Assumptions', result.explanation, '', result.summary])
    const lines = [`# ${result.summary}`, '', `${result.id} · ${result.revision}`, '']
    const cell = v => String(v ?? '—').replace(/[\r\n]/g, ' ').replace(/\|/g, '\\|')

    function add(nodes) {
      for (const node of nodes) {
        if (node.columns && Array.isArray(node.rows) && has(types.data, node.kind)) {
          const {
            pending,
            committed,
            selected,
            ...filters
          } = node.value
          lines.push(`## ${node.label}`, node.source, '', `Filters and selection: ${JSON.stringify(filters)}`, '')
          const cols = node.columns
          rows.push([result.id, result.revision, node.label, 'View', JSON.stringify(filters), '', node.source])
          const table = ['Row', ...cols.map(c => c.label + (c.unit ? ` (${c.unit})` : ''))]
          lines.push(`| ${table.map(cell).join(' | ')} |`, `| ${table.map(() => '---').join(' | ')} |`)
          const chosen = node.selection ?? []
          for (const row of node.rows) {
            if (chosen.length && !chosen.includes(row.id))
              continue
            lines.push(`| ${[row.id, ...row.cells].map(cell).join(' | ')} |`)
            row.cells.forEach((value, i) => rows.push([result.id, result.revision, `${node.id}.${row.id}`, cols[i].label, value, cols[i].unit ?? '', node.source]))
          }

          lines.push('')
        }
        else if (node.explorer) {
          const view = node.explorer
          rows.push([result.id, result.revision, node.id, node.label, view.selection, '', view.source])
          lines.push(`${cell(node.label)} · ${cell(view.source)}`, '')
        }
        else if (node.inspect) {
          const view = node.inspect
          const chosen = view.review || view.selection
          if (node.kind !== 'upload' && chosen) {
            const selected = view.entries.find(entry => entry.id === node.value.focus)
            const reference = view.image || view.artifact || view.source || selected?.source
            // A visual binding describes the primary artifact only, not the
            // comparison image a reader can select instead.
            const provenance = view.image && view.image !== view.artifact ? undefined : node.help
            const source = [reference, provenance].filter(Boolean).join(' · ')
            rows.push([result.id, result.revision, node.id, node.label, chosen, '', source || result.summary])
            if (!view.review)
              lines.push(`${cell(node.label)} · ${cell(chosen)}`)
            if (source)
              lines.push(cell(source))
            lines.push('')
          }
        }
        else if (owns(node, 'value')) {
          const ids = Array.isArray(node.value) ? node.value : [node.value]
          const references = (node.options ?? []).filter(option => ids.includes(option.id) && option.resource).map(option => option.resource)
          const source = references.length ? [node.help, ...references].filter(Boolean).join(' · ') : result.summary
          rows.push([result.id, result.revision, node.id, node.label, JSON.stringify(node.value), node.unit ?? '', source])
          if (references.length)
            lines.push(`${cell(node.label)} · ${cell(source)}`, '')
        }
        else if (node.kind === 'text' && node.help?.startsWith('Snapshot · ')) {
          rows.push([result.id, result.revision, node.id, node.label, node.label, '', node.help])
          lines.push(`${cell(node.label)} · ${cell(node.help)}`, '')
        }

        if (node.children)
          add(node.children)
      }
    }

    add(result.nodes)
    const exportedDraft = draft.filter((_, index) => !exportExclusions.has(index)).join('\n')
    if (format === 'markdown')
      return lines.concat(exportedDraft, '', result.explanation).join('\n')
    if (format === 'json') {
      return JSON.stringify({
        id: result.id,
        revision: result.revision,
        summary: result.summary,
        draft: exportedDraft,
        explanation: result.explanation,
        rows,
      }, null, 2)
    }

    check(format === 'csv', 'choose csv, json or markdown')
    return rows.map(row => row.map((v) => {
      const text = String(v ?? '')
      const guarded = typeof v === 'string' && /^\s*[=+@-]/.test(text) ? `'${text}` : text
      return `"${guarded.replace(/"/g, '""')}"`
    }).join(',')).join('\r\n')
  }

  try {
    const request = JSON.parse(input)
    check(record(request), 'provide an object')
    if (typeof request.text === 'string')
      return JSON.stringify(parts(request.text))
    path = 'source'
    if (typeof request.source === 'string')
      request.source = request.source.replace(/\r\n/g, '\n')
    const doc = parse(request.source, limits.source)
    check(record(doc), 'provide a document')
    summary = string(doc.summary, 500, false, 'summary')
    check(doc.version === 1, 'unsupported version, use 1', 'version')
    known(doc, 'version id summary nodes templates datasets questionId questionField assumptions')
    if (doc.questionId !== undefined)
      check(typeof doc.questionId === 'string' && /^[a-f0-9]{64}$/.test(doc.questionId), 'use a question ID', 'questionId')
    if (doc.questionField !== undefined) {
      check(doc.questionId !== undefined, 'specify the question ID', 'questionField')
      string(doc.questionField, 100, false, 'questionField')
    }

    if (doc.assumptions !== undefined)
      string(doc.assumptions, 500, false, 'assumptions')
    expand(doc)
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

    let discarded
    if (request.previous !== undefined && request.previous !== request.source && Object.keys(edits).length) {
      const before = signatures(expand(parse(request.previous, limits.source)))
      const after = signatures(doc)
      const conflicts = Object.keys(edits).filter(key => !owns(before, key) || before[key] !== after[key])
      if (conflicts.length) {
        check(request.reconcile === true, 'reset incompatible edits')
        discarded = conflicts
        for (const key of conflicts)
          delete edits[key]
      }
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
      ...project(doc, request.source, nodes, valid),
      discarded,
      authoredErrors,
      id: doc.id,
      summary,
      nodes,
      values,
      errors,
      valid,
      draft: valid ? draft.join('\n') : '',
    })
    check(output.length <= 100000, 'reduce repeated content')
    if (request.export) {
      check(valid, 'correct validation errors before exporting')
      const text = portable(JSON.parse(output), request.export)
      check(text.length <= 250000, 'reduce the export size')
      return JSON.stringify({ text })
    }

    if (memo && JSON.stringify(memo).length <= 256000)
      return JSON.stringify({ ...JSON.parse(output), memo })
    return output
  }
  catch (error) {
    return JSON.stringify({ error: error.message, summary })
  }
})
