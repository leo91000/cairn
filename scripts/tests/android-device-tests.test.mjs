import { spawnSync } from 'node:child_process'
import { EventEmitter } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { PassThrough } from 'node:stream'
import { fileURLToPath } from 'node:url'
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import {
  downloadArtifact,
  instrument,
  junitXml,
  parseArguments,
  parseInstrumentation,
  planShards,
  progressPrinter,
  waitForArtifact,
} from '../android/android-device-tests.mjs'

function output(text, step = 1000) {
  return text.trim().split('\n').map((line, index) => ({ text: line, time: index * step }))
}

function status(test, code, extra = '') {
  return `
INSTRUMENTATION_STATUS: class=build.cairn.app.ui.FooTest
INSTRUMENTATION_STATUS: current=1
INSTRUMENTATION_STATUS: id=AndroidJUnitRunner
INSTRUMENTATION_STATUS: numtests=2${extra}
INSTRUMENTATION_STATUS: stream=
INSTRUMENTATION_STATUS: test=${test}
INSTRUMENTATION_STATUS_CODE: ${code}`
}

describe('instrumentation output', () => {
  it('times passing tests and accepts a successful run', () => {
    const report = parseInstrumentation(output(`
${status('first', 1)}
${status('first', 0)}
${status('second', 1)}
${status('second', 0)}
INSTRUMENTATION_RESULT: stream=

Time: 4.2

OK (2 tests)


INSTRUMENTATION_CODE: -1`))
    expect(report.ok).toBe(true)
    expect(report.tests.map(test => [test.name, test.status, test.seconds])).toEqual([['first', 'passed', 8], ['second', 'passed', 8]])
  })

  it('keeps multi-line stack traces of failed tests', () => {
    const report = parseInstrumentation(output(`
${status('first', 1)}
${status('first', -2, `
INSTRUMENTATION_STATUS: stack=java.lang.AssertionError: expected the header
${'\t'}at build.cairn.app.ui.FooTest.first(FooTest.kt:12)`)}
${status('second', 1)}
${status('second', -3)}
INSTRUMENTATION_RESULT: stream=
FAILURES!!!
INSTRUMENTATION_CODE: -1`))
    expect(report.ok).toBe(false)
    expect(report.tests[0]).toMatchObject({ status: 'failure', stack: 'java.lang.AssertionError: expected the header\n\tat build.cairn.app.ui.FooTest.first(FooTest.kt:12)' })
    expect(report.tests[1].status).toBe('skipped')
    expect(report.problems).toEqual(['build.cairn.app.ui.FooTest#first failed'])
  })

  it('reports the test running when the app process crashes', () => {
    const report = parseInstrumentation(output(`
${status('first', 1)}
INSTRUMENTATION_RESULT: shortMsg=Process crashed.
INSTRUMENTATION_CODE: 0`))
    expect(report.ok).toBe(false)
    expect(report.tests).toEqual([expect.objectContaining({ name: 'first', status: 'error', stack: 'Process crashed.' })])
    expect(report.problems).toContain('Instrumentation exited with code 0')
  })

  it('fails output that stops early or skips announced tests', () => {
    expect(parseInstrumentation(output(status('first', 1))).problems).toContain('Instrumentation output ended early')
    const report = parseInstrumentation(output(`
${status('first', 1)}
${status('first', 0)}
INSTRUMENTATION_CODE: -1`))
    expect(report.problems).toEqual(['1 of 2 tests did not report'])
  })

  it('includes unannounced selected tests in the shard failure even after a successful run', () => {
    const lines = output(`
${status('first', 1)}
${status('first', 0)}
${status('second', 1)}
${status('second', 0)}
INSTRUMENTATION_CODE: -1`)
    const selected = ['first', 'second', 'third'].map(name => `build.cairn.app.ui.FooTest#${name}`)
    const report = parseInstrumentation(lines, selected)
    expect(report.ok).toBe(false)
    expect(report.problems).toEqual(['Not run: build.cairn.app.ui.FooTest#third'])
  })

  it('fails when the runner cannot start', () => {
    const report = parseInstrumentation(output(`
INSTRUMENTATION_FAILED: build.cairn.app.test/androidx.test.runner.AndroidJUnitRunner
INSTRUMENTATION_CODE: 1`))
    expect(report.ok).toBe(false)
  })
})

describe('live progress', () => {
  it('prints each test as it ends with its duration and position', () => {
    const log = vi.fn()
    const print = progressPrinter(2, log)
    for (const line of output(`
${status('first', 1)}
${status('first', 0)}
${status('second', 1)}
${status('second', -2, `
INSTRUMENTATION_STATUS: stack=java.lang.AssertionError: test=ignored
${'\t'}at build.cairn.app.ui.FooTest.second(FooTest.kt:20)`)}`))
      print(line)
    expect(log.mock.calls).toEqual([
      ['[1/2] passed     8.0s  FooTest#first'],
      ['[2/2] failure   10.0s  FooTest#second'],
    ])
  })
})

