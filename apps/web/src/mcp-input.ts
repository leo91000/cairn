// What people paste to add an MCP: a server URL, a command line, or a client configuration
// (Claude, Cursor, VS Code…) listing several servers. Android parses the same way (McpInput.kt).

export interface McpVariable {
  key: string
  value: string
  /** The configuration held a placeholder or nothing: the person must fill it in. */
  missing: boolean
}

export interface McpDraft {
  /** The server's key in a pasted configuration; empty for a URL or a command. */
  key: string
  name: string
  transport: 'http' | 'stdio'
  url: string
  command: string
  args: string[]
  env: McpVariable[]
  /** Source text of required command placeholders, used only while editing a paste. */
  environmentPlaceholders?: Record<string, string>
  /** A bearer token read from an `Authorization` header. */
  token: string
  tokenMissing: boolean
  /** Headers of a pasted configuration that Cairn cannot send (only `Authorization: Bearer`). */
  unsupportedHeaders: string[]
  invalidArguments: boolean
  invalidEnvironment: boolean
  invalidHeaders: boolean
  invalidUrl: boolean
  /** The configuration names the legacy HTTP+SSE transport, which Cairn does not speak. */
  legacySse: boolean
}

export type McpPaste
  = | { kind: 'empty' }
    | { kind: 'url', draft: McpDraft }
    | { kind: 'command', draft: McpDraft }
    | { kind: 'config', drafts: McpDraft[], skipped: string[] }
    | { kind: 'invalid', message: string }

const RUNNERS = new Set(['npx', 'pnpm', 'pnpx', 'dlx', 'exec', 'bunx', 'bun', 'uvx', 'uv', 'run', 'tool', 'pipx', 'deno', 'node', 'python', 'python3', 'docker', 'podman', 'npm', 'yarn', 'x', 'jsr'])
const OPTIONS_WITHOUT_VALUES = new Set(['--', '-y', '--yes', '-i', '-t', '-it', '-ti', '--interactive', '--tty', '--rm', '-q', '--quiet', '--stdio'])
const GENERIC_HOST_LABELS = new Set(['mcp', 'api', 'www', 'server', 'servers', 'gateway', 'app'])
const SECOND_LEVEL = new Set(['co', 'com', 'org', 'net', 'gov', 'ac', 'edu'])

function draft(fields: Partial<McpDraft>): McpDraft {
  return {
    key: '',
    name: '',
    transport: 'http',
    url: '',
    command: '',
    args: [],
    env: [],
    token: '',
    tokenMissing: false,
    unsupportedHeaders: [],
    invalidArguments: false,
    invalidEnvironment: false,
    invalidHeaders: false,
    invalidUrl: false,
    legacySse: false,
    ...fields,
  }
}

/** Placeholders that documentation leaves for the reader to replace. */
export function isPlaceholder(value: string) {
  const text = value.trim()
  return !text
    || /^<[^>]*>$/.test(text)
    || /\$\{[^}]*\}/.test(text)
    || /^your[-_ ]/i.test(text)
    || /[-_ ]here$/i.test(text)
    || /^x{4,}$/i.test(text)
}

function words(text: string) {
  return text
    .split(/[-_.\s]+/)
    .filter(Boolean)
    .map(word => word[0]!.toUpperCase() + word.slice(1))
    .join(' ')
}

function hostName(url: string) {
  let host: string
  try {
    host = new URL(url).hostname
  }
  catch {
    return ''
  }

  if (host === 'localhost' || /^[\d.]+$/.test(host) || host.includes(':'))
    return `MCP on ${host.replace(/^\[|\]$/g, '')}`

  const labels = host.split('.')
  if (labels.length > 1)
    labels.pop()
  if (labels.length > 1 && SECOND_LEVEL.has(labels.at(-1)!))
    labels.pop()
  const meaningful = labels.filter(label => !GENERIC_HOST_LABELS.has(label))
  return words(meaningful.at(-1) ?? labels.at(-1) ?? host)
}

