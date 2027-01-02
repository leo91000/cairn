import { createHash, randomUUID } from 'node:crypto'
import { existsSync } from 'node:fs'
import { writeFile } from 'node:fs/promises'
import path from 'node:path'
import { renderedTextContrast } from '../fixtures/text-contrast'
import { codexSignInMode, limits, seedCodexAccount } from './accounts'
import {
  signIn as authenticateWorkspace,
  createAgent,
  expect,
  expectSingleScroll,
  isolatedWorkspaceTest,
  openAgentSection,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { startConversation } from './schedule-fixture'

async function signIn(page: import('@playwright/test').Page) {
  await page.goto(workspacePath('/connections'))
  await authenticateWorkspace(page)
}

test('approved engines have direct cards on a phone', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Add an account' })
  await dialog.getByRole('radio', { name: /^Grok Build/ }).click()
  await expect(dialog.getByRole('radio', { name: /^AWS Kiro/ })).toBeDisabled()
  await expect(dialog.getByRole('radio', { name: /^Mistral Vibe/ })).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Sign in to Grok' })).toBeEnabled()
  await expect(dialog.getByText(/SHA-256/)).toBeHidden()
  await page.screenshot({ path: testInfo.outputPath('engine-cards-mobile.png'), animations: 'disabled' })
})

test('the account chooser can retry a missing catalog and suggests an unused ACP name', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const accounts = ['GROK BUILD', 'Grok Build 2'].map((name, index) => ({
    id: randomUUID(),
    provider: 'acp',
    modelProvider: index ? 'grok-1.0.122' : 'vibe-3.2.9',
    name,
    enabled: !!index,
    state: 'ready',
    status: index ? 'next' : 'paused',
    activeChatIds: [],
    createdAt: Date.now(),
  }))
  const providers = [{ id: 'grok-1.0.122', name: 'xAI Grok Build · subscription' }]
  await page.route('**/api/accounts', route => route.fulfill({ json: { accounts, signIn: null } }))
  await page.route('**/api/accounts/providers/acp', route => route.fulfill({ json: { kind: 'available', providers } }))
  await page.route('**/api/accounts/providers/acp', route => route.fulfill({ json: { kind: 'unsupported', message: 'Unavailable' } }), { times: 1 })
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByRole('radio', { name: /^Codex/ })).toBeChecked()
  await expect(dialog.getByText(/Could not load the ACP catalog/)).toBeVisible()
  await dialog.getByRole('button', { name: 'Retry' }).click()
  await dialog.getByRole('radio', { name: /^Grok Build/ }).click()
  const name = dialog.getByLabel('Name', { exact: true })
  await expect(name).toHaveValue('Grok Build 3')
  await name.fill('Personal')
  await dialog.getByRole('radio', { name: /^Codex/ }).click()
  await expect(name).toHaveValue('Personal')
})

test('Grok Build connects an ACP instance by device code without an API key', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const modelProvider = 'grok-1.0.122'
  const providers = [{ id: modelProvider, name: 'xAI Grok Build · subscription' }]
  const challenge = {
    accountId: '331a98d0-26ec-4d93-bce3-e49af61eb9a3',
    provider: 'acp',
    state: 'pending',
    phase: 'authorizing',
    url: 'https://accounts.x.ai/device',
    code: 'DEMO-1234',
    acceptsCode: false,
  }
  const submissions: unknown[] = []
  await page.route('**/api/accounts/providers/acp', route => route.fulfill({ json: { kind: 'available', providers } }))
  await page.route('**/api/accounts', (route) => {
    if (route.request().method() === 'POST') {
      submissions.push(route.request().postDataJSON())
      return route.fulfill({ json: { kind: 'signIn', signIn: challenge } })
    }

    return route.fulfill({ json: { accounts: [], signIn: submissions.length ? challenge : null } })
  })
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('radio', { name: /^Grok Build/ }).click()
  await expect(dialog.getByRole('searchbox')).toHaveCount(0)
  await expect(dialog.getByText('Native or Firecracker', { exact: false })).toBeVisible()
  await expect(dialog.getByRole('radio', { name: /Mistral Vibe/ })).toHaveCount(0)
  await expect(dialog.getByLabel('API key', { exact: true })).toHaveCount(0)
  const connect = dialog.getByRole('button', { name: 'Sign in to Grok' })
  await expect(connect).toBeEnabled()
  const name = dialog.getByLabel('Name', { exact: true })
  await expect(name).toHaveValue('Grok Build')
  await name.clear()
  await expect(connect).toBeDisabled()
  await name.fill('Personal')
  await connect.click()
  await expect(dialog.getByText('Confirm this code on xAI')).toBeVisible()
  await expect(dialog.getByLabel('Verification code', { exact: true })).toHaveText(challenge.code)
  await expect(dialog.getByRole('link')).toHaveAttribute('href', challenge.url)
  expect(submissions).toEqual([{
    provider: 'acp',
    name: 'Personal',
    modelProvider,
    apiKey: null,
  }])
})

