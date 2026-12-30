import { spawn } from 'node:child_process'
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { createServer } from 'node:net'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { parse } from 'yaml'

const root = new URL('../../', import.meta.url)
const workflow = parse(readFileSync(new URL('.github/workflows/ci.yaml', root), 'utf8'))
const storageWorkflow = parse(readFileSync(new URL('.github/workflows/ci-storage.yaml', root), 'utf8'))
const realSudo = process.env.CAIRN_TEST_REAL_SUDO === '1'
const setup = workflow.jobs.backend.steps.find(step => step.name === 'Install native test dependencies')
const realSetsid = ['/usr/bin/setsid', '/bin/setsid'].find(candidate => existsSync(candidate))
// Work budgets for the deadline phase, chosen by what must happen before it
// expires, within a two-second harness per phase:
// - a privilege-entry stall never reaches APT;
// - an APT expiry needs admission first: the privileged owner's worker reports
//   APT's process group. A deadline before that is not reported as a timeout.
//   The fake APT command itself may or may not have started. The budget keeps
//   headroom over the explicit 250 ms admission delay, and lets an undelayed
//   fake start within a fresh install budget;
// - a started fake APT with the explicit 200 ms startup controls also needs
//   Node startup (and sometimes a child spawn) under scheduler contention.
const entryExpirySeconds = 0.15
const admittedExpirySeconds = 0.45
const startedFixtureSeconds = 0.75

const westRunnerMirrors = [
  'http://us-west-2.ec2.archive.ubuntu.com/ubuntu/\tpriority:1',
  'https://archive.ubuntu.com/ubuntu/\tpriority:2',
  'https://security.ubuntu.com/ubuntu/\tpriority:3',
  '',
].join('\n')

function liveFixturePids(calls, readStat = pid => readFileSync(`/proc/${pid}/stat`, 'utf8')) {
  return calls.filter(({ pid }) => {
    try {
      const stat = readStat(pid)
      const state = stat[stat.lastIndexOf(') ') + 2]

      // Linux can expose X (dead) while reaping a Z (zombie) between snapshots.
      return state !== 'Z' && state !== 'X'
    }
    catch {
      return false
    }
  }).map(call => call.pid)
}