function confidentialNamePart(value: string) {
  const remainder = value.length % 4
  const base64Length = remainder === 0 || (!value.endsWith('=') && remainder !== 1)
  const keyCharacters = /^[\w.~+%=-]+$/.test(value) || (base64Length && /^[a-z0-9+/]+={0,2}$/i.test(value))
  const generatedKey = value.length >= 20 && keyCharacters && /[a-z]/i.test(value) && /\d/.test(value)
  return /^[a-z][\w+.-]*:\/\//i.test(value) || /^jdbc:[\w+.-]+:/i.test(value) || /authorization:|^bearer\s/i.test(value)
    || /^[A-Z_]\w*=/i.test(value) || generatedKey
}

function packageArgumentIndex(tokens: string[]) {
  return tokens.findIndex((token, index) => {
    const preceding = tokens[index - 1]
    const optionValue = preceding?.startsWith('-') && !preceding.includes('=') && !OPTIONS_WITHOUT_VALUES.has(preceding)
    return token && !token.startsWith('-') && !optionValue
      && !RUNNERS.has(token.toLowerCase()) && !/^[A-Z_]\w*=/i.test(token)
      && !isPlaceholder(token) && !confidentialNamePart(token)
  })
}

const PROGRAM_LAUNCHERS = new Set(['npx', 'pnpx', 'bunx', 'uvx', 'ruby', 'perl', 'php', 'lua', 'tsx', 'ts-node'])
const PROGRAM_SUBCOMMANDS = new Map([
  ['pnpm', ['dlx', 'exec']],
  ['yarn', ['dlx', 'exec']],
  ['bun', ['x']],
  ['uv', ['run']],
  ['pipx', ['run']],
  ['deno', ['run']],
])
const OPAQUE_LAUNCHERS = new Set(['bash', 'busybox', 'cmd', 'command', 'corepack', 'csh', 'dash', 'doas', 'dotnet', 'env', 'fish', 'go', 'java', 'ksh', 'mise', 'pwsh', 'sh', 'ssh', 'stdbuf', 'sudo', 'time', 'timeout', 'xargs', 'zsh'])

type InterpreterOption = 'program' | 'next-program' | 'value' | 'switch' | 'diagnostic' | 'separator'

function programArgumentIndex(
  args: string[],
  option: (arg: string) => InterpreterOption | undefined,
  onOption?: (arg: string, index: number, kind: InterpreterOption) => void,
) {
  for (let index = 0; index < args.length; index++) {
    const arg = args[index]!
    if (arg === '-' || !arg.startsWith('-'))
      return index

    const kind = arg === '--' ? 'separator' : option(arg)
    if (kind)
      onOption?.(arg, index, kind)
    switch (kind) {
      case 'separator': return index + 1
      case 'program': return index
      case 'next-program': return index + 1 < args.length ? index + 1 : -1
      case 'value':
        if (index + 1 >= args.length)
          return -1
        index++
        break
      case 'diagnostic':
      case 'switch': break
      default: return -1
    }
  }

  return args.length
}

const PYTHON_SWITCHES = /^-[bBdEiIOPqRsSuvx]+$/
const PYTHON_ARGUMENT_OPTION = /^-([bBdEiIOPqRsSuvx]*)([cmWX])(.*)$/s
const PYTHON_MODULE_LAUNCHERS = new Set(['runpy', 'pdb', 'trace', 'profile', 'cprofile', 'timeit', 'unittest', 'pip', 'pipx', 'poetry', 'uv', 'debugpy', 'pytest', 'uvicorn', 'gunicorn', 'coverage'])

function pythonOption(arg: string): InterpreterOption | undefined {
  // https://docs.python.org/3/using/cmdline.html
  if (/^-[quv]+$/.test(arg))
    return 'diagnostic'
  if (arg === '--check-hash-based-pycs')
    return 'value'
  if (arg.startsWith('--check-hash-based-pycs=') || PYTHON_SWITCHES.test(arg))
    return 'switch'
  const option = PYTHON_ARGUMENT_OPTION.exec(arg)
  if (!option || option[2] === 'c')
    return
  if (option[2] === 'm')
    return option[3] ? 'program' : 'next-program'
  return option[3] ? 'switch' : 'value'
}

function pythonLookupOption(arg: string, index: number, args: string[], rewrites: Map<number, string[]>) {
  const switches = (letters: string) => [...letters.replace(/[quv]/g, '')].map(letter => `-${letter}`)
  if (PYTHON_SWITCHES.test(arg)) {
    rewrites.set(index, switches(arg.slice(1)))
    return
  }

  const parsed = PYTHON_ARGUMENT_OPTION.exec(arg)
  if (!parsed)
    return
  const [, flags, operation, attached] = parsed
  const value = attached || args[index + 1]
  if (value === undefined)
    return

  rewrites.set(index, [...switches(flags!), `-${operation}`, value])
  if (!attached)
    rewrites.set(index + 1, [])
}

