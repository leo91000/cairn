import type { Page } from '@playwright/test'
import type { networkPhaseDiagnostics } from '../../scripts/ci/network-phase-diagnostics.mjs'
import type { beaconRelayFixture } from './beacon-relay-fixture'
import { join } from 'node:path'
import { expect } from '@playwright/test'

export async function bootstrapNetworkInstallation(
  page: Page,
  fixture: Awaited<ReturnType<typeof beaconRelayFixture>>,
  phases: ReturnType<typeof networkPhaseDiagnostics>,
  options: {
    ownerEmail: string
    installationName?: string
    loginCodePhase: 'before-poll' | 'after-poll'
  },
) {
  phases.enter('login-email')
  await page.getByLabel('Email address').fill(options.ownerEmail)
  await page.getByRole('button', { name: 'Send code', exact: true }).click()

  // Qualification counts the mail wait in login-code. The relay bench counts it in login-email.
  if (options.loginCodePhase === 'before-poll')
    phases.enter('login-code')
  await expect.poll(() => fixture.messages.length).toBe(1)
  if (options.loginCodePhase === 'after-poll')
    phases.enter('login-code')
  await page.getByLabel('Email code').fill(fixture.messages[0]!.match(/\b\d{8}\b/)![0])

  phases.enter('login-submit')
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()

  phases.enter('claim-open')
  await page.getByRole('button', { name: 'Add an installation', exact: true }).click()
  const code = await page.getByLabel('Installation claim code').inputValue()

  phases.enter('installation-start')
  const installation = fixture.start('target/debug/cairn', {
    DATA_DIR: join(fixture.root, 'data'),
    AGENT_HOME: join(fixture.root, 'home'),
    WORKSPACE_ROOTS: fixture.root,
    NODE_ENV: 'test',
    WORKER_ENABLED: 'false',
    HOST: '127.0.0.1',
    PORT: '4399',
    CAIRN_BEACON_ORIGIN: fixture.url,
    CAIRN_INSTALLATION_CLAIM_CODE: code,
    ...(options.installationName ? { CAIRN_INSTALLATION_NAME: options.installationName } : {}),
  })

  const bootstrapStart = performance.now()
  phases.enter('installation-bootstrap')
  await expect(async () => {
    expect(installation.exitCode).toBeNull()
    await page.getByRole('button', { name: 'Refresh installations', exact: true }).click()
    await expect(page).toHaveURL(/\/installations\/[^/]+\/$/)
  }).toPass({ timeout: 30000 })
  return bootstrapStart
}