async function executeSetup(fault = '', {
  profile = 'native',
  closeOutput = false,
  blockedOutput = false,
  throwingMarker = false,
  cancelMarkerFailure = false,
  entryAllowanceSeconds = 0.65,
  aptStartupDelayMs = 0,
  aptEntryDelayMs = 0,
  faultStartupDelayMs = 0,
  admissionDelayMs = 0,
  delayControllerRetirement = false,
  recordOwnerLimits = false,
  workSeconds: faultWorkSeconds,
  interruptSignal,
  interruptPhase = 'descendant',
  minimumSignalDelayMs = 0,
  runnerEnvironment = '',
  mirrors,
} = {}) {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'cairn-native-dependencies-'))
  const history = path.join(directory, 'calls.jsonl')
  writeFileSync(history, '')
  const mirrorList = path.join(directory, 'apt-mirrors.txt')
  if (mirrors !== undefined)
    writeFileSync(mirrorList, mirrors)
  const deadlinePhase = ['install', 'slow-update'].includes(fault) ? 'install' : 'update'
  const closedControlPath = path.join(directory, 'closed-control.sock')
  const closedControl = fault === 'closed-control' ? createServer(socket => socket.end()) : undefined
  if (closedControl)
    await new Promise(resolve => closedControl.listen(closedControlPath, resolve))

  // Pause after group closure until the fallback has taken down the sudo
  // fixture. Give the launcher a chance to observe the receipt before the
  // guard checks the cancellation marker, within the 400 ms closure budget.
  const guardDelay = String.raw`
printf() {
  builtin printf "$@" || return 1
  if [ "$1" = 'CLOSED\n' ]; then
    while kill -0 "$entry_pid" 2>/dev/null; do sleep 0.01; done
    builtin printf '{"phase":"guard-delay","pid":%s}\n' "$$" >> "$fixture_history"
    sleep 0.1
  fi
}
`
  const recordSpawn = `
import childProcess from 'node:child_process'
import { appendFileSync, existsSync, readFileSync } from 'node:fs'
import { syncBuiltinESMExports } from 'node:module'

const fault = ${JSON.stringify(fault)}
const record = call => appendFileSync(${JSON.stringify(history)}, JSON.stringify(call) + '\\n')
if (['stalled-supervision', 'controller-crash'].includes(fault))
  record({ phase: 'controller', pid: process.pid })

// Park the controller before entry-ready and its control connection. Wait
// for the launcher's cancellation marker, not a guess at signal latency.
if (fault === 'delayed-entry') {
  const cancelPath = process.argv.at(-1) + '.cancel'
  const deadline = performance.now() + 2000
  record({ phase: 'entry-waiting', pid: process.pid })
  while (!existsSync(cancelPath)) {
    if (performance.now() >= deadline)
      throw new Error('Missing privilege-entry cancellation marker')
    await new Promise(resolve => setTimeout(resolve, 10))
  }
  record({ phase: 'entry-resumed', pid: process.pid })
}

const spawn = childProcess.spawn
childProcess.spawn = function (command, args, ...options) {
  const startsOwner = command === 'timeout' && args.includes('cairn-native-apt-owner')
  if (startsOwner) {
    if (${delayControllerRetirement}) {
      const history = ${JSON.stringify(history)}
      const entry = JSON.parse(readFileSync(history, 'utf8').split('\\n')[0])
      const script = args.indexOf('cairn-native-apt-owner') - 1
      options[0].env = { ...process.env, entry_pid: String(entry.pid), fixture_history: history }
      args[script] = ${JSON.stringify(guardDelay)} + args[script]
    }

    // Redirect the production mirror path regardless of the runner settings
    // under test. Even a regressed runner gate must never edit the host file.
    const index = args.indexOf('/etc/apt/apt-mirrors.txt')
    if (index !== -1)
      args[index] = ${JSON.stringify(mirrorList)}
  }

  const child = spawn.call(this, command, args, ...options)
  if (startsOwner && ${recordOwnerLimits})
    record({ phase: 'owner-limit', pid: process.pid, limit: args.find(value => /^[0-9.]+s$/.test(value)) })
  return child
}

const spawnSync = childProcess.spawnSync
childProcess.spawnSync = function (command, args, ...options) {
  const result = spawnSync.call(this, command, args, ...options)
  if (fault === 'stalled-supervision' && command === '/usr/bin/printf' && args.some(value => value.includes('event=apt-start')))
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 5000)
  return result
}
syncBuiltinESMExports()
`
  const fixture = `#!${process.execPath}
const { spawn, spawnSync } = require('node:child_process')
const { appendFileSync, readFileSync } = require('node:fs')
const { basename } = require('node:path')
const { constants } = require('node:os')
const name = basename(process.argv[1])
const args = process.argv.slice(2)
const phase = name === 'sudo' ? 'entry' : args.includes('update') ? 'update' : 'install'
// Models a faulted command that the host has not scheduled before its deadline.
if (phase === ${JSON.stringify(fault)} && ${faultStartupDelayMs} > 0)
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ${faultStartupDelayMs})
// Entry delay applies to the deadline phase only: a preceding successful phase
// must not consume the harness before the targeted scenario starts.
if (phase === ${JSON.stringify(deadlinePhase)} && ${aptEntryDelayMs} > 0) {
  appendFileSync(${JSON.stringify(history)}, JSON.stringify({ phase: 'apt-entry', pid: process.pid, uid: process.getuid() }) + '\\n')
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ${aptEntryDelayMs})
}
appendFileSync(${JSON.stringify(history)}, JSON.stringify({ phase, pid: process.pid, uid: process.getuid(), args }) + '\\n')
if (phase === 'update' && ${mirrors !== undefined})
  appendFileSync(${JSON.stringify(history)}, JSON.stringify({phase: 'update-mirrors', contents: readFileSync(${JSON.stringify(mirrorList)}, 'utf8')}) + '\\n')
if (phase !== 'entry' && ${aptStartupDelayMs} > 0)
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ${aptStartupDelayMs})
const fault = ${JSON.stringify(fault)}
// An update that outlasts the whole install budget, before a successful install.
if (phase === 'update' && fault === 'slow-update')
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 500)
// Simulate startup taking longer than the 400 ms interruption fallback.
if (phase === 'entry' && fault === 'delayed-entry')
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 450)
if (phase === 'entry')
  args.splice(args.indexOf(process.execPath) + 1, 0, '--import', ${JSON.stringify(`data:text/javascript,${encodeURIComponent(recordSpawn)}`)})
if (phase === 'entry' && ['closure-marker-failure', 'fail-update-without-closure'].includes(fault))
  appendFileSync(args.at(-1) + '.update.closed', 'not a closure receipt')
if (phase === 'entry' && fault === 'closed-control')
  args[args.length - 1] = ${JSON.stringify(closedControlPath)}
if (phase === fault) {
  setInterval(() => {}, 1000)
} else if (phase === 'update' && ['hard-stall', 'orphan-stall', 'fail-descendant', 'success-descendant', 'stalled-supervision', 'owner-crash', 'controller-crash'].includes(fault)) {
  if (['hard-stall', 'stalled-supervision', 'owner-crash', 'controller-crash'].includes(fault)) process.on('SIGTERM', () => {})
  const child = spawn(process.execPath, ['-e', "process.on('SIGTERM', () => {}); setInterval(() => {}, 1000)"], { stdio: 'inherit' })
  appendFileSync(${JSON.stringify(history)}, JSON.stringify({ phase: 'descendant', pid: child.pid }) + '\\n')
  if (fault === 'owner-crash') process.kill(process.ppid, 'SIGKILL')
  if (fault === 'controller-crash') {
    const controller = readFileSync(${JSON.stringify(history)}, 'utf8').trim().split('\\n').map(JSON.parse).find(call => call.phase === 'controller')
    process.kill(controller.pid, 'SIGKILL')
  }
  if (fault === 'fail-descendant') process.exit(42)
  if (fault === 'success-descendant') process.exit(0)
  setInterval(() => {}, 1000)
} else if (phase === 'update' || phase === 'install') {
  process.exit(fault === 'fail-' + phase || (fault === 'fail-update-without-closure' && phase === 'update') ? 42 : 0)
} else {
  if (args[0] === '-n') args.shift()
  const command = args.shift()
  const result = ${realSudo ? `spawnSync('/usr/bin/sudo', ['-n', 'env', ${JSON.stringify(`PATH=${directory}${path.delimiter}${process.env.PATH}`)}, command, ...args], { stdio: 'inherit' })` : `spawnSync(command, args, { stdio: 'inherit' })`}
  process.exit(result.status ?? (128 + (constants.signals[result.signal] ?? 0)))
}
`
  for (const name of ['sudo', 'apt-get'])
    writeFileSync(path.join(directory, name), fixture, { mode: 0o700 })
  if (fault === 'mirror-stall') {
    writeFileSync(path.join(directory, 'sed'), `#!${process.execPath}
const { appendFileSync } = require('node:fs')
process.on('SIGTERM', () => {})
appendFileSync(${JSON.stringify(history)}, JSON.stringify({ phase: 'mirror-edit', pid: process.pid, uid: process.getuid() }) + '\\n')
setInterval(() => {}, 1000)
`, { mode: 0o700 })
  }

  // Delays only the deadline phase's admission worker, before it reports APT's
  // process group to the privileged owner.
  if (admissionDelayMs > 0) {
    writeFileSync(path.join(directory, 'setsid'), `#!/bin/sh
worker=0
target=0
for argument do
  [ "$argument" = cairn-native-apt-worker ] && worker=1
  [ "$argument" = ${deadlinePhase} ] && target=1
done
if [ "$worker$target" = 11 ]; then
  printf '{"phase":"admission-delay","pid":%s}\\n' "$$" >> ${JSON.stringify(history)}
  sleep ${admissionDelayMs / 1000}
fi
exec ${realSetsid} "$@"
`, { mode: 0o700 })
  }

  const fillOutput = `let full = false; const bytes = Buffer.alloc(64 * 1024); for (let i = 0; i < 256; i++) { try { writeSync(process.stdout.fd, bytes); } catch (error) { full = error.code === 'EAGAIN'; break; } } appendFileSync(${JSON.stringify(history)}, JSON.stringify({ phase: 'blocked-output', pid: process.pid, full }) + '\\n');`
  // Only the fault phase needs a shortened work budget. Successful preceding
  // phases and ordinary failures keep the production profile: startup and
  // bounded marker writes may exceed the shortened deadline.
  // The independent two-second harness still rejects a stuck setup or cleanup.
  const exercisesDeadline = ['entry', 'update', 'install', 'hard-stall', 'orphan-stall', 'stalled-supervision'].includes(fault)
  const fixtureWorkSeconds = fault === 'entry' ? entryExpirySeconds : startedFixtureSeconds
  const workSeconds = faultWorkSeconds ?? (fault === 'controller-crash' ? 2 : interruptSignal && !cancelMarkerFailure ? 5 : exercisesDeadline ? fixtureWorkSeconds : undefined)
  const phaseSeconds = workSeconds === undefined ? {} : { [deadlinePhase]: workSeconds }
  const cancelFault = cancelMarkerFailure ? `import fs from 'node:fs'; import { syncBuiltinESMExports } from 'node:module'; const mkdir = fs.mkdirSync; fs.mkdirSync = function(candidate, ...args) { if (candidate.endsWith('owner.sock.cancel')) throw new Error('fixture metadata refusal'); return mkdir.call(this, candidate, ...args); }; syncBuiltinESMExports();` : ''
  const driver = `${cancelFault} import { writeSync, appendFileSync } from 'node:fs'; import { installNativeCiDependencies } from ${JSON.stringify(new URL('scripts/ci/install-native-ci-dependencies.mjs', root).href)}; ${blockedOutput ? fillOutput : ''} process.exitCode = await installNativeCiDependencies({ profile: ${JSON.stringify(profile)}, phaseSeconds: ${JSON.stringify(phaseSeconds)}, entryAllowanceSeconds: ${entryAllowanceSeconds}, killAfterSeconds: 0.4${throwingMarker ? ', write: () => { throw new Error("fixture marker failure") }' : ''} });`
  const unsupportedProfile = !['native', 'android-network'].includes(profile)
  const useDriver = fault || closeOutput || blockedOutput || throwingMarker
  const androidCommand = 'node scripts/ci/install-native-ci-dependencies.mjs --profile android-network'
  const command = interruptSignal || unsupportedProfile || useDriver ? process.execPath : '/bin/bash'
  const interruptPublicCli = interruptSignal && interruptPhase === 'descendant'
  const args = interruptPublicCli || unsupportedProfile
    ? [fileURLToPath(new URL('scripts/ci/install-native-ci-dependencies.mjs', root)), '--profile', profile]
    : useDriver
      ? ['--input-type=module', '-e', driver]
      : ['--noprofile', '--norc', '-e', '-o', 'pipefail', '-c', profile === 'android-network' ? androidCommand : setup.run]
  const started = performance.now()
  const child = spawn(command, args, {
    cwd: root,
    detached: true,
    env: { PATH: `${directory}${path.delimiter}${process.env.PATH}`, RUNNER_ENVIRONMENT: runnerEnvironment },
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  let output = ''
  const readCalls = () => readFileSync(history, 'utf8').trim().split('\n').filter(Boolean).map(JSON.parse)
  let liveAtPublicExit
  child.on('exit', () => liveAtPublicExit = liveFixturePids(readCalls()))

  function killFixtureProcesses() {
    for (const line of readFileSync(history, 'utf8').trim().split('\n').filter(Boolean)) {
      try {
        process.kill(JSON.parse(line).pid, 'SIGKILL')
      }
      catch {
        // The record may be incomplete or the fixture process may have exited.
      }
    }
  }

  let harnessKilled = false
  const timer = setTimeout(() => {
    harnessKilled = true
    try {
      process.kill(-child.pid, 'SIGKILL')
    }
    catch {
      // A faulty descendant may hold output after the direct child exited.
    }

    killFixtureProcesses()
  }, 2000)

  let signalSent = false
  const interruptAtAdmission = interruptSignal && interruptPhase === 'apt-start'
  const signalTimer = interruptSignal && !interruptAtAdmission
    ? setInterval(() => {
        if (performance.now() - started < minimumSignalDelayMs)
          return
        if (!readFileSync(history, 'utf8').includes(`"phase":"${interruptPhase}"`))
          return

        clearInterval(signalTimer)
        signalSent = child.kill(interruptSignal)

        // The real CLI keeps its production TERM grace. Give cleanup its own
        // two-second watchdog once the public interrupt has been sent.
        if (interruptPublicCli && signalSent)
          timer.refresh()
      }, 10)
    : undefined

  let installStarted
  child.stdout.on('data', (bytes) => {
    output += bytes
    // A successful update gets its own budget. Reset the independent watchdog
    // once at the install boundary, never for a retry or a progress marker.
    if (deadlinePhase === 'install' && installStarted === undefined && output.includes('phase=install event=start ')) {
      installStarted = performance.now()
      timer.refresh()
    }

    // The short fallback deadline may expire before APT's fixture script runs.
    // Its owned group is admitted and supervision stalls at this existing marker.
    if (interruptAtAdmission && !signalSent && output.includes('phase=update event=apt-start'))
      signalSent = child.kill(interruptSignal)
  })
  child.stderr.on('data', bytes => output += bytes)
  if (closeOutput)
    child.stdout.destroy()
  if (blockedOutput) {
    child.stdout.pause()
    child.on('exit', () => child.stdout.destroy())
  }

  try {
    const result = await new Promise(resolve => child.on('close', (status, signal) => resolve({ status, signal })))
    const ended = performance.now()
    const calls = readCalls()
    if (realSudo) {
      for (const call of calls.filter(call => ['update', 'install', 'mirror-edit'].includes(call.phase)))
        expect(call.uid).toBe(0)
    }

    const controlDirectoriesRemaining = calls.filter(call => call.phase === 'entry')
      .map(call => call.args.at(-1))
      .filter(candidate => typeof candidate === 'string' && path.basename(candidate) === 'owner.sock')
      .map(candidate => path.dirname(candidate))
      .filter(candidate => existsSync(candidate))
    expect(controlDirectoriesRemaining).toEqual([])
    return {
      ...result,
      output,
      calls,
      harnessKilled,
      survivingFixturePids: liveFixturePids(calls),
      updateMs: (installStarted ?? ended) - started,
      installMs: installStarted === undefined ? undefined : ended - installStarted,
      signalSent,
      liveAtPublicExit,
    }
  }
  finally {
    clearTimeout(timer)
    clearInterval(signalTimer)
    if (closedControl)
      await new Promise(resolve => closedControl.close(resolve))
    killFixtureProcesses()
    rmSync(directory, { recursive: true, force: true })
  }
}

describe('native CI dependency setup', () => {
  it('keeps a zombie out of both snapshots as it is reaped', () => {
    const calls = [{ pid: 1 }, { pid: 2 }]
    const snapshot = state => liveFixturePids(calls, pid => `${pid} (node) ${pid === 1 ? state : 'S'} 1`)

    expect(snapshot('Z')).toEqual([2])
    expect(snapshot('X')).toEqual([2])
  })

  const azureRunnerMirrors = westRunnerMirrors.replace(
    'http://us-west-2.ec2.archive.ubuntu.com',
    'https://azure.archive.ubuntu.com',
  )
  const eastRunnerMirrors = westRunnerMirrors.replace('us-west-2', 'us-east-1')
  const westMirrorWithoutPriority = 'http://us-west-2.ec2.archive.ubuntu.com/ubuntu\r\n'
  const azureMirrorWithoutPriority = 'https://azure.archive.ubuntu.com/ubuntu\r\n'
  it.each([
    ['github-hosted', 'native', westRunnerMirrors, azureRunnerMirrors],
    ['github-hosted', 'native', westMirrorWithoutPriority, azureMirrorWithoutPriority],
    ['github-hosted', 'native', eastRunnerMirrors, eastRunnerMirrors],
    ['github-hosted', 'android-network', westRunnerMirrors, westRunnerMirrors],
    ['self-hosted', 'native', westRunnerMirrors, westRunnerMirrors],
    ['', 'native', westRunnerMirrors, westRunnerMirrors],
  ])('selects the mirror before APT reads it (%s %s)', async (runnerEnvironment, profile, mirrors, expected) => {
    const result = await executeSetup('', { runnerEnvironment, profile, mirrors })
    expect(result.status).toBe(0)
    expect(result.calls.filter(call => call.phase === 'update-mirrors')).toEqual([
      { phase: 'update-mirrors', contents: expected },
    ])
  })

  it.each([undefined, 'SIGTERM'])('cleans a stalled privileged mirror edit before returning (%s)', async (interruptSignal) => {
    const result = await executeSetup('mirror-stall', {
      runnerEnvironment: 'github-hosted',
      mirrors: westRunnerMirrors,
      workSeconds: interruptSignal ? 5 : startedFixtureSeconds,
      interruptSignal,
      interruptPhase: 'mirror-edit',
    })
    expect(result.harnessKilled).toBe(false)
    expect(result.calls.filter(call => call.phase === 'mirror-edit')).toHaveLength(1)
    expect(result.signalSent).toBe(Boolean(interruptSignal))
    expect(result.status).toBe(interruptSignal ? 143 : 124)
    expect(result.calls.some(call => call.phase === 'update' || call.phase === 'install')).toBe(false)
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
  })

  it('installs the unchanged package set exactly once after a successful index refresh', async () => {
    const result = await executeSetup()
    expect(result.status).toBe(0)
    expect(result.harnessKilled).toBe(false)
    const apt = result.calls.filter(call => ['update', 'install'].includes(call.phase))
    expect(apt.map(call => call.phase)).toEqual(['update', 'install'])
    expect(apt[1].args.slice(apt[1].args.indexOf('install') + 1)).toEqual(['-y', '--no-install-recommends', 'libclang-dev', 'age', 'e2fsprogs', 'fakeroot', 'xfsprogs'])
    expect(result.output).toContain('phase=update event=apt-start')
    expect(result.output).toContain('phase=install event=end code=0')
  })

  it('preserves the observed Android caller\'s exact closed package profile', async () => {
    const result = await executeSetup('', { profile: 'android-network' })
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(0)
    const apt = result.calls.filter(call => ['update', 'install'].includes(call.phase))
    expect(apt.map(call => call.phase)).toEqual(['update', 'install'])
    expect(apt[1].args.slice(apt[1].args.indexOf('install') + 1)).toEqual(['-y', '--no-install-recommends', 'iproute2', 'iptables', 'util-linux'])
    expect(result.output).toContain('profile=android-network')
  })

  it('bounds the observed Android profile through the same privileged supervisor', async () => {
    const result = await executeSetup('update', { profile: 'android-network' })
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(124)
    expect(result.output).toContain('profile=android-network')
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
    expect(result.survivingFixturePids).toEqual([])
  })

  it.each(['arbitrary-packages', 'constructor'])('refuses unsupported profile %s before privilege entry', async (profile) => {
    const result = await executeSetup('', { profile })
    expect(result.status).toBe(2)
    expect(result.calls).toEqual([])
  })

  // An install deadline may expire after APT admission but before a loaded
  // host starts the faulted APT command. Phase markers, not the command's own
  // start, identify the bounded phase; APT is never run again after it. The
  // update stall keeps the started-fixture budget, as before.
  it.each([
    ['entry', entryExpirySeconds, 0, 0],
    ['update', startedFixtureSeconds, 0, 0],
    ['install', admittedExpirySeconds, 0, 0],
    ['install', admittedExpirySeconds, 1000, 0],
    ['install', admittedExpirySeconds, 0, 250],
  ])('bounds and identifies a silent %s stall without starting later work (budget %s s, command startup delay %i ms, admission delay %i ms)', async (fault, workSeconds, faultStartupDelayMs, admissionDelayMs) => {
    const result = await executeSetup(fault, {
      workSeconds,
      faultStartupDelayMs,
      admissionDelayMs,
      recordOwnerLimits: true,
    })
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(124)
    expect(result.output).toContain(`phase=${fault === 'install' ? 'install' : 'update'} event=start`)
    expect(result.output.includes('phase=update event=apt-start')).toBe(fault !== 'entry')
    // The privileged owner bounds APT with the configured limit, not the
    // profile maximum; the outer fail-safes alone would still end in 124.
    const ownerLimits = result.calls.filter(call => call.phase === 'owner-limit').map(call => call.limit)
    expect(ownerLimits).toEqual({ entry: [], update: [`${workSeconds}s`], install: ['120s', `${workSeconds}s`] }[fault])
    expect(result.output.match(/phase=install event=start /g) ?? []).toHaveLength(fault === 'install' ? 1 : 0)
    const installs = result.calls.filter(call => call.phase === 'install')
    if (fault === 'install') {
      expect(result.output).toContain('phase=update event=end code=0')
      expect(result.output.match(/phase=install event=apt-start /g) ?? []).toHaveLength(1)
      expect(result.output).toContain('phase=install event=end code=124')
      expect(result.calls.filter(call => call.phase === 'update')).toHaveLength(1)
      expect(result.calls.filter(call => call.phase === 'admission-delay')).toHaveLength(admissionDelayMs ? 1 : 0)
      // A delayed fixture is stopped with its group before it can run.
      if (faultStartupDelayMs)
        expect(installs).toHaveLength(0)
      else
        expect(installs.length).toBeLessThanOrEqual(1)
      expect(result.liveAtPublicExit).toEqual([])
      expect(result.survivingFixturePids).toEqual([])
    }
    else {
      expect(installs).toHaveLength(0)
    }

    expect(result.updateMs).toBeLessThan(1800)
    if (fault === 'install')
      expect(result.installMs).toBeLessThan(1800)
  })

  it.each(['update', 'install'])('starts the synthetic %s process before its deadline despite delayed entry', async (fault) => {
    const result = await executeSetup(fault, { aptEntryDelayMs: 200 })
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(124)
    const started = result.calls.filter(call => call.phase === fault)
    expect(started).toHaveLength(1)
    // Only the targeted process was delayed, and it then started.
    expect(result.calls.filter(call => call.phase === 'apt-entry').map(call => call.pid)).toEqual([started[0].pid])
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
  })

  // The install budget starts with install itself. An update that outlasts the
  // whole budget leaves it intact: the install command starts and succeeds.
  it('gives install a fresh budget after an update that outlasts it', async () => {
    const result = await executeSetup('slow-update', { workSeconds: admittedExpirySeconds })
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(0)
    const updateElapsed = Number(result.output.match(/phase=update event=end code=0 elapsed_ms=(\d+)/)?.[1])
    expect(updateElapsed).toBeGreaterThan(admittedExpirySeconds * 1000)
    expect(result.output).toContain(`phase=install event=start limit_seconds=${admittedExpirySeconds}`)
    expect(result.output).toContain('phase=install event=end code=0')
    expect(result.calls.filter(call => call.phase === 'update')).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(1)
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
    expect(result.updateMs).toBeLessThan(1800)
    expect(result.installMs).toBeLessThan(1800)
  })

  // A slow update before an install expiry, including an install command that
  // could only start after its deadline.
  it.each([0, 1000])('reaches the install deadline after a slow successful update (install startup delay %i ms)', async (faultStartupDelayMs) => {
    const result = await executeSetup('install', {
      aptStartupDelayMs: 250,
      workSeconds: admittedExpirySeconds,
      faultStartupDelayMs,
      recordOwnerLimits: true,
    })
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(124)
    expect(result.output).toContain('phase=update event=end code=0')
    expect(result.output.match(/phase=install event=start /g) ?? []).toHaveLength(1)
    expect(result.output.match(/phase=install event=apt-start /g) ?? []).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'owner-limit').map(call => call.limit)).toEqual(['120s', `${admittedExpirySeconds}s`])
    expect(result.output).toContain('phase=install event=end code=124')
    expect(result.calls.filter(call => call.phase === 'update')).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'install').length).toBeLessThanOrEqual(faultStartupDelayMs ? 0 : 1)
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
    expect(result.updateMs).toBeLessThan(1800)
    expect(result.installMs).toBeLessThan(1800)
  })

  it.each(['update', 'install'])('preserves %s failure and does not retry it', async (phase) => {
    const result = await executeSetup(`fail-${phase}`)
    expect(result.status).toBe(42)
    expect(result.harnessKilled).toBe(false)
    expect(result.calls.filter(call => call.phase === phase)).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(phase === 'install' ? 1 : 0)
  })

  it.each([
    ['hard-stall', 0],
    ['orphan-stall', 0],
    ['hard-stall', 200],
    ['orphan-stall', 200],
  ])('kills owned descendants for %s (APT startup delay %i ms)', async (fault, aptStartupDelayMs) => {
    const result = await executeSetup(fault, { aptStartupDelayMs })
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(124)
    expect(result.output).toContain('phase=update event=apt-start')
    expect(result.calls.filter(call => call.phase === 'descendant')).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
  })

  it.each([
    ['native', 'stalled-supervision'],
    ['android-network', 'stalled-supervision'],
    ['native', 'controller-crash'],
    ['android-network', 'controller-crash'],
    ['native', 'owner-crash'],
    ['android-network', 'owner-crash'],
  ])('cleans APT before public exit for %s after %s', async (profile, fault) => {
    const result = await executeSetup(fault, { profile })
    expect(result.status).toBe(137)
    expect(result.harnessKilled).toBe(false)
    if (fault === 'controller-crash')
      expect(result.calls.filter(call => call.phase === 'controller')).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'descendant')).toHaveLength(1)
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
  })

  it.each([['closure-marker-failure', 1], ['fail-update-without-closure', 42]])('never reports success without a closure receipt (%s)', async (fault, code) => {
    const result = await executeSetup(fault)
    expect(result.status).toBe(code)
    expect(result.harnessKilled).toBe(false)
    expect(result.output).toContain('event=cleanup-unknown')
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
  })

  it.each([
    ['native', 'SIGINT', 130],
    ['native', 'SIGTERM', 143],
    ['android-network', 'SIGINT', 130],
    ['android-network', 'SIGTERM', 143],
  ])('settles stalled privileged supervision before public cancellation (%s, %s)', async (profile, interruptSignal, code) => {
    const result = await executeSetup('stalled-supervision', { profile, interruptSignal, interruptPhase: 'update' })
    expect(result.status).toBe(code)
    expect(result.signalSent).toBe(true)
    expect(result.harnessKilled).toBe(false)
    expect(result.calls.filter(call => call.phase === 'descendant')).toHaveLength(1)
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
  })

  it('retains cancellation after the sudo fallback until the stalled controller retires', async () => {
    const result = await executeSetup('stalled-supervision', {
      interruptSignal: 'SIGTERM',
      interruptPhase: 'update',
      delayControllerRetirement: true,
    })
    expect(result.status).toBe(143)
    expect(result.signalSent).toBe(true)
    expect(result.harnessKilled).toBe(false)
    expect(result.calls.filter(call => call.phase === 'descendant')).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'guard-delay')).toHaveLength(1)
    expect(result.output).not.toContain('event=cleanup-unknown')
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
  })

  // Cancellation starts at admission. A stalled controller can consume both
  // 400 ms kill allowances after the work deadline. Move 300 ms from work to
  // privilege entry so the controller can settle before the outer timeout,
  // keeping that timeout and the independent two-second harness unchanged.
  it.each([
    ['SIGINT', 130, 0],
    ['SIGTERM', 143, 0],
    ['SIGINT', 130, 250],
    ['SIGTERM', 143, 250],
  ])('retains owned cleanup if cancellation metadata fails (%s, exit %i, APT entry delay %i ms)', async (interruptSignal, code, aptEntryDelayMs) => {
    const result = await executeSetup('stalled-supervision', {
      interruptSignal,
      interruptPhase: 'apt-start',
      cancelMarkerFailure: true,
      entryAllowanceSeconds: 0.95,
      workSeconds: admittedExpirySeconds,
      recordOwnerLimits: true,
      aptEntryDelayMs,
    })
    expect(result.status).toBe(code)
    expect(result.signalSent).toBe(true)
    expect(result.harnessKilled).toBe(false)
    expect(result.output).toContain('phase=control event=cancel-marker-error')
    expect(result.output).not.toContain('event=cleanup-unknown')
    expect(result.calls.filter(call => call.phase === 'owner-limit').map(call => call.limit)).toEqual([`${admittedExpirySeconds}s`])
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
  })

  // The CLI gives a stalled APT group one second to stop. Model a late
  // interrupt from launch so a slow startup counts toward the delay.
  it.each([
    ['SIGINT', 130, 0],
    ['SIGTERM', 143, 0],
    ['SIGTERM', 143, 1200],
  ])('finishes privileged cleanup before public %s exit (code %i, minimum time before signal %i ms)', async (interruptSignal, code, minimumSignalDelayMs) => {
    const result = await executeSetup('hard-stall', { interruptSignal, minimumSignalDelayMs })
    expect(result.signalSent).toBe(true)
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(code)
    expect(result.signal).toBeNull()
    expect(result.calls.filter(call => call.phase === 'descendant')).toHaveLength(1)
    expect(result.output).not.toContain('event=cleanup-unknown')
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.survivingFixturePids).toEqual([])
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
  })

  it.each([['SIGINT', 130], ['SIGTERM', 143]])('bounds public %s during stalled privilege entry', async (interruptSignal, code) => {
    const result = await executeSetup('entry', { interruptSignal, interruptPhase: 'entry' })
    expect(result.signalSent).toBe(true)
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(code)
    expect(result.liveAtPublicExit).toEqual([])
    expect(result.calls.filter(call => call.phase === 'update')).toHaveLength(0)
  })

  it.each([['SIGINT', 130], ['SIGTERM', 143]])('refuses APT after delayed privilege entry resumes following %s', async (interruptSignal, code) => {
    const result = await executeSetup('delayed-entry', {
      interruptSignal,
      interruptPhase: 'entry-waiting',
      recordOwnerLimits: true,
    })
    expect(result.harnessKilled).toBe(false)
    expect(result.signalSent).toBe(true)
    expect(result.status).toBe(code)

    const waiting = result.calls.filter(call => call.phase === 'entry-waiting')
    expect(waiting).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'entry-resumed')).toEqual([
      { phase: 'entry-resumed', pid: waiting[0].pid },
    ])
    expect(result.output).toContain('phase=update event=entry-ready')
    expect(result.output).toContain(`phase=update event=apt-end code=${code}`)
    expect(result.calls.filter(call => call.phase === 'owner-limit')).toHaveLength(0)
    expect(result.calls.filter(call => call.phase === 'update' || call.phase === 'install')).toHaveLength(0)
    expect(result.liveAtPublicExit).toEqual([])
  })

  it('refuses APT when the privileged start control channel is already closed', async () => {
    const result = await executeSetup('closed-control')
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(143)
    expect(result.calls.filter(call => call.phase === 'update' || call.phase === 'install')).toHaveLength(0)
    expect(result.liveAtPublicExit).toEqual([])
  })

  it.each(['fail-descendant', 'success-descendant'])('cleans ordinary %s leader exit before returning its original status', async (fault) => {
    const result = await executeSetup(fault)
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(fault === 'fail-descendant' ? 42 : 0)
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(fault === 'fail-descendant' ? 0 : 1)
    expect(result.survivingFixturePids).toEqual([])
  })

  for (const [markerFailure, faults] of Object.entries({
    closeOutput: ['fail-update', 'update', 'orphan-stall', 'fail-descendant'],
    throwingMarker: ['fail-update', 'hard-stall', 'orphan-stall', 'fail-descendant'],
    blockedOutput: ['fail-update', 'update', 'fail-descendant'],
  })) {
    it.each(faults)(`preserves %s status and cleanup with ${markerFailure}`, async (fault) => {
      const result = await executeSetup(fault, { [markerFailure]: true })
      if (markerFailure === 'blockedOutput')
        expect(result.calls.find(call => call.phase === 'blocked-output')?.full).toBe(true)
      expect(result.harnessKilled).toBe(false)
      expect(result.status).toBe(['fail-update', 'fail-descendant'].includes(fault) ? 42 : 124)
      expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
      expect(result.survivingFixturePids).toEqual([])
    })
  }

  it('preserves ordinary failure after startup outlasts the shortened timeout fixture budget', async () => {
    const result = await executeSetup('fail-descendant', { blockedOutput: true, aptStartupDelayMs: 200 })
    expect(result.calls.find(call => call.phase === 'blocked-output')?.full).toBe(true)
    expect(result.harnessKilled).toBe(false)
    expect(result.status).toBe(42)
    expect(result.calls.filter(call => call.phase === 'descendant')).toHaveLength(1)
    expect(result.calls.filter(call => call.phase === 'install')).toHaveLength(0)
    expect(result.survivingFixturePids).toEqual([])
    expect(result.liveAtPublicExit).toEqual([])
  })

  it('uses the same bounded installer in all native dependency callers with the same package set', () => {
    const steps = ['rust-check', 'backend', 'cli-qualification', 'backend-migration-qualification', 'node-checks']
      .map(name => workflow.jobs[name].steps.find(step => step.name === 'Install native test dependencies'))
    steps.push(storageWorkflow.jobs['storage-development'].steps.find(step => step.name === 'Install bounded native test dependencies'))
    for (const step of steps) {
      expect(step.run).toBe('node scripts/ci/install-native-ci-dependencies.mjs')
      expect(step['timeout-minutes']).toBe(10)
    }

    const android = workflow.jobs['android-direct'].steps.find(step => step.name === 'Prepare the native Android network toolchain')
    expect(android.run).toBe('node scripts/ci/prepare-network-tools.mjs android-direct')
    expect(workflow.jobs['android-direct'].steps.some(step => step.run?.includes('install-native-ci-dependencies'))).toBe(false)
    expect(workflow.jobs['android-direct']['timeout-minutes']).toBe(20)
  })
})