function pythonModuleDelegates(args: string[], target: number) {
  const attached = PYTHON_ARGUMENT_OPTION.exec(args[target]!)
  const preceding = PYTHON_ARGUMENT_OPTION.exec(args[target - 1] ?? '')
  const module = attached?.[2] === 'm' && attached[3] ? attached[3] : preceding?.[2] === 'm' && !preceding[3] ? args[target] : undefined
  return module !== undefined && PYTHON_MODULE_LAUNCHERS.has(module.split('.')[0]!.toLowerCase())
}

const NODE_VALUE_OPTIONS = new Set(['-r', '--require', '--import', '--loader', '--experimental-loader', '--conditions', '--input-type', '--env-file', '--env-file-if-exists'])
const NODE_DIAGNOSTICS = new Set(['--no-warnings', '--no-deprecation', '--trace-warnings', '--trace-deprecation', '--watch-preserve-output'])
const NODE_SWITCHES = new Set(['--enable-source-maps', '--watch', '--experimental-strip-types', '--no-strip-types'])

function nodeOption(arg: string): InterpreterOption | undefined {
  // https://nodejs.org/api/cli.html
  const name = arg.split('=', 1)[0]!
  if (NODE_VALUE_OPTIONS.has(name)) {
    if (!arg.includes('='))
      return 'value'
    return name.startsWith('--') ? 'switch' : undefined
  }

  if (NODE_DIAGNOSTICS.has(arg))
    return 'diagnostic'
  if (NODE_SWITCHES.has(arg))
    return 'switch'
}

function rewriteValueOption(arg: string, index: number, args: string[], name: string, rewrites: Map<number, string[]>) {
  const equal = arg.indexOf('=')
  const value = equal < 0 ? args[index + 1] : arg.slice(equal + 1)
  if (value === undefined)
    return

  rewrites.set(index, [name, value])
  if (equal < 0)
    rewrites.set(index + 1, [])
}

const PACKAGE_VALUE_OPTIONS = new Set(['-p', '--package', '--from', '--with', '--with-editable', '--with-requirements', '--python', '--project', '--config', '--registry', '--cwd', '--dir', '-C', '--filter', '--prefix', '-w', '--workspace', '--cache', '--userconfig', '--globalconfig', '--allow-build'])
const PACKAGE_SWITCHES = new Set(['-y', '--yes', '--silent', '--ignore-scripts', '--offline', '--prefer-offline', '--no-install', '--no', '--quiet'])
const OPAQUE_PACKAGE_OPTIONS = new Set(['-c', '--call', '--shell-mode', '--script-shell', '--shell', '--use-node-version', '--node-options'])

function packageOption(arg: string): InterpreterOption | undefined {
  if (PACKAGE_VALUE_OPTIONS.has(arg.split('=', 1)[0]!))
    return arg.includes('=') ? 'switch' : 'value'
  if (PACKAGE_SWITCHES.has(arg))
    return 'switch'
}

function pnpmOption(arg: string): InterpreterOption | undefined {
  if (arg === '-r' || arg === '--recursive')
    return 'switch'
  return packageOption(arg)
}

function tsxOption(arg: string): InterpreterOption | undefined {
  if (arg === '--tsconfig')
    return 'value'
  if (arg === '--no-cache' || arg.startsWith('--tsconfig='))
    return 'switch'
  return nodeOption(arg)
}

const TSX_WATCH_VALUE_OPTIONS = new Set(['--include', '--exclude', '--ignore'])

function tsxWatchOption(arg: string): InterpreterOption | undefined {
  // https://tsx.hirok.io/watch-mode
  if (TSX_WATCH_VALUE_OPTIONS.has(arg.split('=', 1)[0]!))
    return arg.includes('=') ? 'switch' : 'value'
  if (arg === '--clear-screen' || arg.startsWith('--clear-screen='))
    return 'diagnostic'
  return tsxOption(arg) ?? packageOption(arg)
}

