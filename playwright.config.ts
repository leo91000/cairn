import process from 'node:process'
import { defineConfig, devices } from '@playwright/test'
import { isolateTestCredentials } from './scripts/dev/test-environment.mjs'

isolateTestCredentials()

export default defineConfig({
  testDir: './tests/e2e',
  fullyParallel: false,
  workers: 5,
  timeout: 30000,
  // One CI retry absorbs a hosted-runner hiccup; the flake reporter records retries as warnings.
  retries: process.env.CI ? 1 : 0,
  expect: { timeout: 7000 },
  reporter: process.env.CI
    ? [['list'], ['html', { open: 'never' }], ['./scripts/ci/playwright-flake-reporter.mjs']]
    : [['list'], ['html', { open: 'never' }]],
  use: { trace: 'retain-on-failure', screenshot: 'only-on-failure', ...devices['Desktop Chrome'] },
  projects: [
    ...(process.env.CAIRN_RULES_ANDROID === '1'
      ? [{
          name: 'rules-android',
          testMatch: 'rules-android.spec.ts',
          workers: 1,
          use: { serviceWorkers: 'block' as const },
        }]
      : []),

    // Chromium journeys projects ordered into 6 duration- and fixture-balanced
    // bands so Playwright's count-based `--shard=1/6..6/6` avoids clustering
    // heavyweight specs or excessive fixture boots into a single shard.
    // Band 1
    { name: 'journeys-installation-subdomains', testMatch: 'installation-subdomains.spec.ts' },
    { name: 'journeys-mcps', testMatch: 'mcps.spec.ts' },
    { name: 'journeys-signal', testMatch: 'signal.spec.ts' },
    { name: 'journeys-plugins', testMatch: ['plugins.spec.ts', 'plugin-form-components.spec.ts', 'gmail-plugin.spec.ts'] },
    { name: 'journeys-web-update', testMatch: 'web-update.spec.ts' },
    { name: 'journeys-agent-avatars', testMatch: 'agent-avatars.spec.ts' },
    // Band 2
    { name: 'journeys-nodes', testMatch: 'nodes.spec.ts' },
    { name: 'journeys-coding-agent-configuration', testMatch: 'coding-agent-configuration.spec.ts' },
    {
      name: process.env.CAIRN_MEASURE_WEB === '1' ? 'measure-web' : 'journeys-web-latency',
      testMatch: 'web-latency.spec.ts',
      metadata: { emptyWorkspace: true },
      use: { viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' },
    },
    { name: 'journeys-deliverables', testMatch: 'deliverables.spec.ts' },
    { name: 'journeys-side-questions', testMatch: 'side-questions.spec.ts' },
    { name: 'journeys-fil-home', testMatch: 'fil-home.spec.ts' },
    { name: 'journeys-opencode', testMatch: 'opencode.spec.ts' },
    { name: 'journeys-task-focus', testMatch: 'task-focus.spec.ts' },
    { name: 'journeys-skill-mentions', testMatch: 'skill-mentions.spec.ts' },
    { name: 'journeys-beacon-notifications', testMatch: 'beacon-notifications.spec.ts' },
    // Band 3
    { name: 'journeys-claude', testMatch: 'claude.spec.ts' },
    { name: 'journeys-beacon-relay', testMatch: ['beacon-relay.spec.ts', 'beacon-installations.spec.ts', 'beacon-claim.spec.ts', 'beacon-sharing.spec.ts', 'beacon-sensitive-access.spec.ts', 'direct-capacity.spec.ts', 'beacon-settings.spec.ts'] },
    { name: 'journeys-skill-bundles', testMatch: 'skill-bundles.spec.ts' },
    { name: 'journeys-accounts', testMatch: 'accounts.spec.ts' },
    // Band 4
    { name: 'journeys-chats', testMatch: ['chats.spec.ts', 'chats-waits-and-teams.spec.ts', 'chats-lifecycle.spec.ts'] },
    { name: 'journeys-agent-access', testMatch: 'agent-access.spec.ts' },
    { name: 'journeys-antigravity', testMatch: 'antigravity.spec.ts' },
    { name: 'journeys-agent-grants', testMatch: 'agent-grants.spec.ts', use: { serviceWorkers: 'block' } },
    // Band 5
    { name: 'journeys-space', testMatch: 'space.spec.ts' },
    { name: 'journeys-chat-switch', testMatch: ['chat-switch.spec.ts', 'readable-slugs.spec.ts'] },
    { name: 'journeys-rules', testMatch: 'rules.spec.ts', use: { serviceWorkers: 'block' } },
    { name: 'journeys-rule-editor', testMatch: 'rules-editor.spec.ts', use: { serviceWorkers: 'block' } },
    { name: 'journeys-unread', testMatch: 'unread.spec.ts' },
    { name: 'journeys-models', testMatch: ['models.spec.ts', 'assistant-picker.spec.ts'] },
    { name: 'journeys-chat-attachments', testMatch: 'chat-attachments.spec.ts' },
    { name: 'journeys-appearance', testMatch: 'workspace.spec.ts', grep: /appearance follows|dark appearance settings/ },
    // Band 6
    { name: 'journeys-live', testMatch: ['live.spec.ts', 'chat-rendering.spec.ts', 'questionnaire.spec.ts', 'moments.spec.ts'] },
    {
      name: 'journeys',
      testMatch: ['workspace.spec.ts', 'local-login-retirement.spec.ts'],
      grepInvert: /appearance follows|dark appearance settings/,
      metadata: { emptyWorkspace: true },
    },
    { name: 'journeys-beacon-account', testMatch: ['beacon-account.spec.ts', 'beacon-oauth.spec.ts', 'deliverable-usercontent.spec.ts', 'shared-conversation.spec.ts'] },
    { name: 'journeys-plugin-projects', testMatch: 'plugin-projects.spec.ts' },
    { name: 'journeys-onepassword', testMatch: 'onepassword.spec.ts' },

    // Opt-in measurement (CAIRN_MEASURE_OPENING=1), outside the CI groups.
    { name: 'measure-opening', testMatch: 'opening-measurement.spec.ts' },

    // Chromium layout projects
    { name: 'layout-ui-review', testMatch: 'ui-review.spec.ts' },
    { name: 'layout-chromium-scrolling', testMatch: 'scrolling.spec.ts' },

    // WebKit layout projects (keep relative order across the 2 WebKit shards)
    {
      name: 'layout-webkit-web-update',
      testMatch: 'web-update.spec.ts',
      use: {
        browserName: 'webkit',
        isMobile: true,
        hasTouch: true,
        viewport: { width: 390, height: 844 },
      },
    },
    { name: 'layout-webkit-deliverable-usercontent', testMatch: ['deliverable-usercontent.spec.ts', 'shared-conversation.spec.ts'], use: { browserName: 'webkit' } },
    { name: 'layout-webkit-agent-avatars', testMatch: 'agent-avatars.spec.ts', use: { browserName: 'webkit', hasTouch: true } },
    { name: 'layout-webkit-live', testMatch: 'live.spec.ts', use: { browserName: 'webkit' } },
    { name: 'layout-webkit-deliverables', testMatch: 'deliverables.spec.ts', use: { browserName: 'webkit', hasTouch: true } },
    {
      name: 'layout-webkit-resources',
      testMatch: 'ui-review.spec.ts',
      grep: /keeps projects/,
      use: { browserName: 'webkit' },
    },
    { name: 'layout-webkit-models', testMatch: ['models.spec.ts', 'assistant-picker.spec.ts'], use: { browserName: 'webkit', hasTouch: true } },
    { name: 'layout-webkit-fil-home', testMatch: 'fil-home.spec.ts', use: { browserName: 'webkit' } },
    { name: 'layout-webkit-installation-drafts', testMatch: 'installation-subdomains.spec.ts', use: { browserName: 'webkit' } },
    { name: 'layout-webkit-chat-attachments', testMatch: 'chat-attachments.spec.ts', use: { browserName: 'webkit', hasTouch: true } },
    { name: 'layout-webkit-scrolling', testMatch: 'scrolling.spec.ts', use: { browserName: 'webkit' } },
    { name: 'layout-webkit-accounts', testMatch: 'accounts.spec.ts', use: { browserName: 'webkit', isMobile: true, hasTouch: true } },
    {
      name: 'layout-webkit-oauth-navigation',
      testMatch: 'mcps.spec.ts',
      grep: /OAuth navigation does not leave background polls running/,
      use: { browserName: 'webkit', isMobile: true, hasTouch: true },
    },
    { name: 'layout-webkit-task-focus', testMatch: 'task-focus.spec.ts', use: { browserName: 'webkit' } },
    {
      name: 'layout-webkit-coding-agent-scroll',
      testMatch: 'coding-agent-configuration.spec.ts',
      grep: /wheel and navigation keys scroll the editor from the save row/,
      use: { browserName: 'webkit' },
    },
    {
      name: 'layout-webkit-agent-priorities',
      testMatch: 'agent-access.spec.ts',
      grep: /automatic placement saves ordered node priorities/,
      use: { browserName: 'webkit', hasTouch: true },
    },
    { name: 'layout-webkit-skill-mentions', testMatch: 'skill-mentions.spec.ts', use: { browserName: 'webkit', hasTouch: true } },

    ...(['chromium', 'webkit'] as const).flatMap(browserName =>
      (['light', 'dark'] as const).map(colorScheme => ({
        name: `layout-${browserName}-${colorScheme}`,
        testMatch: 'layouts.spec.ts',
        use: { browserName, colorScheme, ...(browserName === 'webkit' && colorScheme === 'light' ? { isMobile: true, hasTouch: true, viewport: { width: 390, height: 664 } } : {}) },
      }))),
  ],
})
