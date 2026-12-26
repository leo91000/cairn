import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  rmSync,
  statfsSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { performance } from 'node:perf_hooks'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import {
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import { parse } from 'yaml'
import {
  classifyFdTarget,
  collectSnapshot,
  findActionNodeAncestor,
  MAX_RECORDED_PROCESS_COUNT,
  observe,
  OBSERVER_HARD_STOP_MS,
  parseProcStat,
  SAMPLE_OFFSETS_MS,
  startObservation,
} from '../android/android-action-observer.mjs'

const repositoryRoot = fileURLToPath(new URL('../..', import.meta.url))
const workflow = parse(readFileSync(new URL('../../.github/workflows/ci.yaml', import.meta.url), 'utf8'))
const pinnedEmulatorRunner = 'reactivecircus/android-emulator-runner@a421e43855164a8197daf9d8d40fe71c6996bb0d'

// Mirrors lib/script-parser.js at the pinned action commit (SHA-256 6d162ab4384c2ef9c261b5cc4dfb8947f69cab75b98fedb0ee34275619c170ff).
function parsePinnedActionScript(rawScript) {
  return rawScript.trim().split(/\r\n|\n|\r/).map(value => value.trim()).filter(value => !value.startsWith('#') && value.length > 0)
}

function runPinnedActionCommands(commands, environment) {
  for (const command of commands) {
    const result = spawnSync('sh', ['-c', command], {
      cwd: repositoryRoot,
      encoding: 'utf8',
      env: environment,
      timeout: 5000,
    })
    if (result.error)
      throw result.error
    if (result.status !== 0)
      return result.status
  }

  return 0
}

function readCallLog(filePath) {
  try {
    const value = readFileSync(filePath, 'utf8').trim()
    return value ? value.split('\n') : []
  }
  catch (error) {
    if (error.code === 'ENOENT')
      return []
    throw error
  }
}

function procStat(pid, comm, ppid, startTicks) {
  const fields = Array.from({ length: 20 }).fill('0')
  fields[0] = 'S'
  fields[1] = String(ppid)
  fields[19] = String(startTicks)
  return `${pid} (${comm}) ${fields.join(' ')}\n`
}

function createProcEntry(root, {
  pid,
  comm,
  ppid = 1,
  startTicks = pid,
  fds = [],
  executablePath,
}) {
  const processDirectory = path.join(root, String(pid))
  const fdDirectory = path.join(processDirectory, 'fd')
  mkdirSync(fdDirectory, { recursive: true })
  writeFileSync(path.join(processDirectory, 'stat'), procStat(pid, comm, ppid, startTicks))
  writeFileSync(path.join(processDirectory, 'comm'), `${comm}\n`)
  if (executablePath)
    symlinkSync(executablePath, path.join(processDirectory, 'exe'))
  for (const [fd, target] of fds) {
    symlinkSync(target, path.join(fdDirectory, String(fd)))
  }
}

function createSamplerAncestry(root, parentName, executablePath) {
  mkdirSync(path.join(root, 'self'))
  createProcEntry(root, {
    pid: process.pid,
    comm: 'node',
    ppid: 100,
    startTicks: 1234,
  })
  createProcEntry(root, {
    pid: 100,
    comm: 'bash',
    ppid: 101,
    startTicks: 2000,
  })
  createProcEntry(root, {
    pid: 101,
    comm: parentName,
    startTicks: 3000,
    executablePath,
  })
}

function readProcessStartTicks(pid) {
  const stat = readFileSync(`/proc/${pid}/stat`, 'utf8')
  return parseProcStat(stat).startTicks
}

function createSamplerDirectory() {
  const prefix = 'cairn-observer-spawn-'
  const sharedMemory = '/dev/shm'
  const tmpfsMagic = 0x01021994

  // The startup receipt is fsynced before spawn. Keep unrelated disk writeback
  // out of the launch time while exercising the real receipt and snapshot I/O.
  try {
    const filesystem = statfsSync(sharedMemory)
    const hasSpace = filesystem.bavail * filesystem.bsize >= 1024 * 1024 && filesystem.ffree >= 16
    if (filesystem.type === tmpfsMagic && hasSpace)
      return mkdtempSync(path.join(sharedMemory, prefix))
  }
  catch (error) {
    if (!['EACCES', 'EDQUOT', 'ENOENT', 'ENOSPC', 'ENOTDIR', 'EPERM', 'EROFS'].includes(error.code))
      throw error
  }

  return mkdtempSync(path.join(os.tmpdir(), prefix))
}

async function waitForObserverValue(readValue, timeoutMessage, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    try {
      const value = readValue()
      if (value !== undefined)
        return value
    }
    catch (error) {
      if (error.code !== 'ENOENT')
        throw error
    }

    await delay(10)
  }

  throw new Error(timeoutMessage)
}