function delegatesProgram(specifier: string) {
  const executable = (specifier.split('/').at(-1) ?? '').toLowerCase().replace(/@[^@]+$/, '')
  return RUNNERS.has(executable) || OPAQUE_LAUNCHERS.has(executable)
    || PROGRAM_LAUNCHERS.has(executable) || executable === 'nodejs'
    || executable.startsWith('ts-node-')
    || /^python(?:\d+(?:\.\d+)*)?$/.test(executable)
}

const NAMED_NPM_PACKAGE = /^(?:@[a-z\d][\w.-]*\/[a-z\d][\w.-]*(?:@[^@\s]+)?|[a-z\d][\w.-]*@[^@\s]+)$/i

function npmExecSettings(args: string[]) {
  const options = []
  let firstOperand: string | undefined
  for (let index = 0; index < args.length; index++) {
    const arg = args[index]!
    if (arg === '-' || !arg.startsWith('-')) {
      firstOperand ??= arg
      continue
    }

    const kind = packageOption(arg)
    if (!kind || (kind === 'value' && index + 1 >= args.length))
      return
    options.push(arg)
    if (kind === 'value')
      options.push(args[++index]!)
  }

  return { options, firstOperand }
}

function npmExecArguments(args: string[]) {
  // npm exec parses package and workspace options until `--`, even after a command name.
  // https://docs.npmjs.com/cli/v11/commands/npm-exec/#npx-vs-npm-exec
  const subcommand = programArgumentIndex(args, packageOption)
  if (args[subcommand] !== 'exec')
    return
  const separator = args.indexOf('--', subcommand + 1)
  const before = args.slice(subcommand + 1, separator < 0 ? args.length : separator)
  const index = programArgumentIndex(before, packageOption)
  if (index < 0)
    return
  const after = separator < 0 ? [] : args.slice(separator + 1)
  if (index === before.length) {
    const program = after[0]
    if (!program || program.startsWith('-') || delegatesProgram(program) || delegatesProgram(after[1] ?? ''))
      return
    if (NAMED_NPM_PACKAGE.test(program))
      return [...args.slice(0, separator), program]
    return args.slice(0, separator + 2)
  }

  const program = before[index]!
  if (delegatesProgram(program))
    return
  if (!NAMED_NPM_PACKAGE.test(program))
    return separator < 0 ? undefined : args.slice(0, separator + 1)

  const settings = npmExecSettings(before.slice(index + 1))
  if (!settings || delegatesProgram(settings.firstOperand ?? after[0] ?? ''))
    return
  return [...args.slice(0, subcommand + 1), ...before.slice(0, index), ...settings.options, program]
}

