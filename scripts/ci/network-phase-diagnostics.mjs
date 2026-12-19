import { randomUUID } from 'node:crypto'
import { renameSync, rmSync, writeFileSync } from 'node:fs'

const phases = new Set([
  'fixture-start',
  'beacon-start',
  'browser-launch',
  'browser-page',
  'capture-transport',
  'route-setup',
  'beacon-health',
  'beacon-stun',
  'page-navigate',
  'login-email',
  'login-code',
  'login-submit',
  'claim-open',
  'installation-start',
  'installation-bootstrap',
  'route-bootstrap',
  'account-session',
  'conversation-open',
  'message-fill',
  'route-promote',
  'message-send',
  'message-delivery',
  'message-heading',
  'rust-read',
  'anonymous-rust-read',
  'anonymous-local-read',
  'owner-session',
  'scenario-verification',
  'first-application-starve',
  'first-application-headers-only',
  'browser-fragmented-response-recoverable',
  'established-starvation',
  'document-close',
  'member-invite',
  'member-login',
  'member-accept',
  'member-close',
  'rust-request-recoverable',
  'rust-fragmented-response-recoverable',
  'rust-response-starvation',
  'opening-starvation',
  'opening-channel-close',
  'opening-rust-result',
  'opening-relay-check',
  'report-write',
  'route-check',
  'logout-session',
  'logout',
  'logged-out-rust-read',
  'complete',
])
const cleanupPhases = new Set(['capture-transport', 'stop-clients', 'browser-close', 'fixture-close', 'report-write', 'complete'])
const lifecycleEvents = new Set([
  'browser-disconnected',
  'context-closed',
  'page-closed',
  'page-crashed',
  'rust-spawned',
  'rust-output',
  'rust-exited',
  'rust-closed',
])

// Persist before awaiting an operation: Playwright's global timeout can close
// every Page before the test's finally block gets an opportunity to collect it.
export function networkPhaseDiagnostics(output) {
  const started = performance.now()
  const entered = []
  let testPhase
  let cleanupPhase
  let lifecyclePersistenceFailed = false

  function persist(entry) {
    entered.push({ ...entry, elapsedMs: Math.round(performance.now() - started) })
    if (entered.length > 128)
      entered.shift()

    if (output) {
      const path = output.endsWith('.json') ? `${output.slice(0, -5)}.phases.json` : `${output}.phases.json`
      // A timeout can interrupt even a synchronous write. Keep the last complete
      // snapshot available until its replacement is ready in the same directory.
      const pending = `${path}.${randomUUID()}.tmp`
      try {
        writeFileSync(pending, `${JSON.stringify({ testPhase, cleanupPhase, entered })}\n`, { flag: 'wx', mode: 0o600 })
        renameSync(pending, path)
      }
      catch (error) {
        rmSync(pending, { force: true })
        throw error
      }
    }
  }

  function enter(phase, cleanup = false) {
    const allowed = cleanup ? cleanupPhases : phases
    if (!allowed.has(phase))
      throw new Error('Unknown network qualification phase')

    if (cleanup)
      cleanupPhase = phase
    else
      testPhase = phase

    persist({ phase, cleanup })
  }

  function event(event) {
    if (!lifecycleEvents.has(event))
      throw new Error('Unknown network qualification lifecycle event')

    try {
      persist({ event })
    }
    catch {
      // Event listeners must not interrupt browser/context disposal. Report the
      // failure after every resource has had its cleanup attempted instead.
      lifecyclePersistenceFailed = true
    }
  }

  function finish() {
    if (lifecyclePersistenceFailed)
      throw new Error('Network lifecycle journal persistence failed')
  }

  return {
    enter,
    cleanup: phase => enter(phase, true),
    event,
    finish,
  }
}

export async function closeNetworkFixture(phases, {
  testFailure,
  captureTransport,
  stopClients,
  browser,
  fixture,
  writeReport,
}) {
  const errors = []

  async function attempt(operation) {
    try {
      await operation()
    }
    catch (error) {
      errors.push(error)
    }
  }

  const steps = [
    ['capture-transport', captureTransport],
    ['stop-clients', stopClients],
    ['browser-close', () => browser?.close()],
    ['fixture-close', () => fixture.close()],
    ['report-write', writeReport],
    ['complete', () => phases.finish()],
  ]
  for (const [phase, operation] of steps) {
    if (!operation)
      continue

    await attempt(() => phases.cleanup(phase))
    await attempt(operation)
  }

  if (errors.length) {
    // Throwing from finally would otherwise replace the original assertion.
    if (testFailure !== undefined)
      errors.unshift(testFailure)
    throw new AggregateError(errors, 'Network qualification cleanup failed')
  }
}
