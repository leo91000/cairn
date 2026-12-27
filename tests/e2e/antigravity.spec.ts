import type { Page, TestInfo } from '@playwright/test'
import type { CodingAgentAccounts } from '../../packages/contracts/generated/typescript/CodingAgentAccounts'
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import {
  createAgent,
  expect,
  expectSingleScroll,
  grantFullAccess,
  initializeRepository,
  openAgentSection,
  signIn,
  test,
  workspacePath,
} from './fixtures'
import { openSettings } from './navigation'

const termsNotice = 'Google’s Antigravity terms let Cairn run Antigravity with your own Google account. Keep the account to yourself: the terms forbid sharing one account’s access between several people.'

let existingAccountIds: Set<string>

test.beforeEach(async ({ workspace }) => {
  existingAccountIds = new Set((await workspace.api('/api/accounts')).accounts.map((account: { id: string }) => account.id))
})

// Each journey connects its own accounts; later journeys in this worker start without them.
test.afterEach(async ({ workspace }) => {
  let removableAccountIds: string[] = []
  await expect.poll(async () => {
    const { accounts, signIn }: CodingAgentAccounts = await workspace.api('/api/accounts')
    const createdAccounts = accounts.filter(account => !existingAccountIds.has(account.id))
    removableAccountIds = createdAccounts.map(account => account.id)

    // Credentials can be ready while sign-in still owns the account for cleanup.
    return {
      activeChatIds: createdAccounts.flatMap(account => account.activeChatIds),
      signingIn: signIn?.state === 'pending' && removableAccountIds.includes(signIn.accountId),
    }
  }, { timeout: 15000 }).toEqual({ activeChatIds: [], signingIn: false })

  for (const id of removableAccountIds)
    await workspace.api(`/api/accounts/${id}`, 'DELETE')
})

async function openAntigravityAccount(page: Page) {
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Add an account' })
  await dialog.getByRole('radio', { name: /Antigravity/ }).click()
  return { dialog, name: dialog.getByLabel('Name', { exact: true }) }
}

async function captureAntigravity(page: Page, testInfo: TestInfo, view: 'connect' | 'models' | 'conversation' | 'terms') {
  for (const [width, colorScheme] of [[1440, 'light'], [390, 'dark']] as const) {
    await page.setViewportSize({ width, height: 900 })
    await page.emulateMedia({ colorScheme })
    if (view === 'conversation')
      await expectSingleScroll(page)
    await page.screenshot({ path: testInfo.outputPath(`antigravity-${view}-${width}.png`), animations: 'disabled' })
  }
}