test('ACP preparation needs an explicit catalog choice and changing profile clears its key', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const digest = 'a'.repeat(64)
  let providers = [
    { id: `local-${digest}`, name: `Local · Example v1 · manifest local-${digest} · Linux x86-64 · SHA-256 ${digest}` },
    { id: 'vibe-3.2.9', name: `Mistral Vibe · vibe-3.2.9 · Apache-2.0 · ZIP from https://example.test/vibe-3.2.9.zip · SHA-256 ${digest} · Linux x86-64 Firecracker · YOLO` },
    { id: 'qualification-only-kiro-3.14.0', name: 'AWS Kiro CLI · 3.14.0 · Tool discovery not qualified' },
  ]
  const account = {
    id: 'e7fe8bd2-52fc-4ed1-bf96-ef58d79bd908',
    name: 'Review',
    provider: 'acp',
    modelProvider: 'vibe-3.2.9',
    modelProviderName: providers[1].name,
    enabled: true,
    state: 'ready',
    status: 'ready',
    activeChatIds: [],
    maxConcurrentRuns: 1,
  }
  const submissions: unknown[] = []
  await page.route('**/api/accounts/providers/acp', route => route.fulfill({ json: { kind: 'available', providers } }))
  await page.route('**/api/accounts', (route) => {
    if (route.request().method() === 'POST') {
      submissions.push(route.request().postDataJSON())
      return route.fulfill({ json: { kind: 'connected', account } })
    }

    return route.fulfill({ json: { accounts: submissions.length ? [account] : [], signIn: null } })
  })
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Add an account' })
  await dialog.getByRole('radio', { name: /^Other ACP engine/ }).click()
  await dialog.getByLabel('Instance name').fill('Review')
  const search = dialog.getByRole('searchbox', { name: 'Search ACP catalog' })
  const key = dialog.getByLabel('API key', { exact: true })
  const connect = dialog.getByRole('button', { name: 'Prepare and connect instance' })
  await expect(key).toBeDisabled()
  await expect(connect).toBeDisabled()
  await expect(dialog.getByRole('radio', { name: /^AWS Kiro/ })).toBeDisabled()
  await search.fill('Kiro')
  await expect(dialog.getByText('No matching profiles.')).toBeVisible()
  await expect(key).toBeDisabled()
  await expect(connect).toBeDisabled()
  await search.clear()
  await dialog.getByRole('radio', { name: /Local · Example/ }).check()
  await dialog.getByText('Technical details').click()
  const details = dialog.locator('details')
  await expect(details).toContainText(digest)
  expect(await details.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
  await key.fill('synthetic-local')
  await search.fill('Mistral 3.2.9')
  await expect(dialog.getByRole('radio', { name: /Local · Example/ })).toHaveCount(0)
  await expect(key).toHaveValue('')
  await expect(key).toBeDisabled()
  await dialog.getByRole('radio', { name: /^Mistral Vibe/ }).click()
  await expect(search).toHaveCount(0)
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Review')
  await expect(dialog.getByText(/ZIP from/)).toBeHidden()
  await dialog.getByText('Technical details').click()
  await expect(dialog.getByText(/ZIP from/)).toBeVisible()
  await key.fill('discard')
  await dialog.getByRole('radio', { name: /^Other ACP engine/ }).click()
  await expect(key).toHaveValue('')
  await dialog.getByRole('radio', { name: /^Mistral Vibe/ }).click()
  await key.fill('synthetic-vibe')
  expect(submissions).toEqual([])
  await connect.click()
  await expect(dialog).toHaveCount(0)
  expect(submissions).toEqual([{
    provider: 'acp',
    name: 'Review',
    modelProvider: 'vibe-3.2.9',
    apiKey: 'synthetic-vibe',
  }])

  // An unavailable saved release must never silently select the first remaining profile.
  providers = providers.slice(0, 1)
  await page.getByRole('region', { name: 'ACP accounts' }).getByRole('button', { name: /^Review,/ }).click()
  await page.getByRole('button', { name: 'Replace API key' }).click()
  const replacement = page.getByRole('dialog', { name: 'Replace API key' })
  await expect(replacement).toContainText('The saved profile is unavailable')
  await expect(replacement.getByLabel('API key', { exact: true })).toBeDisabled()
  await expect(replacement.getByRole('button', { name: 'Replace API key' })).toBeDisabled()
})

