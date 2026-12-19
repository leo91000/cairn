import {
  linkSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, it } from 'vitest'
import { closeNetworkFixture, networkPhaseDiagnostics } from '../ci/network-phase-diagnostics.mjs'

it('keeps the last entered operation through lifecycle and cleanup events', () => {
  const directory = mkdtempSync(join(tmpdir(), 'cairn-network-phases-'))
  try {
    const output = join(directory, 'scenario.json')
    const phases = networkPhaseDiagnostics(output)
    phases.enter('browser-page')
    // A reader holding the previous inode must never see it truncated or rewritten.
    const previous = join(directory, 'previous.json')
    linkSync(join(directory, 'scenario.phases.json'), previous)
    phases.event('page-closed')
    phases.cleanup('capture-transport')
    const report = JSON.parse(readFileSync(join(directory, 'scenario.phases.json'), 'utf8'))
    expect(JSON.parse(readFileSync(previous, 'utf8')).entered).toHaveLength(1)
    expect(report).toMatchObject({ testPhase: 'browser-page', cleanupPhase: 'capture-transport' })
    expect(report.entered).toMatchObject([{ phase: 'browser-page' }, { event: 'page-closed' }, { phase: 'capture-transport' }])
  }
  finally {
    rmSync(directory, { recursive: true, force: true })
  }
})

it('bounds retained phases and refuses arbitrary diagnostic content', () => {
  const directory = mkdtempSync(join(tmpdir(), 'cairn-network-phases-'))
  try {
    const output = join(directory, 'scenario')
    const phases = networkPhaseDiagnostics(output)
    for (let value = 0; value < 200; value++)
      phases.enter('rust-read')
    expect(() => phases.enter('private-cookie-and-payload')).toThrow('Unknown network qualification phase')
    expect(() => phases.cleanup('private-cookie-and-payload')).toThrow('Unknown network qualification phase')
    expect(() => phases.event('private-cookie-and-payload')).toThrow('Unknown network qualification lifecycle event')
    const encoded = readFileSync(`${output}.phases.json`, 'utf8')
    const report = JSON.parse(encoded)
    expect(report.entered).toHaveLength(128)
    expect(encoded).not.toContain('private')
    expect(report.entered.every(item => Number.isFinite(item.elapsedMs))).toBe(true)
  }
  finally {
    rmSync(directory, { recursive: true, force: true })
  }
})

it('defers lifecycle write failures until resource cleanup can report them', () => {
  const directory = mkdtempSync(join(tmpdir(), 'cairn-network-phases-'))
  try {
    const phases = networkPhaseDiagnostics(join(directory, 'scenario.json'))
    phases.enter('browser-page')
    rmSync(directory, { recursive: true })
    expect(() => phases.event('page-closed')).not.toThrow()
    expect(() => phases.finish()).toThrow('Network lifecycle journal persistence failed')
  }
  finally {
    rmSync(directory, { recursive: true, force: true })
  }
})

it('retains the qualification case and attempts the report even if closing Chromium fails', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'cairn-network-phases-'))
  try {
    const phases = networkPhaseDiagnostics(join(directory, 'qualification.json'))
    phases.enter('rust-response-starvation')
    const calls = []
    const cleanup = closeNetworkFixture(phases, {
      stopClients: async () => { calls.push('clients') },
      browser: {
        close: async () => {
          calls.push('browser')
          throw new Error('browser failed')
        },
      },
      fixture: { close: async () => { calls.push('fixture') } },
      writeReport: async () => { calls.push('report') },
    })
    await expect(cleanup).rejects.toThrow('Network qualification cleanup failed')
    expect(calls).toEqual(['clients', 'browser', 'fixture', 'report'])
    const report = JSON.parse(readFileSync(join(directory, 'qualification.phases.json'), 'utf8'))
    expect(report.testPhase).toBe('rust-response-starvation')
    expect(report.entered.map(entry => entry.phase)).toEqual([
      'rust-response-starvation',
      'stop-clients',
      'browser-close',
      'fixture-close',
      'report-write',
      'complete',
    ])
  }
  finally {
    rmSync(directory, { recursive: true, force: true })
  }
})

it('preserves the original assertion alongside a deferred lifecycle journal failure', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'cairn-network-phases-'))
  try {
    const journal = join(directory, 'journal')
    mkdirSync(journal)
    const phases = networkPhaseDiagnostics(join(journal, 'qualification.json'))
    phases.enter('rust-request-recoverable')
    rmSync(journal, { recursive: true })
    phases.event('rust-closed')
    mkdirSync(journal)

    const testFailure = new Error('expected direct delivery')
    const cleanup = closeNetworkFixture(phases, {
      testFailure,
      stopClients: async () => {},
      fixture: { close: async () => {} },
      writeReport: async () => {},
    })
    await expect(cleanup).rejects.toMatchObject({
      errors: [testFailure, { message: 'Network lifecycle journal persistence failed' }],
    })
  }
  finally {
    rmSync(directory, { recursive: true, force: true })
  }
})
