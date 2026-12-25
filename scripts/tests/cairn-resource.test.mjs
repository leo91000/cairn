import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { setTimeout as delay } from 'node:timers/promises'
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'

const namespace = '11111111-2222-3333-4444-555555555555'
const pool = { cpus: 4, memoryMiB: 4096 }
const cache = { client: 'administrator', namespace, pool }
const interactive = ['--interactive', '--', 'sleep', '60']
let root
let shim
let policy
let children
let env

function scheduler(script) {
  writeFileSync(join(root, 'bin/mbx'), `#!/bin/sh\nset -eu\n${script}\n`, { mode: 0o700 })
}

function start(args, extra = {}, entry = shim) {
  const child = spawn('/usr/bin/python3', ['-I', entry, 'run', '--memory-mib', '3072', ...args], {
    cwd: root,
    env: { ...env, ...extra },
  })
  children.push(child)
  let output = ''
  child.stderr.on('data', data => output += data)
  const closed = once(child, 'close').then(([code]) => code)
  const wait = text => vi.waitFor(() => expect(output).toContain(text), { timeout: 6000 })
  return {
    child,
    closed,
    wait,
    output: () => output,
  }
}

describe.runIf(process.platform === 'linux')('administrator temporary resources', () => {
  beforeEach(() => {
    children = []
    root = mkdtempSync(join(tmpdir(), 'resource-'))
    mkdirSync(join(root, 'bin'))
    mkdirSync(join(root, 'resources'))
    policy = join(root, 'resources', `${namespace}.json`)
    shim = join(root, 'bin/cairn-resource')
    copyFileSync('scripts/ops/cairn-resource.py', shim)
    env = { HOME: root, PATH: '/usr/bin:/bin', CAIRN_BUILD_CACHE: JSON.stringify(cache) }
    scheduler(`
test "$PWD" = "$HOME/cache/${namespace}"
test "$MBX_CACHE_DIR" = "$PWD"
test "$MBX_SCHEDULER/$MBX_SCHEDULER_PRESSURE" = true/true
test "$MBX_SCHEDULER_CPUS/$MBX_SCHEDULER_MEMORY" = 4/4096MiB
test "$1 $2 $3 $4" = "reserve --memory 3072MiB --"
test -z "\${CAIRN_BUILD_CACHE-}\${AWS_SECRET_ACCESS_KEY-}\${MBX_SCHED_DISABLE-}"
shift 4
touch "$HOME/held"
"$@"
mv "$HOME/held" "$HOME/released"
`)
  })

  afterEach(async () => {
    for (const child of children) {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill('SIGKILL')
        await once(child, 'exit')
      }
    }

    rmSync(root, { force: true, recursive: true })
  })

  it('reserves before launch, protects silent work and releases after graceful cleanup even on test failure', async () => {
    writeFileSync(policy, '{"idleSeconds":1,"expireSeconds":1}')
    const service = `
test -f held || exit 2
trap "test -f held && touch stopped && exit 0" INT
touch started
while :; do sleep 0.1; done`
    const test = `
while ! test -f started; do sleep 0.1; done
test -z "\${MBX_SCHED_DISABLE-}" || exit 4
sleep 2.4
test -f held && test ! -f stopped && exit 19`
    const job = start(['--signal', 'SIGINT', '--', 'sh', '-ec', service, ':::', 'sh', '-ec', test], { AWS_SECRET_ACCESS_KEY: 'fixture' })
    expect(await job.closed).toBe(19)
    expect(job.output()).not.toContain('Still using')
    expect(existsSync(join(root, 'stopped'))).toBe(true)
    expect(existsSync(join(root, 'released'))).toBe(true)
  })

  it('asks sooner under pressure, accepts renewal and stops on control EOF', async () => {
    writeFileSync(policy, '{"pressureIdleSeconds":1}')
    writeFileSync(join(root, 'pressure.py'), `
import pathlib
import runpy
read = pathlib.Path.read_text
pathlib.Path.read_text = lambda p: 'some avg10=20.00' if str(p) == '/proc/pressure/memory' else read(p)
runpy.run_path("bin/cairn-resource", run_name="__main__")
`)
    const job = start(interactive, {}, 'pressure.py')
    await job.wait('Still using')
    job.child.stdin.write('keep\n')
    await job.wait('Resource retained')
    await vi.waitFor(() => expect(job.output().match(/Still using/g)).toHaveLength(2), { timeout: 5000 })
    job.child.stdin.end()
    expect(await job.closed).toBe(0)
    expect(existsSync(join(root, 'released'))).toBe(true)
  })

  it('only expires an unanswered prompt with explicit opt-in and bounds graceful shutdown', async () => {
    writeFileSync(policy, '{"idleSeconds":1,"expireSeconds":1,"stopGraceSeconds":1}')
    const job = start(['--interactive', '--', 'sh', '-c', 'trap "" TERM; exec sleep 60'])
    await job.wait('Stopping in 1s')
    expect(await job.closed).toBe(0)
    expect(job.output()).toContain('Confirmation expired')
    expect(existsSync(join(root, 'released'))).toBe(true)
  })

  it('cancels while admission is pending without launching the service', async () => {
    // mbx may fork a second scheduler process that inherits stderr.
    // Waiting for close catches leaks even after the direct child exits.
    scheduler('trap "" TERM; sleep 60 & echo queued >&2; wait')
    const job = start(['--interactive', '--', 'touch', 'started'])
    await job.wait('queued')
    job.child.stdin.write('stop\n')
    expect(await job.closed).toBe(0)
    expect(existsSync(join(root, 'started'))).toBe(false)
  })

  it('releases the permit even when a noisy service fills undrained stderr', async () => {
    writeFileSync(policy, '{"idleSeconds":1,"expireSeconds":1,"stopGraceSeconds":1}')
    const job = start(['--interactive', '--', 'sh', '-c', 'exec yes noise >&2'])
    job.child.stderr.pause()
    try {
      await vi.waitFor(() => expect(existsSync(join(root, 'held'))).toBe(true), { timeout: 5000 })
      await delay(1500)
      job.child.stdin.write('stop\n')
      await vi.waitFor(() => expect(existsSync(join(root, 'released'))).toBe(true), { timeout: 7000 })
    }
    finally {
      job.child.stderr.resume()
    }

    expect(await job.closed).toBe(0)
  })

  it('retries blocked prompts before starting the expiry timer', async () => {
    // One large write can leave room for a prompt on a Unix socket.
    writeFileSync(policy, '{"idleSeconds":1,"expireSeconds":1}')
    const job = start([
      '--interactive',
      '--',
      '/usr/bin/python3',
      '-c',
      'import os,time\nfor _ in range(4096): os.write(2,b"x"*128)\ntime.sleep(60)',
    ])
    job.child.stderr.pause()
    await vi.waitFor(() => expect(existsSync(join(root, 'held'))).toBe(true), { timeout: 5000 })
    await delay(2500)
    expect(job.child.exitCode).toBeNull()
    job.child.stderr.resume()
    await vi.waitFor(() => expect(job.output().includes('Still using')).toBe(true), { timeout: 5000 })
    expect(await job.closed).toBe(0)
  })

  it.each([[0, 1], [17, 17]])('checks the reservation through shutdown for test exit %i', async (status, expected) => {
    scheduler('echo ready; while ! test -f "$HOME/stopping"; do sleep .02; done; exit 23')
    const service = 'trap "touch stopping; sleep .3; exit 0" TERM; touch started; while :; do sleep .02; done'
    const test = `while ! test -f started; do sleep .02; done; exit ${status}`
    const job = start(['--', 'sh', '-c', service, ':::', 'sh', '-c', test])
    expect(await job.closed).toBe(expected)
    expect(job.output()).toContain('Reservation failed during shutdown')
  })

  it('preserves test status when launched with ignored SIGCHLD', () => {
    const run = spawnSync('/bin/sh', [
      '-c',
      'trap "" CHLD; exec /usr/bin/python3 -I "$@"',
      'sh',
      shim,
      'run',
      '--memory-mib',
      '3072',
      '--',
      'sleep',
      '10',
      ':::',
      'sh',
      '-c',
      'exit 17',
    ], { cwd: root, env, timeout: 5000 })
    expect(run.status).toBe(17)
  })

  it('rejects interactive launches with closed stdin', async () => {
    const job = start(['--interactive', '--', 'touch', 'started'])
    job.child.stdin.end()
    expect(await job.closed).toBe(1)
    expect(job.output()).toContain('Use ::: TEST')
    expect(existsSync(join(root, 'started'))).toBe(false)
  })

  it('refuses to reuse a missing stdin descriptor for a control pipe', () => {
    const result = spawnSync('/bin/sh', [
      '-c',
      'exec /usr/bin/python3 -I "$@" 0<&-',
      'sh',
      shim,
      'run',
      '--memory-mib',
      '3072',
      '--interactive',
      '--',
      'touch',
      'started',
    ], { cwd: root, env, timeout: 5000 })
    expect(result.status).toBe(1)
    expect(result.stderr.toString()).toContain('Use ::: TEST')
    expect(existsSync(join(root, 'started'))).toBe(false)
  })

  it('reaps a queued scheduler group even when the leader exits first', async () => {
    scheduler('sleep 60 & kill -KILL $$')
    const job = start(interactive)
    expect(await job.closed).toBe(1)
  })

  it('keeps the queued mbx worker bound to the supervisor even on SIGKILL', async () => {
    scheduler(`
if test "$MBX_RESERVE_WORKER" = 1; then
  echo waiting >&2
  exec sleep 60
fi
sleep 60 & echo waiting >&2; wait`)
    const job = start(interactive)
    await job.wait('waiting')
    job.child.kill('SIGKILL')
    expect(await job.closed).toBeNull()
  })

  it('preserves test failure when the service shuts down just after it', async () => {
    const job = start([
      '--',
      'sh',
      '-c',
      'while ! test -f done; do sleep .01; done; sleep .1',
      ':::',
      'sh',
      '-c',
      'touch done; exit 19',
    ])
    expect(await job.closed).toBe(19)
  })

  it('cannot report a pass when both children have already exited', async () => {
    const command = (name, code) => [
      'sh',
      '-c',
      `echo $$ > ${name}; while ! test -f go; do sleep .01; done; exit ${code}`,
    ]
    const job = start(['--', ...command('service', 42), ':::', ...command('test', 0)])
    const markers = ['service', 'test'].map(name => join(root, name))
    await vi.waitFor(() => expect(markers.every(existsSync)).toBe(true))
    job.child.kill('SIGSTOP')
    writeFileSync(join(root, 'go'), '')
    for (const file of markers) {
      const pid = readFileSync(file, 'utf8').trim()
      await vi.waitFor(() => expect(readFileSync(`/proc/${pid}/stat`, 'utf8')).toContain(') Z '))
    }

    job.child.kill('SIGCONT')
    expect(await job.closed).toBe(1)
  })

  it('closes both inherited output streams when the supervisor is killed', async () => {
    const job = start([
      '--',
      'sh',
      '-c',
      'echo service-started >&2; exec sleep 60',
      ':::',
      'sh',
      '-c',
      'echo test-started >&2; exec sleep 60',
    ])
    await job.wait('service-started')
    await job.wait('test-started')
    job.child.kill('SIGKILL')
    // Both commands inherited stderr. close waits for the last writer.
    expect(await job.closed).toBeNull()
  })

  it('fails closed on scheduler, service and consumer failures', async () => {
    expect(await start(['--', 'false', ':::', 'sleep', '60']).closed).toBe(1)
    expect(await start(['--', 'sleep', '60', ':::', 'missing-command']).closed).toBe(1)
    expect(await start(['--', 'missing-service', ':::', 'touch', 'started']).closed).toBe(1)
    expect(existsSync(join(root, 'started'))).toBe(false)
    scheduler('exit 1')
    expect(await start(['--interactive', '--', 'touch', 'started']).closed).toBe(1)
    expect(existsSync(join(root, 'started'))).toBe(false)
  })

  it('stops only its own foreground process after scheduler loss', async () => {
    scheduler('echo ready; echo $$ > "$HOME/permit"; exec sleep 60')
    const other = spawn('sleep', ['60'])
    children.push(other)
    const job = start(interactive)
    await job.wait('Resource started')
    process.kill(Number(readFileSync(join(root, 'permit'))), 'SIGTERM')
    expect(await job.closed).toBe(1)
    expect(job.output()).toContain('Reservation lost')
    expect(other.exitCode).toBeNull()
    expect(other.signalCode).toBeNull()
  })

  it('rejects invalid pools, isolated clients, oversized requests and malformed installation policy', () => {
    const reject = (build, size = 1) => {
      const result = spawnSync('/usr/bin/python3', ['-I', shim, 'run', '--memory-mib', `${size}`, ...interactive], {
        cwd: root,
        env: { ...env, CAIRN_BUILD_CACHE: JSON.stringify(build) },
      })
      expect(result.status).toBe(1)
      expect(result.stderr.toString()).toContain('Invalid administrator pool')
    }

    reject(null)
    reject({ ...cache, client: 'protected' })
    reject({ ...cache, client: 'firecracker' })
    reject({ ...cache, namespace: '../bad' })
    reject({ ...cache, pool: {} })
    reject(cache, 4097)
    reject(cache, 0)
    writeFileSync(policy, '{"expireSeconds":-1}')
    reject(cache)
    expect(existsSync(join(root, 'released'))).toBe(false)
  })
})