function commandArguments({ command, args }: Pick<McpDraft, 'command' | 'args'>) {
  const tokens = [command, ...args]
  const launcher = command.split('/').at(-1)?.toLowerCase() ?? ''
  if (launcher === 'npm') {
    const launch = npmExecArguments(args)
    return launch ? [command, ...launch] : tokens
  }

  const python = /^python(?:\d+(?:\.\d+)*)?$/.test(launcher)
  const tsxWatch = launcher === 'tsx' && args[0] === 'watch'
  let interpreter: typeof nodeOption | undefined
  if (python)
    interpreter = pythonOption
  else if (launcher === 'tsx')
    interpreter = tsxWatch ? tsxWatchOption : tsxOption
  else if (launcher === 'node' || launcher === 'nodejs')
    interpreter = nodeOption

  if (interpreter) {
    const leading = tsxWatch ? args.slice(0, 1) : []
    const remaining = args.slice(leading.length)
    const rewrites = new Map<number, string[]>()
    let separatedTarget = false
    const target = programArgumentIndex(remaining, interpreter, (arg, index, kind) => {
      if (kind === 'separator') {
        separatedTarget = true
        const script = remaining[index + 1]
        const subcommand = !python && (script === 'inspect' || (launcher === 'tsx' && script === 'watch'))
        if (script && !script.startsWith('-') && !subcommand)
          rewrites.set(index, [])
      }
      else if (kind === 'diagnostic') {
        rewrites.set(index, [])
      }
      else if (python) {
        pythonLookupOption(arg, index, remaining, rewrites)
      }
      else {
        const name = arg.split('=', 1)[0]!
        if (NODE_VALUE_OPTIONS.has(name))
          rewriteValueOption(arg, index, remaining, name === '-r' ? '--require' : name, rewrites)
      }
    })
    const script = remaining[target]
    if (!script || script === '-' || (!python && script === 'inspect' && !separatedTarget)
      || (python && pythonModuleDelegates(remaining, target))) {
      return tokens
    }

    const optionsAndTarget = remaining.slice(0, target + 1).flatMap((arg, index) => rewrites.get(index) ?? [arg])
    return [command, ...leading, ...optionsAndTarget]
  }

  const subcommandIndex = launcher === 'pnpm' ? programArgumentIndex(args, pnpmOption) : 0
  const subcommand = args[subcommandIndex] ?? ''
  const hasSubcommand = PROGRAM_SUBCOMMANDS.get(launcher)?.includes(subcommand)
  if (hasSubcommand || PROGRAM_LAUNCHERS.has(launcher)) {
    const start = hasSubcommand ? subcommandIndex + 1 : 0
    const option = launcher === 'pnpm' ? pnpmOption : packageOption
    const remaining = args.slice(start)
    const rewrites = new Map<number, string[]>()
    const offset = programArgumentIndex(remaining, option, (arg, index, kind) => {
      if (launcher !== 'npx')
        return
      if (kind === 'switch' && arg === '-y')
        rewrites.set(index, ['--yes'])
      else if (arg === '-p' || arg === '--package' || arg.startsWith('--package='))
        rewriteValueOption(arg, index, remaining, '--package', rewrites)
    })
    const target = start + offset
    if (offset >= 0 && target < args.length && !delegatesProgram(args[target]!)) {
      const tail = args.slice(target + 1)
      if (tail[0] && delegatesProgram(tail[0]))
        return tokens
      const optionsAndTarget = remaining.slice(0, offset + 1).flatMap((arg, index) => rewrites.get(index) ?? [arg])
      const prefix = [command, ...args.slice(0, start), ...optionsAndTarget]
      const pnpmExec = launcher === 'pnpm' && subcommand === 'exec'
      if (pnpmExec || (launcher === 'npx' && NAMED_NPM_PACKAGE.test(args[target]!)))
        return prefix

      // npx passes later flags to the program. Other package runners may still use them.
      for (const arg of launcher === 'npx' ? [] : tail) {
        if (arg === '--')
          break
        const name = arg.split('=', 1)[0]!
        if (PACKAGE_VALUE_OPTIONS.has(name) || OPAQUE_PACKAGE_OPTIONS.has(name))
          return tokens
      }

      // Other launchers can read a nested target from their first operands.
      const firstOption = tail.findIndex(arg => arg.startsWith('-'))
      const operands = firstOption < 0 ? tail.length : firstOption
      return [...prefix, ...tail.slice(0, operands)]
    }

    return tokens
  }

  if (RUNNERS.has(launcher) || OPAQUE_LAUNCHERS.has(launcher))
    return tokens

  // Keep operands and valued options in the identity of an unknown command.
  const lastOperand = args.findLastIndex(arg => !/^--[a-z][a-z0-9-]*$/i.test(arg))
  return tokens.slice(0, lastOperand + 2)
}

const PROGRAM_ENVIRONMENT = new Set([
  'BASH_ENV',
  'ENV',
  'SHELL',
  'COMSPEC',
  'VIRTUAL_ENV',
  'CONDA_PREFIX',
  'CLASSPATH',
  'TSX_TSCONFIG_PATH',
  'JAVA_TOOL_OPTIONS',
  'JDK_JAVA_OPTIONS',
  'HTTP_PROXY',
  'HTTPS_PROXY',
  'ALL_PROXY',
  'NO_PROXY',
  'XDG_CONFIG_HOME',
  'XDG_CONFIG_DIRS',
  'XDG_DATA_HOME',
  'XDG_DATA_DIRS',
  'XDG_CACHE_HOME',
  'XDG_RUNTIME_DIR',
])
const PROGRAM_ENVIRONMENT_PREFIXES = ['PYTHON', 'RUBY', 'PERL', 'NODE_', 'LD_', 'LUA_', 'DENO_', 'BUN_', 'NPM_CONFIG_', 'PNPM_', 'YARN_', 'COREPACK_', 'PIP_', 'PIPX_', 'UV_', 'MISE_', 'TS_NODE_', 'GEM_', 'BUNDLE_', 'DOCKER_', 'PODMAN_', 'CONTAINER_', 'CONTAINERS_']
const OUTPUT_ENVIRONMENT = new Set(['PYTHONUNBUFFERED', 'NODE_DEBUG', 'NODE_DEBUG_NATIVE', 'NODE_DISABLE_COLORS', 'NODE_NO_WARNINGS', 'NPM_CONFIG_LOGLEVEL', 'DOCKER_CLI_HINTS'])

