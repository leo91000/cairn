#!/opt/cairn-mbx/node
// Install alongside mbx, off the system PATH. See docs/BUILD-CACHE.md
// for the separate administrator and isolated workload paths.
import { randomUUID } from 'node:crypto'
import {
  accessSync,
  constants,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
} from 'node:fs'
import { dirname, join } from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const shim = fileURLToPath(import.meta.url)
const bin = dirname(shim)
const mbx = join(bin, 'mbx')
const { env } = process

function plainCargo() {
  const path = env.PATH.split(':').filter(entry => entry !== bin).join(':')
  process.execve('/usr/bin/env', ['env', 'cargo', ...process.argv.slice(2)], { ...env, PATH: path })
}

function configureServer(remote, namespace) {
  const grant = JSON.parse(readFileSync(join(env.HOME, '.config/cairn-mbx', namespace, `${remote.project}.json`), 'utf8'))
  const url = new URL(remote.server)
  if (url.protocol !== 'https:' || url.origin !== remote.server || grant.server !== remote.server
    || grant.namespace !== `cairn/${namespace}/${remote.project}`
    || typeof grant.token !== 'string' || !/^[\x21-\x7E]+$/.test(grant.token)) {
    throw new Error('Unprovisioned server')
  }

  env.MBX_REMOTE_URL = remote.server
  env.MBX_REMOTE_TOKEN = grant.token
}

function configureBucket(remote) {
  // Reject a credential rotation or policy change that points to a different
  // service. The host operator pins the destination separately from Cairn.
  const keys = JSON.parse(readFileSync(join(bin, '../credentials.json'), 'utf8'))
  const validKey = key => typeof key === 'string' && key.length > 0 && !key.includes('\0')
  if (keys.bucket !== remote.bucket || keys.endpoint !== remote.endpoint || keys.region !== remote.region
    || !validKey(keys.accessKeyId) || !validKey(keys.secretAccessKey)
    || (keys.sessionToken !== undefined && !validKey(keys.sessionToken))) {
    throw new Error('Unprovisioned bucket')
  }

  env.MBX_REMOTE_URL = `s3://${remote.bucket}`
  env.MBX_REMOTE_S3_REGION = remote.region
  if (remote.endpoint) {
    env.MBX_REMOTE_S3_ENDPOINT = remote.endpoint
    env.MBX_REMOTE_S3_FORCE_PATH_STYLE = 'true'
  }

  env.AWS_ACCESS_KEY_ID = keys.accessKeyId
  env.AWS_SECRET_ACCESS_KEY = keys.secretAccessKey
  delete env.AWS_SESSION_TOKEN
  if (keys.sessionToken)
    env.AWS_SESSION_TOKEN = keys.sessionToken
}

const uuid = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/
const guard = join(bin, 'cairn-rustc')
const reportLimit = 64

// A provider can change directory or Cargo home after launch. Check again
// before any delegation, including a diagnostic or unavailable cache.
function cargoConfigPresent() {
  const dirs = [env.CARGO_HOME || join(env.HOME, '.cargo')]
  let cwd = process.cwd()
  for (;;) {
    dirs.push(join(cwd, '.cargo'))
    if (dirname(cwd) === cwd)
      break
    cwd = dirname(cwd)
  }

  try {
    return dirs.some(dir => ['config', 'config.toml'].some(file => lstatSync(join(dir, file), { throwIfNoEntry: false })))
  }
  catch {
    return true
  }
}

function scheduler(pool) {
  env.MBX_SCHEDULER = 'true'
  env.MBX_SCHEDULER_PRESSURE = 'true'
  if (!Number.isSafeInteger(pool?.cpus) || pool.cpus < 1
    || !Number.isSafeInteger(pool?.memoryMiB) || pool.memoryMiB < 1) {
    return false
  }

  env.MBX_SCHEDULER_CPUS = `${pool.cpus}`
  env.MBX_SCHEDULER_MEMORY = `${pool.memoryMiB}MiB`
  return true
}

// Unlike the installation-wide mbx stats, each report belongs to one
// invocation in this conversation. mbx publishes versioned reports atomically.
function reports(conversation) {
  if (!uuid.test(conversation) || !env.HOME)
    return null

  try {
    const dir = join(env.HOME, '.cache', 'cairn-builds', conversation)
    mkdirSync(dir, { recursive: true, mode: 0o700 })
    const info = lstatSync(dir)
    if (!info.isDirectory() || info.uid !== process.getuid() || (info.mode & 0o077))
      return null

    const entries = readdirSync(dir)
    const files = entries.filter(name => /^\d{13}-[0-9a-f-]{36}\.json$/.test(name)).sort().reverse()
    for (const name of files.slice(reportLimit))
      rmSync(join(dir, name), { force: true })

    return {
      dir,
      bypassed: entries.includes('bypassed'),
      diagnostic: entries.includes('diagnostic'),
      recent: files.slice(0, reportLimit).map(name => join(dir, name)),
      next: join(dir, `${Date.now()}-${randomUUID()}.json`),
    }
  }
  catch {
    return null
  }
}

