import process from 'node:process'
import { defineConfig, devices } from '@playwright/test'
import { isolateTestCredentials } from './scripts/dev/test-environment.mjs'

isolateTestCredentials()

export default defineConfig({
  testDir: './tests/e2e',
  fullyParallel: false,
  workers: 4,
  timeout: 30000,
  retries: process.env.CI ? 1 : 0,
  expect: { timeout: 7000 },
  reporter: [['list'], ['html', { open: 'never' }]],
  use: { trace: 'retain-on-failure', screenshot: 'only-on-failure', ...devices['Desktop Chrome'] },
  projects: [
    { name: 'journeys-workspace', testMatch: 'workspace.spec.ts' },
    { name: 'journeys-chats', testMatch: 'chats.spec.ts' },
    { name: 'journeys-live', testMatch: 'live.spec.ts' },
    { name: 'journeys-plugins', testMatch: 'plugins.spec.ts' },
    { name: 'journeys-rules', testMatch: 'rules.spec.ts', use: { serviceWorkers: 'block' } },
    {
      name: 'journeys-beacon',
      testMatch: [
        'beacon-account.spec.ts',
        'beacon-installations.spec.ts',
        'beacon-relay.spec.ts',
        'beacon-sharing.spec.ts',
      ],
    },
  ],
})