function waitForFile(directory, name, timeoutMs) {
  return waitForObserverValue(() => {
    if (readdirSync(directory, { withFileTypes: true }).some(entry => entry.name === name))
      return path.join(directory, name)
  }, 'observer snapshot did not appear', timeoutMs)
}

function waitForObserverStatus(directory, expectedStatus, expectedSampleIndex, timeoutMs) {
  return waitForObserverValue(() => {
    const status = JSON.parse(readFileSync(path.join(directory, 'observer-status.json'), 'utf8'))
    if (status.status === expectedStatus && status.sampleIndex === expectedSampleIndex)
      return status
  }, 'observer status did not update', timeoutMs)
}

describe('android action closure observer', () => {
  it('projects only whitelisted process metadata and aggregate descriptor kinds', () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'cairn-observer-proc-'))
    const privateTarget = '/tmp/private-payload-path-987654321'
    try {
      mkdirSync(path.join(root, 'self'))
      createProcEntry(root, {
        pid: 200,
        comm: 'node',
        ppid: 100,
        startTicks: 7654321,
        fds: [
          [0, 'pipe:[10001]'],
          [1, 'socket:[10002]'],
          [2, 'anon_inode:[eventpoll]'],
          [3, '/dev/null'],
          [4, privateTarget],
        ],
      })
      createProcEntry(root, { pid: 201, comm: 'postgres', startTicks: 7654322 })
      createProcEntry(root, { pid: 202, comm: 'qemu-system-x86', startTicks: 7654323 })

      const snapshot = collectSnapshot({
        procRoot: root,
        actionNode: { pid: 200, startTicks: '7654321' },
        sampleIndex: 2,
        scheduledOffsetMs: 5000,
        elapsedMs: 5010,
      })
      const action = snapshot.processes.find(process => process.pid === 200)

      expect(snapshot.actionNode).toEqual({ pid: 200, startTicks: '7654321', status: 'present' })
      expect(snapshot.processes.map(process => process.comm)).toEqual(['node', 'qemu-system-x86'])
      expect(action).toMatchObject({
        pid: 200,
        ppid: 100,
        startTicks: '7654321',
        state: 'S',
        comm: 'node',
        fdTypes: {
          socket: 1,
          pipe: 1,
          anon_inode: 1,
          devnull: 1,
          other: 1,
        },
        stdio: { 0: 'pipe', 1: 'socket', 2: 'anon_inode' },
      })
      expect(JSON.stringify(snapshot)).not.toContain(privateTarget)
      expect(JSON.stringify(snapshot)).not.toContain('10001')
      expect(JSON.stringify(snapshot)).not.toContain('10002')
      expect(Object.keys(action).sort()).toEqual([
        'comm',
        'fdScan',
        'fdTypes',
        'pid',
        'ppid',
        'startTicks',
        'state',
        'stdio',
      ])
    }
    finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  it('parses command names containing parentheses and classifies only descriptor target kinds', () => {
    expect(parseProcStat(procStat(42, 'node (worker)', 7, 123456))).toMatchObject({
      pid: 42,
      comm: 'node (worker)',
      ppid: 7,
      startTicks: '123456',
      state: 'S',
    })
    expect(classifyFdTarget('socket:[2468]')).toBe('socket')
    expect(classifyFdTarget('pipe:[1357]')).toBe('pipe')
    expect(classifyFdTarget('anon_inode:[eventfd]')).toBe('anon_inode')
    expect(classifyFdTarget('/dev/null')).toBe('devnull')
    expect(classifyFdTarget('/private/path')).toBe('other')
  })

  it('selects the first Node ancestor above the sampler launcher', () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'cairn-observer-ancestor-'))
    try {
      createSamplerAncestry(root, 'node')

      expect(findActionNodeAncestor(root)).toEqual({ pid: 101, startTicks: '3000' })
    }
    finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  it('selects Node 24 MainThread ancestors and rejects unrelated MainThread processes', () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'cairn-observer-node24-'))
    const nodeExecutable = path.join(root, 'node')
    const pythonExecutable = path.join(root, 'python3')
    try {
      writeFileSync(nodeExecutable, '')
      writeFileSync(pythonExecutable, '')
      createSamplerAncestry(root, 'MainThread', nodeExecutable)
      createProcEntry(root, {
        pid: 102,
        comm: 'MainThread',
        ppid: 1,
        startTicks: 4000,
        executablePath: pythonExecutable,
      })

      expect(findActionNodeAncestor(root)).toEqual({ pid: 101, startTicks: '3000' })
      const snapshot = collectSnapshot({
        procRoot: root,
        actionNode: { pid: 101, startTicks: '3000' },
        sampleIndex: 0,
        scheduledOffsetMs: 0,
        elapsedMs: 0,
      })
      expect(snapshot.processes.map(process => [process.pid, process.comm])).toEqual([
        [101, 'MainThread'],
        [100, 'bash'],
      ])
      expect(JSON.stringify(snapshot)).not.toContain(nodeExecutable)
      expect(JSON.stringify(snapshot)).not.toContain(pythonExecutable)
    }
    finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  it('records an unavailable startup status when no action ancestor is available', () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'cairn-observer-start-status-'))
    const outputDirectory = path.join(root, 'snapshots')
    try {
      expect(startObservation({ outputDirectory, actionNode: null })).toBeNull()

      const status = JSON.parse(readFileSync(path.join(outputDirectory, 'observer-status.json'), 'utf8'))
      expect(status).toEqual({ schema: 1, status: 'ancestor-not-found' })
      expect(statSync(path.join(outputDirectory, 'observer-status.json')).mode & 0o777).toBe(0o600)
      expect(JSON.stringify(status)).not.toMatch(/(?:argv|env|path|command|secret)/i)
    }
    finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  it('marks a reused action PID by its changed start ticks', () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'cairn-observer-reused-pid-'))
    try {
      mkdirSync(path.join(root, 'self'))
      createProcEntry(root, {
        pid: 303,
        comm: 'node',
        ppid: 100,
        startTicks: 5678,
      })

      const snapshot = collectSnapshot({
        procRoot: root,
        actionNode: { pid: 303, startTicks: '1234' },
        sampleIndex: 0,
        scheduledOffsetMs: 0,
        elapsedMs: 0,
      })

      expect(snapshot.actionNode.status).toBe('reused')
      expect(snapshot.processes.find(process => process.pid === 303)).toMatchObject({
        pid: 303,
        startTicks: '5678',
        comm: 'node',
      })
    }
    finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  it('bounds process output and sampling to the 120-second window', () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'cairn-observer-bound-'))
    try {
      mkdirSync(path.join(root, 'self'))
      const count = MAX_RECORDED_PROCESS_COUNT + 3
      for (let index = 1; index <= count; index += 1) {
        createProcEntry(root, { pid: 1000 + index, comm: 'node', startTicks: index })
      }

      const snapshot = collectSnapshot({
        procRoot: root,
        actionNode: { pid: 1001, startTicks: '1' },
        sampleIndex: 0,
        scheduledOffsetMs: 0,
        elapsedMs: 0,
      })

      expect(snapshot.processes).toHaveLength(MAX_RECORDED_PROCESS_COUNT)
      expect(snapshot.processScan).toBe('limit-reached')
      expect(SAMPLE_OFFSETS_MS).toEqual([0, 1000, 5000, 15000, 30000, 60000, 120000])
      expect(SAMPLE_OFFSETS_MS.at(-1)).toBe(OBSERVER_HARD_STOP_MS)
    }
    finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  it('skips sampling when the observer wakes past the hard stop, even before rounding', async () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'cairn-observer-late-'))
    const clock = vi.spyOn(performance, 'now').mockReturnValue(0)
    try {
      const sampling = observe({ pid: process.pid, startTicks: '0' }, root, [])
      clock.mockReturnValue(OBSERVER_HARD_STOP_MS + 0.1)
      await sampling
      expect(readdirSync(root)).toEqual([])
    }
    finally {
      clock.mockRestore()
      rmSync(root, { recursive: true, force: true })
    }
  })

  it('spawns a detached sampler promptly and stops it after its owned target disappears', async () => {
    const root = createSamplerDirectory()
    const outputDirectory = path.join(root, 'snapshots')
    const target = spawn(process.execPath, ['-e', 'process.title = "node"; setInterval(() => {}, 1000); process.send("ready")'], { stdio: ['ignore', 'ignore', 'ignore', 'ipc'] })
    let observer

    try {
      const [ready] = await once(target, 'message', { signal: AbortSignal.timeout(3000) })
      expect(ready).toBe('ready')
      target.disconnect()

      const targetStartTicks = readProcessStartTicks(target.pid)
      const startedAt = performance.now()
      observer = startObservation({
        outputDirectory,
        actionNode: { pid: target.pid, startTicks: targetStartTicks },
      })

      const observerExit = once(observer, 'exit')
      expect(observer.pid).toBeTruthy()
      expect(performance.now() - startedAt).toBeLessThan(500)
      expect(['0', '1', '2'].map(fd => classifyFdTarget(readlinkSync(`/proc/${observer.pid}/fd/${fd}`))))
        .toEqual(['devnull', 'devnull', 'devnull'])

      const firstSnapshotPath = await waitForFile(outputDirectory, 'sample-000.json')
      const snapshot = JSON.parse(readFileSync(firstSnapshotPath, 'utf8'))
      const status = await waitForObserverStatus(outputDirectory, 'first-sample-written', 0)
      expect(snapshot.actionNode).toEqual({
        pid: target.pid,
        startTicks: targetStartTicks,
        status: 'present',
      })
      expect(snapshot.processes.some(process => process.pid === target.pid && process.comm === 'node')).toBe(true)
      expect(status).toEqual({ schema: 1, status: 'first-sample-written', sampleIndex: 0 })
      expect(statSync(firstSnapshotPath).mode & 0o777).toBe(0o600)

      // Stop between scheduled samples. The observer can only see the exit
      // on a subsequent sample, which may be several seconds later.
      await waitForFile(outputDirectory, 'sample-001.json')
      const targetExit = once(target, 'exit', { signal: AbortSignal.timeout(3000) })
      target.kill('SIGTERM')
      await targetExit
      await Promise.race([
        observerExit,
        delay(SAMPLE_OFFSETS_MS[3] + 2500, undefined, { ref: false }).then(() => {
          throw new Error('observer did not stop')
        }),
      ])
      expect(observer.exitCode).toBe(0)
      const files = readdirSync(outputDirectory).filter(name => /^sample-\d{3}\.json$/.test(name)).sort()
      const finalSnapshot = JSON.parse(readFileSync(path.join(outputDirectory, files.at(-1)), 'utf8'))
      expect(finalSnapshot.actionNode.status).toBe('absent')
    }
    finally {
      target.kill('SIGKILL')
      observer?.kill('SIGTERM')
      rmSync(root, { recursive: true, force: true })
    }
  }, 25000)

  it.each([0, 7, 23])('preserves Python exit code %s through the pinned parser and per-command sh caller', (pythonExitCode) => {
    const step = workflow.jobs['android-direct'].steps.find(candidate => candidate.name === 'Observe native responses, network restart and revocation')
    const script = step.with.script
    const temporaryDirectory = mkdtempSync(path.join(os.tmpdir(), 'cairn-observer-wrapper-'))
    const binDirectory = path.join(temporaryDirectory, 'bin')
    mkdirSync(binDirectory)

    try {
      const fakePython = path.join(binDirectory, 'python3')
      const fakeNode = path.join(binDirectory, 'node')
      const callLog = path.join(temporaryDirectory, 'calls.log')
      writeFileSync(fakePython, '#!/bin/sh\nprintf "python:%s\\n" "$ANDROID_SCENARIO" >> "$WRAPPER_CALL_LOG"\nexit "$FAKE_PYTHON_EXIT"\n')
      writeFileSync(fakeNode, '#!/bin/sh\ncase "$*" in\n  *android-action-observer.mjs*) printf "observer\\n" >> "$WRAPPER_CALL_LOG"; exit "$FAKE_OBSERVER_EXIT" ;;\n  *action-runner-sentinel*) printf "sentinel\\n" >> "$WRAPPER_CALL_LOG"; exit 0 ;;\n  *) printf "unexpected-node\\n" >> "$WRAPPER_CALL_LOG"; exit 0 ;;\nesac\n')
      chmodSync(fakePython, 0o700)
      chmodSync(fakeNode, 0o700)

      const commands = parsePinnedActionScript(script)
      const status = runPinnedActionCommands([...commands, 'node action-runner-sentinel'], {
        ...process.env,
        ANDROID_SCENARIO: 'same-lan',
        FAKE_OBSERVER_EXIT: '91',
        FAKE_PYTHON_EXIT: String(pythonExitCode),
        PATH: `${binDirectory}:/usr/bin:/bin`,
        WRAPPER_CALL_LOG: callLog,
      })
      const calls = readCallLog(callLog)

      expect(step.uses).toBe(pinnedEmulatorRunner)
      expect(commands).toHaveLength(1)
      expect(status).toBe(pythonExitCode)
      expect(calls).toEqual(pythonExitCode === 0
        ? ['python:same-lan', 'observer', 'sentinel']
        : ['python:same-lan', 'observer'])
    }
    finally {
      rmSync(temporaryDirectory, { recursive: true, force: true })
    }
  })
})