function uncached(policy, diagnostic = false) {
  const files = reports(policy.conversation)
  if (files) {
    try {
      mkdirSync(join(files.dir, diagnostic ? 'diagnostic' : 'bypassed'), { recursive: true, mode: 0o700 })
    }
    catch {
      console.error('Cairn: unable to record uncached Cargo invocation.')
    }
  }

  plainCargo()
}

function showStats(files) {
  let builds = 0
  let bypasses = 0
  const totals = {
    hits: 0,
    misses: 0,
    unconsulted: 0,
    downloaded_bytes: 0,
    remote_failures: 0,
    estimated_compiler_duration_avoided_ns: 0,
  }
  for (const path of files?.recent ?? []) {
    try {
      const file = lstatSync(path)
      if (!file.isFile() || file.size > 256 * 1024)
        continue
      const report = JSON.parse(readFileSync(path, 'utf8'))
      const keys = Object.keys(totals)
      if (report.version !== 7 || keys.some(k => !Number.isSafeInteger(report[k]) || report[k] < 0))
        continue
      for (const key of keys)
        totals[key] += report[key]
      const count = report.compiler?.bypass?.invocations
      if (Number.isSafeInteger(count) && count > 0)
        bypasses += count
      builds++
    }
    catch {
      // A concurrent cleanup or incomplete report must not affect builds.
    }
  }

  const lookups = totals.hits + totals.misses
  const rate = lookups ? `${(100 * totals.hits / lookups).toFixed(1)}%` : 'n/a'
  if (files?.bypassed)
    console.error('Cairn: cache bypass detected in this conversation.')
  if (bypasses)
    console.error(`Cairn: mbx reported ${bypasses} compiler invocations bypassing the cache.`)
  if (files?.diagnostic)
    console.error('Cairn: uncached diagnostic used in this conversation.')
  if (!files)
    console.error('Cairn: conversation statistics unavailable.')
  console.log(`Cairn • last ${builds} build reports • ${totals.hits}/${lookups} cache hits (${rate}), ${totals.unconsulted} not looked up • ${(totals.downloaded_bytes / 1048576).toFixed(1)} MiB downloaded, ${totals.remote_failures} remote failures • ${(totals.estimated_compiler_duration_avoided_ns / 1e9).toFixed(1)}s estimated compiler work avoided`)
}

const args = process.argv.slice(2)
const end = args.indexOf('--')
const flags = args.slice(0, end === -1 ? args.length : end)
// An install or directory override can resolve wrappers outside cwd.
// Prefer Cargo's own resolution to guessing that configuration tree.
const otherRoot = (flags.includes('install') && flags.some(arg => arg === '--path' || arg.startsWith('--path=')))
  || flags.some(arg => arg.startsWith('-C') || arg === '--directory' || arg.startsWith('--directory='))
if (env.CARGO_BUILD_RUSTC_WRAPPER === guard && env.CAIRN_BUILD_GUARD && (otherRoot || !env.HOME || cargoConfigPresent()))
  delete env.CARGO_BUILD_RUSTC_WRAPPER

let policy
try {
  policy = JSON.parse(env.CAIRN_BUILD_CACHE || 'null')
}
catch {
  // Use the ordinary missing-policy path without printing any input.
}

if (process.argv[2] === 'cairn-stats') {
  showStats(reports(policy?.conversation ?? env.CAIRN_BUILD_CONVERSATION))
  process.exit(0)
}

if (!policy || !uuid.test(policy.namespace)) {
  console.error('Cairn: missing or invalid CAIRN_BUILD_CACHE. Running plain Cargo.')
  uncached({ conversation: env.CAIRN_BUILD_CONVERSATION }, env.CAIRN_CARGO_UNCACHED === '1')
}

if (env.CAIRN_CARGO_UNCACHED === '1') {
  console.error('Cairn: explicit uncached Cargo diagnostic.')
  uncached(policy, true)
}

// Match mbx 2.5.1, including an explicitly empty MBX_DISABLE.
if (Object.hasOwn(env, 'MBX_DISABLE') && !['0', 'false'].includes(env.MBX_DISABLE.toLowerCase())) {
  console.error('Cairn: MBX_DISABLE bypasses the build cache.')
  uncached(policy)
}

const isolated = bin === '/usr/local/lib/cairn-mbx/bin' || ['protected', 'firecracker'].includes(policy.client)

// mbx 2.5.1 treats all rustc --print requests as queries, including
// the two modes that link a binary. Use guarded Cargo for those builds.
function printsLinkInfo(args) {
  return args.some((arg, i) => {
    const info = arg === '--print' ? args[i + 1] : arg.startsWith('--print=') && arg.slice('--print='.length)
    return info && /^(?:link-args|native-static-libs)(?:=|$)/.test(info)
  })
}