isolatedWorkspaceTest('ACP connects a local profile and pins the chosen instance through agent creation and chat', async ({ page, workspace }) => {
  isolatedWorkspaceTest.setTimeout(60000)
  const catalog = await workspace.api('/api/accounts/providers/acp')
  expect(catalog.providers.map(({ id }: { id: string }) => id)).toEqual([
    'vibe-3.2.9',
    'qualification-only-kiro-3.14.0',
    'grok-1.0.122',
  ])
  const { dataDir } = workspace.service.config
  const program = path.join(dataDir, 'local-acp-fixture')
  // This journey stops at admission. Preparing the profile must never execute it.
  const bytes = '#!/bin/false\n'
  const sha256 = createHash('sha256').update(bytes).digest('hex')
  await writeFile(program, bytes, { mode: 0o700 })
  const local = {
    name: 'LocalFixture',
    version: '1.0.0',
    license: 'MIT',
    program,
    sha256,
    args: [],
    env: {},
    keyEnv: 'ACP_FIXTURE_KEY',
    models: ['alpha', 'beta'],
  }
  await writeFile(path.join(dataDir, 'acp-policy.json'), JSON.stringify({
    allow: [],
    local: [local, { ...local, env: { ACP_REGION: 'private-test-region' } }],
  }))

  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Add an account' })
  await dialog.getByRole('radio', { name: /^Other ACP engine/ }).click()
  await dialog.getByLabel('Instance name').fill('Review')
  const revisions = dialog.getByRole('radio', { name: /LocalFixture 1\.0\.0/ })
  await expect(revisions).toHaveCount(2)
  const { providers } = await workspace.api('/api/accounts/providers/acp')
  expect(providers[0].id).not.toBe(providers[1].id)
  for (const { id } of providers)
    await expect(dialog.getByRole('radio', { name: new RegExp(id.replace('local-', '').slice(0, 12)) })).toHaveCount(1)
  await expect(dialog).not.toContainText('private-test-region')
  await revisions.first().check()
  await dialog.getByText('Technical details').click()
  await expect(dialog).toContainText(sha256)
  await expect(dialog.getByRole('radio', { name: /Mistral Vibe|Kiro CLI/ })).toHaveCount(0)
  await dialog.getByLabel('API key', { exact: true }).fill('synthetic-review-key')
  await dialog.getByRole('button', { name: 'Prepare and connect instance' }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('region', { name: 'ACP accounts' })).toContainText('Review')
  const { accounts } = await workspace.api('/api/accounts')
  const review = accounts.find((account: { provider: string }) => account.provider === 'acp')
  expect(review).toMatchObject({ name: 'Review', modelProvider: expect.stringMatching(/^local-[a-f0-9]{64}$/) })
  expect(JSON.stringify(accounts)).not.toContain('synthetic-review-key')
  const { account: other } = await workspace.api('/api/accounts', 'POST', {
    provider: 'acp',
    name: 'Other',
    modelProvider: review.modelProvider,
    apiKey: 'synthetic-other-key',
  })

  await page.goto(workspacePath('/agents/new'))
  await page.getByLabel('Name', { exact: true }).fill('Local reviewer')
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  const menu = page.getByRole('dialog', { name: 'Agent & model' })
  await picker.click()
  await menu.getByRole('radio', { name: 'ACP', exact: true }).click()
  await expect(menu.getByRole('radio', { name: 'Other · beta' })).toHaveAttribute('aria-checked', 'false')
  const selected = menu.getByRole('radio', { name: 'Review · beta' })
  await expect(selected).toHaveAccessibleDescription(/LocalFixture 1\.0\.0/)
  await selected.click()
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await page.getByRole('button', { name: 'Choose Firecracker VM and machines' }).click()
  await page.getByRole('combobox', { name: 'Agent execution backend' }).click()
  await expect(page.getByRole('option', { name: /Native process/ })).toBeDisabled()
  await page.getByRole('option', { name: 'Firecracker VM', exact: true }).click()
  await page.getByRole('switch', { name: 'Can run its conversations on Current runner' }).check()
  await openAgentSection(page, 'Model')
  const agentId = await createAgent(page)
  expect(await workspace.api(`/api/agents/${agentId}`)).toMatchObject({
    provider: 'acp',
    model: `${review.id}/beta`,
    access: { backend: 'firecracker', sandbox: 'yolo' },
  })

  const chat = await workspace.api('/api/chats', 'POST', { agentId })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await picker.click()
  await expect(selected).toHaveAttribute('aria-checked', 'true')
  await expect(menu.getByRole('radio', { name: 'Review · alpha' })).toBeVisible()
  await expect(menu.getByRole('radio', { name: /Other ·/ })).toHaveCount(0)
  await expect(workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'Attempt to change instances',
    provider: 'acp',
    model: `${other.id}/beta`,
  })).rejects.toThrow(/Start another conversation to change an ACP instance/)

  await writeFile(path.join(dataDir, 'acp-policy.json'), JSON.stringify({ allow: [] }))
  await expect(workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'Attempt to use a revoked profile',
    provider: 'acp',
    model: `${review.id}/beta`,
  })).rejects.toThrow(/ACP policy/)
  expect((await workspace.api(`/api/chats/${chat.id}`)).execution).toBeNull()
})