function fakeAdb() {
  const child = new EventEmitter()
  child.stdout = new PassThrough()
  child.kill = vi.fn(() => {
    child.stdout.end()
    child.stdout.once('close', () => child.emit('close'))
  })
  return child
}

describe('stalled instrumentation', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('stops a run whose test prints nothing for too long and reports the test', async () => {
    const child = fakeAdb()
    const running = instrument(['-e', 'class', 'x'], undefined, { stallMs: 1000, start: () => child, now: () => 0 })
    child.stdout.write(`${status('first', 1).trim()}\n`)
    await vi.advanceTimersByTimeAsync(999)
    expect(child.kill).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    expect(child.kill).toHaveBeenCalledOnce()
    const report = parseInstrumentation(await running)
    expect(report.ok).toBe(false)
    expect(report.tests).toEqual([expect.objectContaining({ name: 'first', status: 'error', stack: 'No test output for 1s; stopped the run' })])
  })

  it('stops watching once the run reports its final code', async () => {
    const child = fakeAdb()
    const running = instrument([], undefined, { stallMs: 1000, start: () => child })
    child.stdout.write('INSTRUMENTATION_CODE: -1\n')
    await vi.advanceTimersByTimeAsync(5000)
    expect(child.kill).not.toHaveBeenCalled()
    child.stdout.end()
    child.emit('close')
    expect(parseInstrumentation(await running).problems).toEqual([])
  })

  it('kills an adb client that ignores the first stop', async () => {
    const child = fakeAdb()
    child.kill = vi.fn((signal) => {
      if (signal !== 'SIGKILL')
        return
      child.stdout.end()
      child.stdout.once('close', () => child.emit('close'))
    })
    const running = instrument([], undefined, { stallMs: 1000, killGraceMs: 500, start: () => child })
    await vi.advanceTimersByTimeAsync(1000)
    expect(child.kill.mock.calls).toEqual([[]])
    child.stdout.write('late output from the stopped client\n')
    await vi.advanceTimersByTimeAsync(500)
    expect(child.kill.mock.calls).toEqual([[], ['SIGKILL']])
    const lines = await running
    expect(lines.filter(line => line.text.startsWith('INSTRUMENTATION_FAILED'))).toHaveLength(1)
    expect(lines.at(-1).text).toBe('late output from the stopped client')
  })

  it('keeps a run alive while tests keep reporting', async () => {
    const child = fakeAdb()
    const running = instrument([], undefined, { stallMs: 1000, start: () => child })
    for (let index = 0; index < 5; index++) {
      child.stdout.write('INSTRUMENTATION_STATUS: test=first\n')
      await vi.advanceTimersByTimeAsync(900)
    }

    expect(child.kill).not.toHaveBeenCalled()
    child.stdout.end()
    child.emit('close')
    expect(await running).toHaveLength(5)
  })
})

describe('shard planning', () => {
  const tests = ['A#slow', 'A#fast', 'B#medium', 'B#new', 'C#tiny']
  const timings = {
    'A#slow': 40,
    'A#fast': 2,
    'B#medium': 20,
    'C#tiny': 1,
  }

  it('runs every test exactly once, whatever the shard count', () => {
    for (const count of [1, 2, 3, 7]) {
      const shards = planShards(tests, count, timings)
      expect(shards).toHaveLength(count)
      expect(shards.flat().sort()).toEqual([...tests].sort())
    }
  })

  it('balances by recorded duration and weighs unknown tests as the median', () => {
    expect(planShards(tests, 2, timings)).toEqual([['A#fast', 'A#slow'], ['B#medium', 'B#new', 'C#tiny']])
  })

  it('gives every shard the same plan for the same input order or timings', () => {
    expect(planShards([...tests].reverse(), 3, timings)).toEqual(planShards(tests, 3, timings))
    expect(planShards(tests, 3)).toEqual(planShards([...tests].reverse(), 3))
  })
})

describe('reports and options', () => {
  it('counts and explains the failure when no shard results were saved', () => {
    const directory = mkdtempSync(path.join(os.tmpdir(), 'cairn-empty-device-report-'))
    try {
      const script = fileURLToPath(new URL('../android/android-device-tests.mjs', import.meta.url))
      const result = spawnSync(process.execPath, [script, 'report', directory], { encoding: 'utf8', env: {} })
      expect(result.status).toBe(1)
      expect(result.stdout).toContain('0 tests in 0 shard(s), 0 passed, 1 problem(s).')
      expect(result.stdout).toContain('- No shard results found')
    }
    finally {
      rmSync(directory, { recursive: true, force: true })
    }
  })

  it('writes escaped JUnit XML that CI tools can read', () => {
    const xml = junitXml([
      {
        className: 'A',
        name: 'ok',
        status: 'passed',
        seconds: 1.25,
      },
      {
        className: 'A',
        name: 'broken',
        status: 'failure',
        seconds: 2,
        stack: 'Expected <a> & "b"\n\tat A',
      },
    ], 'shard')
    expect(xml).toContain('<testsuite name="shard" tests="2" failures="1" errors="0" skipped="0" time="3.250">')
    expect(xml).toContain('<failure message="Expected &lt;a&gt; &amp; &quot;b&quot;">Expected &lt;a&gt; &amp; &quot;b&quot;\n\tat A</failure>')
  })

  it('parses shard, filter and capture options', () => {
    expect(parseArguments(['--shard', '2/3', '--not-class', 'A,B', '--require', 'x/a.png', '--test-apk', 't.apk', 'dir'])).toEqual({
      shard: { index: 2, count: 3 },
      notClass: ['A', 'B'],
      notAnnotation: [],
      require: ['x/a.png'],
      testApk: 't.apk',
      positional: ['dir'],
    })
    for (const shard of ['0/3', '4/3', 'two'])
      expect(() => parseArguments(['--shard', shard])).toThrow('--shard')
    expect(() => parseArguments(['--shards', '2'])).toThrow('Unknown option')
  })
})