export function commandLookupVariable(key: string) {
  const name = key.trim().toUpperCase()
  return !OUTPUT_ENVIRONMENT.has(name) && !name.startsWith('RUBY_GC_')
    && (PROGRAM_ENVIRONMENT.has(name) || PROGRAM_ENVIRONMENT_PREFIXES.some(prefix => name.startsWith(prefix)))
}

export function commandLookupEnvironment(rows: McpVariable[], placeholders?: McpDraft['environmentPlaceholders']) {
  const environment = rows
    .filter(({ key }) => commandLookupVariable(key))
    .map(({ key, value }) => [key.trim(), value, placeholders?.[key]] as const)
    .sort(([left], [right]) => left.localeCompare(right))
  return JSON.stringify(environment)
}

/** Preserve pasted replacements when the program and its lookup environment are unchanged. */
export function commandProgram(server: McpDraft) {
  return JSON.stringify([commandArguments(server), commandLookupEnvironment(server.env, server.environmentPlaceholders)])
}

function packageName(command: string, args: string[]) {
  const tokens = [command, ...args]
  const candidate = tokens[packageArgumentIndex(tokens)]
  if (!candidate) {
    const executable = command.split('/').at(-1) ?? command
    return confidentialNamePart(command) || confidentialNamePart(executable) ? 'MCP' : words(executable)
  }

  const withoutVersion = candidate.replace(/(?!^)@[^/@]*$/, '').replace(/:[^/:]+$/, '')
  const segments = withoutVersion.replace(/^@/, '').split('/').filter(Boolean)
  for (const segment of segments.toReversed()) {
    const stripped = segment
      .replace(/\.(m?js|ts|py)$/, '')
      .replace(/^(mcp-server-|server-|mcp-)/, '')
      .replace(/(-mcp-server|-mcp|-server)$/, '')
    if (confidentialNamePart(segment) || confidentialNamePart(stripped))
      return 'MCP'
    if (stripped && stripped !== 'mcp' && stripped !== 'server')
      return words(stripped)
  }

  const fallback = segments[0] ?? candidate
  return confidentialNamePart(fallback) ? 'MCP' : words(fallback)
}

/** A name to start from: the configuration key, the package or the host. */
export function suggestedName(server: McpDraft) {
  if (server.key)
    return words(server.key)
  return server.transport === 'http' ? hostName(server.url) : packageName(server.command, server.args)
}

export function limitMcpName(value: string) {
  return [...value].slice(0, 100).join('')
}

/** OAuth scopes as the manager stores them, separated by Unicode whitespace. */
export function scopeWords(value: string) {
  return value.split(/\p{White_Space}+/u).filter(Boolean).join(' ')
}

export function editedMcpName(event: Event) {
  const input = event.target as HTMLInputElement
  const limited = limitMcpName(input.value)
  if (input.value !== limited)
    input.value = limited
  return limited
}

/** Splits a command line like a POSIX shell: quotes group words, backslashes escape. */
export function splitCommand(line: string): string[] | null {
  const parts: string[] = []
  let current = ''
  let started = false
  let quote: '"' | '\'' | null = null
  for (let index = 0; index < line.length; index++) {
    const char = line[index]!
    if (quote) {
      if (char === quote) {
        quote = null
      }
      else if (char === '\\' && quote === '"' && index + 1 < line.length) {
        const next = line[index + 1]!
        if (next === '\n')
          index++
        else if (next === '"' || next === '\\' || next === '$' || next === '`')
          current += line[++index]
        else
          current += char
      }
      else {
        current += char
      }
    }
    else if (char === '"' || char === '\'') {
      quote = char
      started = true
    }
    else if (char === '\\') {
      if (index + 1 === line.length)
        return null
      const next = line[++index]!
      if (next !== '\n') {
        current += next
        started = true
      }
    }
    else if (/\s/.test(char)) {
      if (started)
        parts.push(current)
      current = ''
      started = false
    }
    else {
      current += char
      started = true
    }
  }

  if (quote)
    return null
  if (started)
    parts.push(current)
  return parts
}