isolatedWorkspaceTest('paused account quota-window labels meet AA contrast in both themes', async ({ page, workspace }) => {
  await seedCodexAccount(workspace, 'Travel', limits(20, 50), { enabled: false })
  await workspace.api('/api/accounts/refresh', 'POST')
  await page.setViewportSize({ width: 1440, height: 900 })
  await signIn(page)

  const paused = page.getByRole('region', { name: 'Codex accounts' }).getByRole('button', { name: /^Travel,/ })
  await expect(paused).toContainText('Paused')
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const window of ['5 h', 'Week']) {
      const label = paused.getByText(window, { exact: true })
      await expect(label).toBeVisible()
      await expect.poll(() => renderedTextContrast(label), { message: `${window} quota in ${colorScheme} mode` }).toBeGreaterThanOrEqual(4.5)
    }
  }
})

test('both coding agents share one account list, detail panel and sign-in', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  const work = await seedCodexAccount(workspace, 'Work', { ...limits(4, 18), rateLimitResetCredits: { availableCount: 3 } })
  const personal = await seedCodexAccount(workspace, 'Personal', limits(28, 37))
  await seedCodexAccount(workspace, 'Almost empty', limits(97, 32))
  await seedCodexAccount(workspace, 'Travel', limits(20, 50), { enabled: false, maxConcurrentRuns: 2 })
  await workspace.api('/api/accounts/refresh', 'POST')
  await signIn(page)

  // Claude Code signs in with the same window, pasting the code shown by Anthropic.
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  let dialog = page.getByRole('dialog', { name: 'Add an account' })
  await dialog.getByRole('radio', { name: /Claude Code/ }).click()
  await dialog.getByLabel('Name', { exact: true }).fill('Studio')
  await dialog.getByRole('button', { name: 'Continue to sign-in' }).click()
  dialog = page.getByRole('dialog', { name: 'Connect your Claude account' })
  await expect(dialog.getByRole('link', { name: 'Open Claude sign-in' })).toHaveAttribute('href', 'https://claude.com/oauth/authorize?fixture=1')
  for (const [theme, width] of [['light', 1440], ['dark', 390], ['dark', 320]] as const) {
    await page.emulateMedia({ colorScheme: theme })
    await page.setViewportSize({ width, height: 900 })
    await page.screenshot({ path: testInfo.outputPath(`claude-sign-in-${theme}-${width}.png`), animations: 'disabled' })
  }

  await page.setViewportSize({ width: 1440, height: 1000 })
  await dialog.getByLabel('Claude authorization code').fill('wrong')
  await dialog.getByRole('button', { name: 'Finish sign-in' }).click()
  dialog = page.getByRole('dialog', { name: 'Let’s try that again' })
  await expect(dialog.getByRole('alert')).toContainText('could not finish')
  await expect(dialog).not.toContainText('never-return-this-secret')
  await dialog.getByRole('button', { name: 'Try again' }).click()
  dialog = page.getByRole('dialog', { name: 'Connect your Claude account' })
  await dialog.getByLabel('Claude authorization code').fill('fixture-code')
  await dialog.getByRole('button', { name: 'Finish sign-in' }).click()
  await expect(dialog).toHaveCount(0, { timeout: 15000 })
  const claude = page.getByRole('region', { name: 'Claude Code accounts' })
  await expect(claude.getByRole('button', { name: /^Studio,/ })).toContainText('Next up')
  await expect(claude.getByRole('progressbar', { name: 'Studio Weekly remaining' })).toHaveAttribute('aria-valuenow', '40')

  const codex = page.getByRole('region', { name: 'Codex accounts' })
  await expect(codex.getByRole('button', { name: /^Work,/ })).toContainText('Next up')
  // A conversation holds a slot on the account with the most capacity.
  const { chat } = await startConversation(workspace, 'Long review', 'fixture:chat-hang', undefined)
  await expect(codex.getByRole('button', { name: /^Work,/ })).toContainText('1 running', { timeout: 20000 })
  await expect(codex.getByRole('button', { name: /^Almost empty,/ })).toContainText('Low')
  await expect(codex.getByRole('button', { name: /^Travel,/ })).toContainText('Paused')

  await expect(codex.getByRole('progressbar', { name: 'Work Weekly remaining' })).toHaveAttribute('aria-valuenow', '82')
  for (const theme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: theme })
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: width === 1440 ? 1000 : 844 })
      await expectSingleScroll(page)
      await page.screenshot({ path: testInfo.outputPath(`connections-${theme}-${width}.png`), fullPage: true, animations: 'disabled' })
    }
  }

  // Narrow desktop widths beside the sidebar switch account rows to their compact layout so names stay legible.
  await page.setViewportSize({ width: 768, height: 900 })
  await expectSingleScroll(page)
  for (const accountName of ['Work', 'Personal']) {
    const label = codex.getByRole('button', { name: new RegExp(`^${accountName},`) }).getByText(accountName, { exact: true })
    await expect(label).toBeVisible()
    expect((await label.boundingBox())?.width ?? 0).toBeGreaterThanOrEqual(30)
  }

  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  await expect(codex.getByRole('button', { name: /^Work,/ })).not.toContainText('running', { timeout: 20000 })

  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.emulateMedia({ colorScheme: 'light' })
  await codex.getByRole('button', { name: /^Work,/ }).click()
  let panel = page.getByRole('dialog', { name: 'Work' })
  await expect(panel.getByText('3 banked resets')).toBeVisible()
  await expect(panel.getByText('Nothing is running on this account.')).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('account-detail-light-1440.png'), animations: 'disabled' })
  await panel.getByRole('button', { name: 'More parallel runs' }).click()
  await expect(panel.getByText('Running now · 0 of 5')).toBeVisible()
  await panel.getByRole('switch', { name: /Use for new runs/ }).click()
  await expect(codex.getByRole('button', { name: /^Work,/ })).toContainText('Paused')
  await expect(codex.getByRole('button', { name: /^Personal,/ })).toContainText('Next up')
  await panel.getByLabel('Name', { exact: true }).fill('Work subscription')
  await panel.getByLabel('Name', { exact: true }).press('Enter')
  panel = page.getByRole('dialog', { name: 'Work subscription' })
  await expect(panel).toBeVisible()
  const saved = (await workspace.api('/api/accounts')).accounts.find((a: { id: string }) => a.id === work.id)
  expect(saved).toMatchObject({ name: 'Work subscription', enabled: false, maxConcurrentRuns: 5 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.screenshot({ path: testInfo.outputPath('account-detail-dark-390.png'), animations: 'disabled' })
  await page.keyboard.press('Escape')
  await expect(panel).toHaveCount(0)

  // Usage reaching zero makes an account wait for its reset.
  await page.setViewportSize({ width: 1440, height: 1000 })
  await workspace.setAccountUsage(personal.id, limits(100, 37))
  await page.getByRole('button', { name: 'Check usage now', exact: true }).click()
  await expect(codex.getByRole('button', { name: /^Personal,/ })).toContainText('Resets in')

  await codex.getByRole('button', { name: /^Almost empty,/ }).click()
  panel = page.getByRole('dialog', { name: 'Almost empty' })
  await panel.getByRole('button', { name: 'Remove', exact: true }).click()
  await page.getByRole('dialog', { name: 'Remove Almost empty?' }).getByRole('button', { name: 'Remove account' }).click()
  await expect(codex.getByRole('button', { name: /^Almost empty,/ })).toHaveCount(0)
  expect(errors).toEqual([])
})

