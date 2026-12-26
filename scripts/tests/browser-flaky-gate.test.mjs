import { spawnSync } from 'node:child_process'
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { createRequire } from 'node:module'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { parse } from 'yaml'

const require = createRequire(import.meta.url)
const playwright = require.resolve('@playwright/test')
const cli = require.resolve('@playwright/test/cli')
const flakeReporter = fileURLToPath(new URL('../ci/playwright-flake-reporter.mjs', import.meta.url))
const workflow = parse(readFileSync(new URL('../../.github/workflows/ci.yaml', import.meta.url), 'utf8'))
const shard = workflow.jobs.browser.steps.find(step => step.run?.includes('pnpm test:e2e'))
const evidenceUpload = workflow.jobs.browser.steps.find(step => step.with?.name === `browser-evidence-\${{ matrix.group }}`)
const playwrightConfigSource = readFileSync(new URL('../../playwright.config.ts', import.meta.url), 'utf8')

// Each case starts real Playwright workers alongside the parallel quality suite.
const cliTimeout = 30000
const ansiEscape = '\x1B'

function executeShard(script, mode) {
  const directory = mkdtempSync(path.join(os.tmpdir(), 'cairn-browser-gate-'))
  try {
    const bin = path.join(directory, 'bin')
    const home = path.join(directory, 'home')
    const jsonReport = path.join(directory, 'playwright-report.json')
    const flakyReport = path.join(directory, 'test-results', 'flaky-tests.json')
    const stepSummary = path.join(directory, 'step-summary.md')
    mkdirSync(bin)
    mkdirSync(home)
    const config = path.join(directory, 'playwright.config.cjs')
    writeFileSync(config, `module.exports = ${JSON.stringify({
      testDir: directory,
      testMatch: 'case.spec.cjs',
      outputDir: path.join(directory, 'results'),
      reporter: [
        ['json', { outputFile: jsonReport }],
        [flakeReporter, { outputFile: flakyReport }],
      ],
      retries: 1,
      projects: [{ name: 'gate' }],
    })}`)
    const assertion = mode === 'pass'
      ? 'expect(testInfo.retry).toBe(0)'
      : mode === 'flaky'
        ? 'expect(testInfo.retry).toBe(1)'
        : 'expect(testInfo.retry).toBe(99)'
    writeFileSync(path.join(directory, 'case.spec.cjs'), `
const { test, expect } = require(${JSON.stringify(playwright)})
test('controlled qualification case', async ({}, testInfo) => {
  ${assertion}
})
`)
    // Run the real YAML shell step and pinned CLI, with no browser or application.
    writeFileSync(path.join(bin, 'pnpm'), `#!${process.execPath}
const { spawnSync } = require('node:child_process')
if (process.argv[2] !== 'test:e2e') process.exit(99)
const result = spawnSync(process.execPath, [${JSON.stringify(cli)}, 'test', '--config', ${JSON.stringify(config)}, ...process.argv.slice(3)], { stdio: 'inherit' })
process.exit(result.status ?? 1)
`, { mode: 0o700 })
    const result = spawnSync('/bin/bash', ['--noprofile', '--norc', '-e', '-o', 'pipefail', '-c', script], {
      cwd: directory,
      encoding: 'utf8',
      timeout: cliTimeout,
      env: {
        PATH: `${bin}${path.delimiter}${process.env.PATH}`,
        HOME: home,
        XDG_CONFIG_HOME: path.join(home, '.config'),
        XDG_CACHE_HOME: path.join(home, '.cache'),
        CI: 'true',
        GITHUB_ACTIONS: 'true',
        GITHUB_STEP_SUMMARY: stepSummary,
        FORCE_COLOR: '0',
        BROWSER_GROUP: 'journeys-1',
        BROWSER_PROJECTS: 'gate',
        BROWSER_WORKERS: '1',
        BROWSER_SHARD: '',
      },
    })
    expect(result.error).toBeUndefined()
    return {
      status: result.status,
      stdout: result.stdout,
      report: JSON.parse(readFileSync(jsonReport, 'utf8')),
      flakyReport: existsSync(flakyReport) ? JSON.parse(readFileSync(flakyReport, 'utf8')) : null,
      stepSummary: existsSync(stepSummary) ? readFileSync(stepSummary, 'utf8') : '',
    }
  }
  finally {
    rmSync(directory, { recursive: true, force: true })
  }
}

describe('browser qualification exit status and flake reporting', () => {
  it('wires the flake reporter, group env and evidence upload without --fail-on-flaky-tests', () => {
    expect(shard.run).not.toContain('--fail-on-flaky-tests')
    expect(shard.env.BROWSER_GROUP).toBe(`\${{ matrix.group }}`)
    expect(evidenceUpload).toBeDefined()
    expect(evidenceUpload.if).toBe('always()')
    expect(evidenceUpload.with.path).toContain('test-results/')
    expect(playwrightConfigSource).toContain('./scripts/ci/playwright-flake-reporter.mjs')
  })

  it('reports a retry-recovered flake cleanly without ANSI codes or blocking the shard', () => {
    const result = executeShard(shard.run, 'flaky')
    expect(result.report.stats).toMatchObject({ expected: 0, unexpected: 0, flaky: 1 })
    expect(result.status).toBe(0)
    expect(result.stdout).toContain('::warning title=Flaky browser test,file=case.spec.cjs,line=3::[gate] controlled qualification case passed on retry 1 (Error: expect(received).toBe(expected)')
    expect(result.stdout).not.toContain(ansiEscape)
    expect(result.flakyReport).toMatchObject({
      count: 1,
      tests: [expect.objectContaining({
        project: 'gate',
        file: 'case.spec.cjs',
        title: 'controlled qualification case',
        retry: 1,
      })],
    })
    expect(result.flakyReport.tests[0].firstError).toContain('expect(received).toBe(expected)')
    expect(result.flakyReport.tests[0].firstError).not.toContain(ansiEscape)
    expect(result.stepSummary).toContain('### Flaky browser tests (journeys-1)')
    expect(result.stepSummary).toContain('| gate | case.spec.cjs | controlled qualification case | 1 | Error: expect(received).toBe(expected)')
    expect(result.stepSummary).not.toContain(ansiEscape)
  }, cliTimeout + 5000)

  it('fails the shard when a test still fails after its retry', () => {
    const result = executeShard(shard.run, 'fail')
    expect(result.report.stats).toMatchObject({ expected: 0, unexpected: 1, flaky: 0 })
    expect(result.status).toBe(1)
    expect(result.flakyReport).toBeNull()
  }, cliTimeout + 5000)

  it('accepts a case that passes on its first attempt with no flake warning', () => {
    const result = executeShard(shard.run, 'pass')
    expect(result.report.stats).toMatchObject({ expected: 1, unexpected: 0, flaky: 0 })
    expect(result.status).toBe(0)
    expect(result.stdout).not.toContain('::warning')
    expect(result.flakyReport).toBeNull()
    expect(result.stepSummary).toBe('')
  }, cliTimeout + 5000)
})