test('Antigravity connects a Gemini API key, selects a model and runs a conversation', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  initializeRepository(workspace.projectPath)
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  const { dialog, name } = await openAntigravityAccount(page)
  await name.fill('Gemini key')
  const connection = dialog.getByRole('radiogroup', { name: 'Connection' })
  await connection.getByRole('radio', { name: /^Gemini API key/ }).click()
  await expect(connection.getByRole('radio', { name: /^Gemini API key/ })).toHaveAttribute('aria-checked', 'true')
  await expect(dialog.getByRole('button', { name: 'Save API key' })).toBeDisabled()
  await dialog.getByLabel('API key', { exact: true }).fill('synthetic-browser-gemini-key')
  await captureAntigravity(page, testInfo, 'connect')

  await dialog.getByRole('button', { name: 'Save API key' }).click()
  await expect(dialog).toHaveCount(0)
  const accounts = (await workspace.api('/api/accounts')).accounts
  const account = accounts.find((a: { provider: string }) => a.provider === 'antigravity')
  expect(account).toMatchObject({
    name: 'Gemini key',
    modelProvider: 'gemini',
    modelProviderName: 'Gemini API',
    state: 'ready',
  })
  expect(JSON.stringify(accounts)).not.toContain('synthetic-browser-gemini-key')
  await expect(page.getByRole('region', { name: 'Antigravity accounts' })).toContainText('Gemini key')
  const waitForAccount = async () => {
    await expect.poll(async () => {
      const { accounts }: CodingAgentAccounts = await workspace.api('/api/accounts')
      return accounts.find(item => item.id === account.id)
    }, { timeout: 30000 }).toMatchObject({ state: 'ready', activeChatIds: [] })
  }

  // Replacing the document here can interrupt Beacon's availability poll in WebKit.
  const documentTimeOrigin = await page.evaluate(() => performance.timeOrigin)
  await openSettings(page, 'Agents')
  await page.getByRole('link', { name: 'New agent', exact: true }).click()
  expect(await page.evaluate(() => performance.timeOrigin)).toBe(documentTimeOrigin)

  await page.getByLabel('Name', { exact: true }).fill('Antigravity workspace helper')
  await grantFullAccess(page)
  await openAgentSection(page, 'Model')
  await page.getByRole('button', { name: /^Agent, model, reasoning and speed/ }).click()
  const menu = page.getByRole('dialog', { name: 'Agent & model' })
  await menu.getByRole('radio', { name: 'Antigravity', exact: true }).click()
  // One entry per model family; its levels are the reasoning choices, with no duplicated default.
  await expect(menu.getByRole('radio', { name: 'Gemini 4 Neon', exact: true })).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('switch', { name: 'Follow Antigravity default', exact: true }).click()
  await expect(menu.getByText('Via Gemini API').first()).toBeVisible()
  const reasoning = menu.getByRole('radiogroup', { name: 'Reasoning' })
  await expect(reasoning.getByRole('radio')).toHaveText(['Low', 'High', 'Extra high'])
  await expect(reasoning.getByRole('radio', { name: 'High', exact: true })).toHaveAttribute('aria-checked', 'true')
  await reasoning.getByRole('radio', { name: 'Extra high', exact: true }).click()
  await captureAntigravity(page, testInfo, 'models')

  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await createAgent(page)
  const agent = (await workspace.api('/api/agents')).find((a: { name: string }) => a.name === 'Antigravity workspace helper')!
  expect(agent).toMatchObject({ provider: 'antigravity', model: 'gemini-4-neon', reasoning: 'xhigh' })
  await page.getByRole('link', { name: /^New task for/ }).click()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Prepare a compact workspace status panel.')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
  const slug = new URL(page.url()).pathname.split('/').at(-1)!
  await expect.poll(async () => {
    const { execution } = await workspace.api(`/api/chats/${slug}`)
    if (execution?.status === 'failed')
      throw new Error(execution.error)
    return execution?.status
  }, { timeout: 30000 }).toBe('succeeded')
  await expect(page.getByText(/I prepared a compact status panel\. You asked: "Prepare a compact workspace status panel\."/).last()).toBeVisible()
  await captureAntigravity(page, testInfo, 'conversation')

  // The next message resumes the same native conversation.
  const previous = await workspace.api(`/api/chats/${slug}`)
  expect(previous.execution.sessionId).toMatch(/\S/)
  await waitForAccount()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Now add the project status.')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${slug}`)).execution?.summary, { timeout: 30000 }).toContain('Now add the project status.')
  await expect.poll(async () => (await workspace.api(`/api/chats/${slug}`)).execution.status, { timeout: 30000 }).toBe('succeeded')
  expect((await workspace.api(`/api/chats/${slug}`)).execution.sessionId).toBe(previous.execution.sessionId)

  await waitForAccount()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('fixture:agy-capacity-once Verify delayed recovery.')
  const sentAt = Date.now()
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${slug}`)).execution?.retry?.cause.kind, { timeout: 30000 }).toBe('server')
  expect((await workspace.api(`/api/chats/${slug}`)).execution.retry.nextAttemptAt).toBeGreaterThanOrEqual(sentAt + 8_000)
  await expect(page.getByText(/Temporary error.*automatic retry/i).first()).toBeVisible()
  await expect.poll(async () => {
    const { execution } = await workspace.api(`/api/chats/${slug}`)
    return [execution?.status, execution?.summary?.includes('Verify delayed recovery.')]
  }, { timeout: 30000 }).toEqual(['succeeded', true])
  expect((await workspace.api(`/api/chats/${slug}`)).execution.sessionId).toBe(previous.execution.sessionId)

  await waitForAccount()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('fixture:agy-unknown-429 Verify an ambiguous refusal.')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${slug}`)).execution?.status, { timeout: 30000 }).toBe('failed')
  const refusal = page.getByRole('status', { name: 'Antigravity refused the request (429)' })
  await expect(refusal.getByRole('button', { name: 'Resume conversation' })).toBeVisible()
  await expect(page.getByRole('status', { name: 'Coding agent quota reached' })).toHaveCount(0)
  await expect(page.getByText('Waiting for quota', { exact: true })).toHaveCount(0)
  expect((await workspace.api(`/api/chats/${slug}`)).execution.retry?.nextAttemptAt ?? null).toBeNull()

  await waitForAccount()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('fixture:agy-slow=4000 fixture:agy-429 fixture:agy-quota-inline')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(async () => {
    const { execution } = await workspace.api(`/api/chats/${slug}`)
    return { status: execution?.status, reason: execution?.accountWaitReason }
  }, { timeout: 30000 }).toMatchObject({ status: 'running' })
  await workspace.api(`/api/chats/${previous.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'Add a brief follow-up.',
    mode: 'steer',
  })
  const quota = page.getByRole('status', { name: 'Coding agent quota reached' })
  await expect(quota.getByText('Send a new message to continue.', { exact: true })).toBeVisible({ timeout: 15000 })
  await expect(page.getByText('Waiting for quota', { exact: true })).toHaveCount(0)
  await expect(quota.getByRole('button', { name: 'Resume conversation' })).toHaveCount(0)
  expect(errors).toEqual([])
})

test('Antigravity notes Google’s terms and signs in with a Google account directly', async ({ page, workspace }, testInfo) => {
  test.setTimeout(90000)
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  const { dialog, name } = await openAntigravityAccount(page)
  await name.fill('Personal Google')
  await dialog.getByRole('radiogroup', { name: 'Connection' }).getByRole('radio', { name: /^Google account/ }).click()
  await expect(dialog.getByText(termsNotice, { exact: true })).toBeVisible()
  await expect(dialog.getByRole('checkbox')).toHaveCount(0)
  const start = dialog.getByRole('button', { name: /Continue to sign-in/ })
  await expect(start).toBeEnabled()
  await captureAntigravity(page, testInfo, 'terms')

  // Nothing starts before the owner continues.
  expect((await workspace.api('/api/accounts')).signIn ?? null).toBeNull()
  await start.click()

  const flow = page.getByRole('dialog', { name: 'Connect your Google account' })
  const link = flow.getByRole('link', { name: /Open Google sign-in/ })
  await expect(link).toHaveAttribute('href', /^https:\/\/accounts\.google\.com\/o\/oauth2\/auth\?/)
  await flow.getByLabel('Google authorization code').fill('4/synthetic-browser-code')
  await flow.getByRole('button', { name: 'Finish sign-in', exact: true }).click()
  await expect.poll(async () => {
    const { accounts } = await workspace.api('/api/accounts')
    return accounts.find((a: { name: string }) => a.name === 'Personal Google')
  }, { timeout: 30000 }).toMatchObject({
    provider: 'antigravity',
    email: 'fixture.user@gmail.com',
    modelProvider: 'google',
    modelProviderName: 'Google account',
    state: 'ready',
  })
  const accountRow = page.getByRole('region', { name: 'Antigravity accounts' }).getByRole('button', { name: /^Personal Google,/ })
  await expect(accountRow).toBeVisible()
  await expect(flow).toHaveCount(0)
  await accountRow.click()
  const details = page.getByRole('dialog', { name: 'Personal Google' })
  const useForRuns = details.getByRole('switch', { name: /Use for new runs/ })
  await useForRuns.click()
  await expect(details.getByText('Turn on Use for new runs to check this account’s quota.')).toBeVisible()
  await useForRuns.click()
  await expect(details.getByText('Use Check usage now in Connections to check this Google account’s quota.')).toBeVisible()
  await details.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await page.getByRole('button', { name: 'Check usage now' }).click()
  const bars = accountRow.getByRole('progressbar')
  await expect(bars).toHaveCount(2, { timeout: 20000 })
  await expect(bars.nth(0)).toHaveAccessibleName('Personal Google 5-hour window · Gemini Models remaining')
  await expect(bars.nth(0)).toHaveAttribute('aria-valuenow', '100')
  await expect(bars.nth(1)).toHaveAccessibleName('Personal Google Weekly · Gemini Models remaining')
  await expect(bars.nth(1)).toHaveAttribute('aria-valuenow', '75')
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 900 })
    const fiveHourBar = bars.nth(0).locator('..')
    await expect(fiveHourBar.getByText('5 h', { exact: true })).toBeVisible()
    await expect(fiveHourBar.getByText('100% left', { exact: true })).toBeVisible()
    const weeklyBar = bars.nth(1).locator('..')
    await expect(weeklyBar.getByText('Week', { exact: true })).toBeVisible()
    await expect(weeklyBar.getByText('75% left', { exact: true })).toBeVisible()
  }

  await accountRow.click()
  await expect(details.getByText('Weekly · Gemini Models')).toBeVisible()
  await expect(details.getByRole('progressbar', { name: 'Personal Google Weekly · Gemini Models remaining' })).toHaveAttribute('aria-valuenow', '75')
  await expect(details.getByText('5-hour window · Claude and GPT models')).toBeVisible()
  await expect(details.getByText(/\bResets\s+\S/)).toHaveCount(2)

  // Reconnecting a Google account signs in again directly, without a key form.
  await details.getByRole('button', { name: 'Reconnect', exact: true }).click()
  await expect(flow.getByRole('link', { name: /Open Google sign-in/ })).toBeVisible()
  await expect(page.getByRole('dialog', { name: 'Replace API key' })).toHaveCount(0)
  await expect.poll(async () => (await workspace.api('/api/accounts')).signIn).toMatchObject({ provider: 'antigravity', state: 'pending' })
  await flow.getByRole('button', { name: 'Cancel sign-in' }).click()
  await expect(flow).toHaveCount(0)
  await expect(accountRow).toBeVisible()
  expect(errors).toEqual([])
})

test('Antigravity composes Google Cloud credentials with their project and region', async ({ page, workspace }) => {
  test.setTimeout(90000)
  const { dialog, name } = await openAntigravityAccount(page)
  await name.fill('Vertex project')
  await dialog.getByRole('radiogroup', { name: 'Connection' }).getByRole('radio', { name: /^Google Cloud credentials/ }).click()
  const save = dialog.getByRole('button', { name: 'Save credentials' })
  await expect(save).toBeDisabled()
  const serviceAccount = {
    type: 'service_account',
    project_id: 'synthetic-browser-project',
    private_key: '-----BEGIN PRIVATE KEY-----\nsynthetic-browser-private-key\n-----END PRIVATE KEY-----\n',
    client_email: 'agent@synthetic-browser-project.iam.gserviceaccount.com',
  }
  const credentials = dialog.getByRole('textbox', { name: 'Credentials JSON' })
  await credentials.fill(JSON.stringify(serviceAccount))
  await expect(save).toBeEnabled()

  const picker = dialog.getByLabel('Or choose the file')
  await picker.evaluate((input: HTMLInputElement) => {
    const transfer = new DataTransfer()
    transfer.items.add(new File([], 'unreadable.json'))
    input.files = transfer.files
    input.files[0]!.text = () => new Promise<string>((_, reject) => {
      input.addEventListener('read-failed', () => reject(new Error('Read failed')), { once: true })
    })
    input.dispatchEvent(new Event('change', { bubbles: true }))
  })
  await expect(credentials).toHaveValue('')
  await expect(save).toBeDisabled()
  await picker.dispatchEvent('read-failed')
  await expect(dialog.getByRole('alert')).toContainText('Could not read the file')
  await expect(save).toBeDisabled()

  await picker.setInputFiles({ name: 'project.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(serviceAccount)) })
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  // The project defaults to the one the file names.
  await expect(dialog.getByLabel('Project', { exact: true })).toHaveAttribute('placeholder', 'synthetic-browser-project')
  await dialog.getByLabel('Region', { exact: true }).fill('us-central1')
  await save.click()
  await expect(dialog).toHaveCount(0)
  const accounts = (await workspace.api('/api/accounts')).accounts
  expect(accounts.find((a: { name: string }) => a.name === 'Vertex project')).toMatchObject({
    provider: 'antigravity',
    modelProvider: 'google-cloud',
    modelProviderName: 'Google Cloud',
    state: 'ready',
  })
  expect(JSON.stringify(accounts)).not.toContain('synthetic-browser-private-key')
  // The saved account's catalog includes the Google Cloud models.
  const catalog = await workspace.api('/api/antigravity/models')
  expect(catalog.models.find((m: { model: string }) => m.model === 'claude-sonnet-4-6-thinking')).toMatchObject({ description: 'Via Google Cloud' })
})