test('a Codex reconnection shows its device code, survives a reload and can be cancelled', async ({ page, workspace, context }, testInfo) => {
  test.setTimeout(90000)
  const account = await seedCodexAccount(workspace, 'Second account', limits(20, 30))
  await workspace.api('/api/accounts/refresh', 'POST')
  const home = await codexSignInMode(workspace, account.id, 'hold')
  await signIn(page)
  const codex = page.getByRole('region', { name: 'Codex accounts' })
  await codex.getByRole('button', { name: /^Second account,/ }).click()
  await page.getByRole('dialog', { name: 'Second account' }).getByRole('button', { name: 'Reconnect' }).click()
  const dialog = page.getByRole('dialog', { name: 'Connect your ChatGPT account' })
  await expect(dialog.getByLabel('Verification code', { exact: true })).toHaveText('ABCD-12345')
  await page.reload()
  await expect(dialog.getByLabel('Verification code', { exact: true })).toHaveText('ABCD-12345')
  for (const [theme, width] of [['light', 1440], ['dark', 390], ['dark', 320]] as const) {
    await page.emulateMedia({ colorScheme: theme })
    await page.setViewportSize({ width, height: 844 })
    await page.screenshot({ path: testInfo.outputPath(`codex-sign-in-${theme}-${width}.png`), animations: 'disabled' })
  }

  // Keep the provider fully synthetic, including clipboard permissions.
  await context.route('https://auth.openai.com/**', route => route.fulfill({ contentType: 'text/html', body: '<h1>Fixture verification page</h1>' }))
  await page.evaluate(() => {
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: {
        writeText: async (text: string) => {
          document.documentElement.dataset.copiedCode = text
        },
      },
    })
  })
  const popupPromise = page.waitForEvent('popup')
  await dialog.getByRole('link', { name: 'Copy code & open sign-in' }).click()
  const popup = await popupPromise
  await expect(popup.getByRole('heading')).toHaveText('Fixture verification page')
  await popup.close()
  await expect(page.locator('html')).toHaveAttribute('data-copied-code', 'ABCD-12345')
  await expect(dialog.getByRole('button', { name: 'Code copied' })).toBeVisible()
  await dialog.getByRole('button', { name: 'Cancel sign-in' }).click()
  await expect(dialog).toHaveCount(0)
  expect((await workspace.api('/api/accounts')).signIn).toBeNull()
  // A connected account survives a cancelled reconnection.
  await expect(codex.getByRole('button', { name: /^Second account,/ })).toBeVisible()

  await codex.getByRole('button', { name: /^Second account,/ }).click()
  const reconnect = page.getByRole('dialog', { name: 'Second account' }).getByRole('button', { name: 'Reconnect' })
  // A poll can dismiss the dialog while cancellation is still deleting the login home.
  // Wait for the action to finish before writing the next hold file in that same home.
  await expect(reconnect).toBeEnabled()
  expect(existsSync(home)).toBe(false)
  await codexSignInMode(workspace, account.id, 'hold')
  await reconnect.click()
  await expect(dialog.getByLabel('Verification code', { exact: true })).toHaveText('ABCD-12345')
  expect((await workspace.api('/api/accounts')).signIn).toMatchObject({
    accountId: account.id,
    state: 'pending',
    code: 'ABCD-12345',
  })
  await writeFile(path.join(home, 'fixture-login-approve'), '')
  await expect(dialog).toHaveCount(0, { timeout: 15000 })
  expect((await workspace.api('/api/accounts')).signIn.state).toBe('complete')
})