const printLink = printsLinkInfo(env.CARGO_ENCODED_RUSTFLAGS?.split('\u001F') ?? [])
  || Object.keys(env).some(key => /^(?:RUSTFLAGS|CARGO_(?:BUILD|TARGET_.+)_RUSTFLAGS)$/.test(key) && printsLinkInfo(env[key].split(/\s+/)))
  || (flags.includes('rustc') && printsLinkInfo(args))
if (!isolated && printLink) {
  console.error('Cairn: using plain Cargo for compiler link information.')
  uncached(policy)
}

const scratch = join('/tmp', `cairn-mbx-${process.getuid()}-${policy.namespace}`)
const cache = isolated ? scratch : join(bin, '../cache', policy.namespace)
try {
  accessSync(mbx, constants.X_OK)
  mkdirSync(cache, { recursive: true, mode: 0o700 })
  if (isolated) {
    const dir = lstatSync(cache)
    if (!dir.isDirectory() || dir.uid !== process.getuid() || (dir.mode & 0o077))
      throw new Error('Unsafe scratch directory')
  }

  accessSync(cache, constants.W_OK)
}
catch {
  console.error('Cairn build cache unavailable on this machine. Running plain Cargo.')
  uncached(policy)
}

for (const key of Object.keys(env)) {
  if (key.startsWith('MBX_REMOTE_'))
    delete env[key]
}

if (policy.remote || isolated) {
  try {
    const remote = policy.remote
    if (!/^[a-f0-9-]{36}$/.test(remote?.project))
      throw new Error('Missing project')
    if (isolated || remote.server)
      configureServer(remote, policy.namespace)
    else
      configureBucket(remote)
    env.MBX_REMOTE_NAMESPACE = `cairn/${policy.namespace}/${remote.project}`
    env.MBX_REMOTE_MODE = remote.publish ? 'read-write' : 'read-only'
    env.MBX_REMOTE_TRUST_WRITES = remote.publish ? 'true' : 'false'
  }
  catch {
    if (isolated) {
      console.error('Cairn private cache grant unavailable or mismatched. Running plain Cargo.')
      uncached(policy)
    }

    console.error('Cairn build cache credentials unavailable or mismatched. Using local cache only.')
  }
}

Object.assign(env, {
  MBX_CARGO_SHIM_MODE: '1',
  MBX_CARGO_SHIM_PATH: shim,
  MBX_CACHE_DIR: cache,
  MBX_SHIMS_DIR: isolated ? join(cache, 'shims') : join(env.HOME, '.cache/cairn-mbx-shims'),
  MBX_GC_MAX_TOTAL_SIZE: isolated ? '1GiB' : `${policy.localGiB}GiB`,
  MBX_SCHEDULER: 'true',
  MBX_TARGET_VIEWS: 'false',
  MBX_RESTORE_HARDLINK: 'false',
  // Read by the patched build in deploy/mbx only. Stock mbx ignores it.
  MBX_HOST_PREFETCH: 'off',
})

// mbx can delegate to plain Cargo even after a successful launch, e.g.
// for run --config. Keep the guard outside the mbx compiler shim so that
// it can still reserve resources when Cargo receives no shim.
const guarded = env.CARGO_BUILD_RUSTC_WRAPPER === guard && env.CAIRN_BUILD_GUARD && !env.RUSTC_WRAPPER
if (guarded)
  env.MBX_WRAP_EXISTING_WRAPPER = 'true'
else if (!isolated && policy.pool)
  console.error('Cairn: compiler guard inactive. Cargo configuration or custom wrappers may bypass the cache.')

const override = otherRoot || flags.some(arg => arg === '--config' || arg.startsWith('--config=') || arg.startsWith('+'))
if (override)
  console.error('Cairn: Cargo --config, directory or toolchain overrides may bypass the cache. Keeping the original job count.')

if (!isolated && scheduler(policy.pool)) {
  // Let the common CPU and memory queue lend idle slots within the node.
  // An explicit -j still restricts Cargo, not the shared scheduler.
  const build = ['build', 'b', 'check', 'c', 'test', 't', 'clippy', 'bench', 'rustc'].includes(process.argv[2])
  if (guarded && build && !override && !Object.hasOwn(env, 'MBX_SCHED_DISABLE')
    && env.CAIRN_DEFAULT_BUILD_JOBS && env.CARGO_BUILD_JOBS === env.CAIRN_DEFAULT_BUILD_JOBS) {
    // Cargo also lends tokens to build scripts outside compiler leases.
    // Keep that jobserver within the individual conversation grant.
    const grant = Number(env.CAIRN_BUILD_MAX_JOBS)
    if (Number.isSafeInteger(grant) && grant > 0)
      env.CARGO_BUILD_JOBS = `${Math.min(grant, policy.pool.cpus)}`
  }
}

const files = reports(policy.conversation)
if (files && (!env.MBX_STATS_REPORT || env.MBX_STATS_REPORT === env.CAIRN_GENERATED_REPORT)) {
  env.MBX_STATS_REPORT = files.next
  env.CAIRN_GENERATED_REPORT = files.next
}

process.execve(mbx, [mbx, ...process.argv.slice(2)], env)