/** A command that can be pasted back with the same argument boundaries. */
export function formatMcpCommand(command: string, args: string[]) {
  return [command, ...args].map(argument =>
    /^[\w./:@%+=,-]+$/.test(argument) ? argument : `'${argument.replaceAll('\'', '\'\\\'\'')}'`,
  ).join(' ')
}

function commandDraft(parts: string[]) {
  const env = new Map<string, McpVariable>()
  const environmentPlaceholders = Object.create(null) as Record<string, string>
  while (parts.length && /^[A-Z_]\w*=/i.test(parts[0]!)) {
    const [key, ...value] = parts.shift()!.split('=')
    const text = value.join('=')
    const missing = !!text.trim() && isPlaceholder(text)
    env.set(key!, { key: key!, value: missing ? '' : text, missing })
    if (missing)
      environmentPlaceholders[key!] = text
    else
      delete environmentPlaceholders[key!]
  }

  const [command = '', ...args] = parts
  const server = draft({
    transport: 'stdio',
    command,
    args,
    env: [...env.values()],
    environmentPlaceholders,
  })
  server.name = suggestedName(server)
  return server
}

const BEARER_SCHEME = /^bearer(?:\s+|$)/i

function bareHeaderPlaceholder(text: string) {
  return !text || /^<[^<>]*>$/.test(text) || /^\$\{[^}]*\}$/.test(text)
    || (/^[\w-]+$/.test(text) && isPlaceholder(text))
}

/** The bearer token of an `Authorization` header, and the headers Cairn cannot send. */
function headerCredentials(headers: unknown) {
  const unsupported: string[] = []
  let token: string | null = null
  if (!headers || typeof headers !== 'object')
    return { token, unsupported }
  for (const [name, value] of Object.entries(headers)) {
    const text = typeof value === 'string' ? value.trim() : ''
    if (name.toLowerCase() === 'authorization' && typeof value === 'string'
      && (BEARER_SCHEME.test(text) || bareHeaderPlaceholder(text))) {
      token = text.replace(BEARER_SCHEME, '')
    }
    else {
      unsupported.push(name)
    }
  }

  return { token, unsupported }
}

function serverMap(root: Record<string, unknown>): Record<string, unknown> | null {
  for (const key of ['mcpServers', 'servers', 'mcp_servers', 'context_servers']) {
    const value = root[key]
    if (value && typeof value === 'object' && !Array.isArray(value))
      return value as Record<string, unknown>
  }

  if (typeof root.mcp === 'object' && root.mcp)
    return serverMap(root.mcp as Record<string, unknown>)
  if ('command' in root || 'url' in root || 'serverUrl' in root || 'httpUrl' in root)
    return { '': root }
  const values = Object.values(root)
  const servers = values.length > 0 && values.every(value => value && typeof value === 'object' && ('command' in value || 'url' in value || 'serverUrl' in value || 'httpUrl' in value))
  return servers ? root : null
}

function configDraft(key: string, value: unknown): McpDraft | null {
  if (!value || typeof value !== 'object')
    return null
  const entry = value as Record<string, unknown>
  const url = [entry.url, entry.serverUrl, entry.httpUrl].find(item => typeof item === 'string' && item.trim()) as string | undefined
  let server: McpDraft
  if (url) {
    const invalidHeaders = entry.headers != null && (typeof entry.headers !== 'object' || Array.isArray(entry.headers))
    const { token, unsupported } = headerCredentials(invalidHeaders ? null : entry.headers)
    server = draft({
      key,
      url: url.trim(),
      invalidUrl: !validHttpEndpoint(url.trim()),
      token: token && !isPlaceholder(token) ? token : '',
      tokenMissing: token !== null && isPlaceholder(token),
      unsupportedHeaders: unsupported,
      invalidHeaders,
      legacySse: entry.type === 'sse' || entry.transport === 'sse',
    })
  }
  else if (typeof entry.command === 'string' && entry.command.trim()) {
    const args = entry.args === undefined
      ? []
      : Array.isArray(entry.args) && entry.args.every(arg => typeof arg === 'string') ? entry.args as string[] : null
    const environment = entry.env && typeof entry.env === 'object' && !Array.isArray(entry.env) ? Object.entries(entry.env) : []
    const invalidEnvironment = entry.env != null && (typeof entry.env !== 'object' || Array.isArray(entry.env)
      || environment.some(([, value]) => value !== null && typeof value === 'object'))
    server = draft({
      key,
      transport: 'stdio',
      command: entry.command.trim(),
      args: args ?? [],
      invalidArguments: args === null,
      invalidEnvironment,
      env: (invalidEnvironment ? [] : environment).map(([name, text]) => {
        const valueText = typeof text === 'string' ? text : String(text ?? '')
        const missing = text == null || (!!valueText.trim() && isPlaceholder(valueText))
        return { key: name, value: missing ? '' : valueText, missing }
      }),
    })
  }
  else {
    return null
  }

  server.name = suggestedName(server)
  return server
}