test('statuses come from the server: stale, unknown and expired accounts stay understandable', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const now = Date.now()
  const base = {
    enabled: true,
    plan: 'max',
    createdAt: now,
    checkedAt: now,
    lastUsedAt: null,
    maxConcurrentRuns: 4,
    activeChatIds: [],
    error: '',
    exhausted: false,
    resetsAt: null,
  }
  const accounts = [
    {
      ...base,
      id: 'a',
      provider: 'claude',
      name: 'Stale',
      email: 'stale@example.test',
      state: 'ready',
      status: 'next',
      stale: true,
      remainingPercent: 0,
      usage: {
        allowed: true,
        checkedAt: now - 3600000,
        error: 'Claude Code usage is temporarily unavailable.',
        resets: null,
        windows: [{
          id: 'five_hour',
          label: '5-hour window',
          usedPercent: 105,
          resetsAt: null,
          durationMins: 300,
          models: [],
        }],
      },
    },
    {
      ...base,
      id: 'b',
      provider: 'claude',
      name: 'Unknown',
      email: 'unknown@example.test',
      state: 'ready',
      status: 'next',
      stale: true,
      remainingPercent: null,
      usage: null,
    },
    {
      ...base,
      id: 'c',
      provider: 'claude',
      name: 'Expired',
      email: 'expired@example.test',
      state: 'error',
      status: 'reconnect',
      stale: true,
      remainingPercent: null,
      usage: null,
      error: 'Reconnect this Claude account.',
    },
  ]
  await page.route('**/api/accounts', route => route.fulfill({ json: { accounts, signIn: null } }))
  await signIn(page)
  const claude = page.getByRole('region', { name: 'Claude Code accounts' })
  await expect(claude.getByRole('button', { name: /^Stale,/ }).getByRole('progressbar')).toHaveAttribute('aria-valuenow', '0')
  await expect(claude.getByRole('button', { name: /^Unknown,/ })).toContainText('Usage not reported yet')
  await expect(claude.getByRole('button', { name: /^Expired,/ })).toContainText('Reconnect')
  await expect(claude.getByRole('button', { name: /^Expired,/ })).not.toContainText('Usage')
  await claude.getByRole('button', { name: /^Stale,/ }).click()
  await expect(page.getByRole('dialog', { name: 'Stale' })).toContainText('Claude Code usage is temporarily unavailable.')
  await page.keyboard.press('Escape')
  await claude.getByRole('button', { name: /^Unknown,/ }).click()
  await expect(page.getByRole('dialog', { name: 'Unknown' })).toContainText('Runs can still use this account.')
})

test('a failed account removal keeps its confirmation and temporary failure feedback', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const account = await seedCodexAccount(workspace, 'Removal retry', limits(20, 30))
  await workspace.api('/api/accounts/refresh', 'POST')
  await signIn(page)
  await page.getByRole('region', { name: 'Codex accounts' }).getByRole('button', { name: /^Removal retry,/ }).click()
  await page.getByRole('dialog', { name: 'Removal retry' }).getByRole('button', { name: 'Remove', exact: true }).click()
  let attempts = 0
  await page.route(`**/accounts/${account.id}`, async (route) => {
    if (route.request().method() === 'DELETE') {
      attempts++
      await route.fulfill({ status: 503, json: { error: 'Installation busy.' } })
    }
    else {
      await route.continue()
    }
  })
  const confirmation = page.getByRole('dialog', { name: 'Remove Removal retry?', exact: true })
  await confirmation.getByRole('button', { name: 'Remove account', exact: true }).click()
  await expect(confirmation.getByRole('status').filter({ hasText: 'Connection unavailable. Please try again.' })).toBeVisible()
  await expect(confirmation).toBeVisible()
  expect(attempts).toBe(1)
})