describe('waiting for the build artifact', () => {
  const run = {
    repository: 'leo91000/cairn',
    runId: '7',
    attempt: '1',
    artifact: 'cairn-android-debug',
    job: 'build',
  }

  function github({ artifactAfter = Infinity, build = 'in_progress', conclusion = null }) {
    let artifactQueries = 0
    return async (args) => {
      if (args[1].includes('/artifacts?')) {
        artifactQueries++
        return JSON.stringify({ artifacts: artifactQueries >= artifactAfter ? [{ name: run.artifact, expired: false }] : [] })
      }

      return JSON.stringify({ jobs: [{ name: 'build', status: build, conclusion }] })
    }
  }

  it('keeps polling while the build job runs', async () => {
    let sleeps = 0
    const sleep = async () => {
      sleeps++
    }

    await waitForArtifact(run, { gh: github({ artifactAfter: 3 }), sleep })
    expect(sleeps).toBe(2)
  })

  it('accepts an upload that lands as the build job completes', async () => {
    await expect(waitForArtifact(run, { gh: github({ artifactAfter: 2, build: 'completed', conclusion: 'success' }), sleep: async () => {} })).resolves.toBeUndefined()
  })

  it('stops as soon as the build job ends without the artifact', async () => {
    await expect(waitForArtifact(run, { gh: github({ build: 'completed', conclusion: 'failure' }), sleep: async () => {} })).rejects.toThrow('The build job finished (failure)')
  })

  it('gives up at the deadline', async () => {
    let time = 0
    await expect(waitForArtifact(run, {
      gh: github({}),
      now: () => time,
      sleep: async (ms) => { time += ms },
      timeoutMs: 7500,
    })).rejects.toThrow('Timed out')
    expect(time).toBe(7500)
  })

  const visible = JSON.stringify({ artifacts: [{ name: run.artifact, expired: false }] })
  const missing = { code: 1, stderr: 'no valid artifacts found to download\n' }

  it('retries the same download when the listing lags behind the filtered API', async () => {
    const gh = vi.fn().mockResolvedValueOnce(visible).mockRejectedValueOnce(missing).mockResolvedValueOnce('')
    const sleep = vi.fn()
    await downloadArtifact(run, 'apks', { gh, sleep })

    const args = ['run', 'download', '7', '--repo', run.repository, '--name', run.artifact, '--dir', 'apks']
    expect(gh.mock.calls).toEqual([
      [['api', 'repos/leo91000/cairn/actions/runs/7/artifacts?name=cairn-android-debug'], 300000],
      [args, 300000],
      [args, 300000],
    ])
    expect(sleep.mock.calls).toEqual([[5000]])
  })

  it('surfaces the download error after three retries', async () => {
    const gh = vi.fn().mockResolvedValueOnce(visible).mockRejectedValue(missing)
    const sleep = vi.fn()
    await expect(downloadArtifact(run, 'apks', { gh, sleep })).rejects.toBe(missing)
    expect(gh).toHaveBeenCalledTimes(5)
    expect(sleep).toHaveBeenCalledTimes(3)
  })

  it.each([
    { code: 1, stderr: 'HTTP 403' },
    { code: 2, stderr: missing.stderr },
    { code: 'ENOENT' },
  ])('propagates other download errors immediately ($code)', async (error) => {
    const gh = vi.fn().mockResolvedValueOnce(visible).mockRejectedValue(error)
    const sleep = vi.fn()
    await expect(downloadArtifact(run, 'apks', { gh, sleep })).rejects.toBe(error)
    expect(gh).toHaveBeenCalledTimes(2)
    expect(sleep).not.toHaveBeenCalled()
  })

  it('charges discovery and downloads to the same deadline', async () => {
    let time = 0
    const gh = vi.fn().mockImplementationOnce(() => {
      time += 6000
      return visible
    }).mockRejectedValue(missing)
    const sleep = vi.fn()
    await expect(downloadArtifact(run, 'apks', {
      gh,
      sleep,
      now: () => time,
      timeoutMs: 10000,
    })).rejects.toBe(missing)
    expect(gh.mock.calls.map(([, timeout]) => timeout)).toEqual([10000, 4000])
    expect(sleep).not.toHaveBeenCalled()
  })
})