function validHttpEndpoint(value: string) {
  if (!/^https?:\/\//i.test(value) || value.includes('#') || [...value].length > 2000)
    return false
  try {
    const url = new URL(value)
    return !url.username && !url.password
  }
  catch {
    return false
  }
}

/** Values that must be replaced in a pasted endpoint or command before adding it. */
export function hasEndpointPlaceholders(server: McpDraft) {
  const template = /\$\{[^\s{}]+\}|<[A-Z][\w-]*>/i
  return [server.url, server.command, ...server.args].some(value => template.test(value))
}

export function hasDuplicateEnvironment(variables: McpVariable[]) {
  const keys = variables.map(variable => variable.key.trim()).filter(Boolean)
  return keys.length !== new Set(keys).size
}

export function parseMcpInput(text: string): McpPaste {
  const input = text.trim()
  if (!input)
    return { kind: 'empty' }

  if (input.startsWith('{')) {
    let root: unknown
    try {
      root = JSON.parse(input)
    }
    catch {
      return { kind: 'invalid', message: 'This looks like JSON but cannot be read. Check for a missing comma or brace.' }
    }

    const servers = root && typeof root === 'object' ? serverMap(root as Record<string, unknown>) : null
    if (!servers)
      return { kind: 'invalid', message: 'No MCP servers found. Paste an mcpServers block, a URL or a command.' }
    const drafts: McpDraft[] = []
    const skipped: string[] = []
    for (const [key, value] of Object.entries(servers)) {
      const parsed = configDraft(key, value)
      if (parsed)
        drafts.push(parsed)
      else
        skipped.push(key)
    }

    if (!drafts.length)
      return { kind: 'invalid', message: 'None of these servers has a URL or a command.' }
    return { kind: 'config', drafts, skipped }
  }

  if (/^https?:\/\//i.test(input)) {
    if (!validHttpEndpoint(input))
      return { kind: 'invalid', message: 'Enter an HTTP(S) URL without embedded credentials or a fragment.' }
    // Kept as typed: a bare origin and its `/` are different OAuth resources.
    const server = draft({ url: input })
    server.name = suggestedName(server)
    return { kind: 'url', draft: server }
  }

  if (/^[a-z][\w+.-]*:\/\//i.test(input))
    return { kind: 'invalid', message: 'Use an http:// or https:// URL.' }

  const parts = splitCommand(text)
  if (!parts)
    return { kind: 'invalid', message: 'Complete the quoted or escaped text in the command.' }
  const server = commandDraft(parts)
  return server.command
    ? { kind: 'command', draft: server }
    : { kind: 'invalid', message: 'Enter the command that starts the server.' }
}

/** The address is a local or private network one, by name: the server confirms after resolving it. */
export function looksPrivate(url: string) {
  let parsed: URL
  try {
    parsed = new URL(url)
  }
  catch {
    return false
  }

  const host = parsed.hostname.replace(/^\[|\]$/g, '')
  if (parsed.protocol === 'http:' || host === 'localhost' || host.endsWith('.local') || host.endsWith('.internal') || host === '::1')
    return true
  const octets = host.split('.').map(Number)
  if (host.includes(':'))
    return /^f[cd]/i.test(host) || /^fe[89ab]/i.test(host)
  if (octets.length !== 4 || octets.some(octet => !Number.isInteger(octet)))
    return false
  const [a, b] = octets as [number, number, number, number]
  return a === 10 || a === 127 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 169 && b === 254) || (a === 100 && b >= 64 && b <= 127)
}
