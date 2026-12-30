import type { Page } from '@playwright/test'
import type { Workspace } from './fixtures'
import { Buffer } from 'node:buffer'
import { readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { connectClaude, limits, seedCodexAccount } from './accounts'
import {
  createAgent,
  expect,
  expectPanelStatus,
  expectSingleScroll,
  grantFullAccess,
  openAgentSection,
  saveAgent,
  signIn,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectHelp } from './help'
import { filList, showWholeFil } from './navigation'
import { runSchedule, scheduleDefinition } from './schedule-fixture'

let existingAccountIds: Set<string>
let existingChatIds: Set<string>

test.beforeEach(async ({ workspace }) => {
  // Independent scenarios share durable data, not an HTTP request budget.
  await workspace.restart()
  const planSettings = await workspace.api('/api/settings/chat-plan')
  await workspace.api('/api/settings/chat-plan', 'PUT', { ...planSettings, enabled: true })

  existingAccountIds = new Set((await workspace.api('/api/accounts')).accounts.map((account: { id: string }) => account.id))
  existingChatIds = new Set(workspace.service.store.list('chats').map(chat => chat.id))
})

test.afterEach(async ({ workspace }) => {
  // Stop new foreground and background admission before waiting for existing
  // leases. A title request can otherwise take a Codex slot between the poll
  // and account removal.
  const createdAccounts = (await workspace.api('/api/accounts')).accounts.filter((account: { id: string }) => !existingAccountIds.has(account.id))
  for (const account of createdAccounts) {
    await workspace.api(`/api/accounts/${account.id}`, 'PUT', {
      revision: account.revision,
      settings: { name: account.name, enabled: false, maxConcurrentRuns: account.maxConcurrentRuns },
    })
  }

  // The application is worker-scoped, but these accounts and requests belong to
  // one scenario. Stop its pending work before releasing its account leases.
  for (const chat of workspace.service.store.list('chats')) {
    if (!existingChatIds.has(chat.id))
      await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  }

  await expect.poll(async () => {
    const { accounts } = await workspace.api('/api/accounts')
    return accounts.filter((account: { id: string }) => !existingAccountIds.has(account.id))
      .flatMap((account: { activeChatIds: string[] }) => account.activeChatIds)
  }, { timeout: 15000 }).toEqual([])

  const { accounts } = await workspace.api('/api/accounts')
  for (const account of accounts) {
    if (!existingAccountIds.has(account.id))
      await workspace.api(`/api/accounts/${account.id}`, 'DELETE')
  }
})

async function ensureClaude(workspace: Workspace) {
  if (!(await workspace.api('/api/accounts')).accounts.some((account: { provider: string }) => account.provider === 'claude'))
    expect((await connectClaude(workspace)).state).toBe('complete')
}

async function startSpendLimitChat(workspace: Workspace, text: string) {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const messageId = crypto.randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: messageId, text: `${text} fixture:spend-limit`, provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.accountWaitReason, { timeout: 30000 }).toContain('Usage exhausted.')
  return { chat, messageId }
}

async function completePlan(workspace: Workspace, text: string) {
  await ensureClaude(workspace)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const initial = crypto.randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: initial,
    text: `fixture:plan-turn ${text}`,
    provider: 'claude',
    plan: true,
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
  return { chat, initial }
}

test('a Claude spend limit waits automatically and appears once in the real conversation', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  expect((await connectClaude(workspace, 'Quota test', 'fixture-code:quota@example.test')).state).toBe('complete')
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Corrige le dialogue de révocation.', provider: 'claude' })
  try {
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.accountWaitReason, { timeout: 30000 }).toContain('Usage exhausted.')
    await page.setViewportSize({ width: 390, height: 844 })
    await page.emulateMedia({ colorScheme: 'dark' })
    await signIn(page, `/chats/${chat.id}`)
    const card = page.getByRole('status', { name: 'Coding agent quota reached' })
    await expect(card).toBeVisible()
    await expect(card).toHaveCount(1)
    await expect(card.getByText('Work resumes automatically when an account is available.')).toBeVisible()
    await expect(page.locator('.chat-notice')).toHaveCount(0)
    await expect(page.locator('.agent-working')).toHaveCount(0)
    const raw = page.getByText(/^You've hit your individual spend limit/)
    await expect(raw).toBeHidden()
    await expectSingleScroll(page)
    await page.screenshot({ path: testInfo.outputPath('quota-web-mobile-dark.png'), animations: 'disabled' })
    await card.getByText('Technical details', { exact: true }).click()
    await expect(raw).toBeVisible()
    await expect(raw).toHaveCount(1)
    await page.screenshot({ path: testInfo.outputPath('quota-web-details.png'), animations: 'disabled' })
    await card.getByText('Technical details', { exact: true }).click()
    await page.emulateMedia({ colorScheme: 'light' })
    await page.screenshot({ path: testInfo.outputPath('quota-web-mobile-light.png'), animations: 'disabled' })
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.emulateMedia({ colorScheme: 'dark' })
    await page.screenshot({ path: testInfo.outputPath('quota-web-desktop-dark.png'), animations: 'disabled' })
    await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
    await expectPanelStatus(page, /^Paused$/)
    // Screen readers hear the new status through the header's mounted live region.
    await expect(page.locator('.chat-header .sr-only[role="status"]')).toHaveText('Paused')
    await expect(card.getByText('Work resumes automatically when an account is available.')).toBeVisible()
    await expect(card.getByRole('button', { name: 'Resume conversation', exact: true })).toHaveCount(0)
    await card.getByRole('link', { name: 'Manage accounts' }).click()
    await expect(page).toHaveURL(/\/connections$/)
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  }
})

for (const initial of ['unavailable', 'error'] as const) {
  test(`quota alternatives recover from an initially ${initial} response without reopening the conversation`, async ({ page, workspace }) => {
    test.setTimeout(60000)
    await connectClaude(workspace, `Quota alternatives ${initial}`, `fixture-code:alternatives-${initial}@example.test`)
    await seedCodexAccount(workspace, 'Available alternative', limits(10, 20))
    await workspace.api('/api/accounts/refresh', 'POST')
    const { chat } = await startSpendLimitChat(workspace, 'Preserve my request.')
    await useRelayForHttpMocks(page)
    let attempts = 0
    let alternativesAvailable = false
    const { promise: initialReads, resolve: releaseInitialReads } = Promise.withResolvers<void>()
    await page.route(`**/chats/${chat.id}/coding-agent`, async (route) => {
      attempts++
      const offerAlternatives = alternativesAvailable

      // A stream refresh may abort a read. Its replacement needs the same initial response.
      await initialReads

      if (offerAlternatives) {
        await route.continue()
        return
      }

      if (initial === 'error') {
        await route.fulfill({ status: 500, json: { error: 'Alternatives temporarily unavailable.' } })
        return
      }

      const response = await route.fetch()
      await route.fulfill({ response, json: { ...await response.json(), choices: [] } })
    })
    try {
      await signIn(page, `/chats/${chat.id}`)
      const card = page.getByRole('status', { name: 'Coding agent quota reached' })
      await expect(card).toBeVisible()
      await expect.poll(() => attempts).toBeGreaterThan(0)

      // Replace an in-flight read while the quota snapshot refreshes.
      const readsBeforeRefresh = attempts
      workspace.service.store.event(chat.id, 'diagnostic', 'Quota alternatives fixture refresh')
      await expect.poll(() => attempts).toBeGreaterThan(readsBeforeRefresh)
      await expect(card.getByText('Checking alternatives…')).toBeVisible()
      releaseInitialReads()

      if (initial === 'error') {
        await expect(card.getByRole('alert')).toHaveText('Alternatives temporarily unavailable.')
      }
      else {
        await expect(card.getByText('Checking alternatives…')).toBeHidden()
        await expect(card.getByRole('button', { name: 'Continue with Codex', exact: true })).toHaveCount(0)
        await expect(card.getByRole('alert')).toHaveCount(0)
      }

      const initialRequests = attempts
      alternativesAvailable = true
      await expect(card.getByRole('button', { name: 'Continue with Codex', exact: true })).toBeVisible({ timeout: 15000 })
      expect(attempts).toBeGreaterThan(initialRequests)
      await expect(card.getByRole('alert')).toHaveCount(0)
    }
    finally {
      releaseInitialReads()
      await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
    }
  })
}

test('a quota switch response does not restart alternatives polling after leaving the conversation', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await connectClaude(workspace, 'Leaving quota switch', 'fixture-code:leaving-switch@example.test')
  await seedCodexAccount(workspace, 'Available while leaving', limits(10, 20))
  await workspace.api('/api/accounts/refresh', 'POST')
  const { chat } = await startSpendLimitChat(workspace, 'Keep this request.')
  await useRelayForHttpMocks(page)
  const { promise: switchResponse, resolve: releaseSwitch } = Promise.withResolvers<void>()
  let reads = 0
  let switchDelivered = false
  await page.route(`**/chats/${chat.id}/coding-agent`, async (route) => {
    if (route.request().method() === 'POST') {
      await switchResponse
      await route.fulfill({ json: {} })
      switchDelivered = true
      return
    }

    reads++
    await route.continue()
  })
  try {
    await page.setViewportSize({ width: 1440, height: 900 })
    await signIn(page, `/chats/${chat.id}`)
    const card = page.getByRole('status', { name: 'Coding agent quota reached' })
    await card.getByRole('button', { name: 'Continue with Codex', exact: true }).click()
    await expect(card.getByText('Switching to Codex…', { exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Fil', exact: true }).first().click()
    await expect(card).toHaveCount(0)
    const readsAfterLeaving = reads
    releaseSwitch()
    await expect.poll(() => switchDelivered).toBe(true)
    // Observe longer than the five-second polling period, including real HTTP.
    await page.waitForTimeout(5500)
    expect(reads).toBe(readsAfterLeaving)
  }
  finally {
    releaseSwitch()
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  }
})

test('the quota card continues the pending request with Codex once, preserving files and history', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  await connectClaude(workspace, 'Exhausted for switching', 'fixture-code:switch-running@example.test')
  await seedCodexAccount(workspace, 'Available', limits(10, 20))
  await workspace.api('/api/accounts/refresh', 'POST')
  const { chat, messageId } = await startSpendLimitChat(workspace, 'Inspect the workspace and preserve my work.')
  const before = (await workspace.api(`/api/chats/${chat.id}`)).execution
  const marker = path.join(before.workspace, 'keep-quota-work.txt')
  await writeFile(marker, 'Work done before quota')
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  const followupId = crypto.randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: followupId, text: 'Keep this follow-up paused', mode: 'queue' })
  await signIn(page, `/chats/${chat.id}`)
  const card = page.getByRole('status', { name: 'Coding agent quota reached' })
  const continueButton = card.getByRole('button', { name: 'Continue with Codex', exact: true })
  await expect(continueButton).toBeVisible()
  for (const [width, theme] of [[390, 'dark'], [390, 'light'], [1440, 'dark']] as const) {
    await page.setViewportSize({ width, height: 900 })
    await page.emulateMedia({ colorScheme: theme })
    await expectSingleScroll(page)
    await page.screenshot({ path: testInfo.outputPath(`quota-switch-${width}-${theme}.png`), animations: 'disabled' })
  }

  await continueButton.click()
  await expect.poll(async () => {
    const current = await workspace.api(`/api/chats/${chat.id}`)
    return current.execution?.snapshot.agent.provider === 'codex' && current.execution.status === 'succeeded'
  }, { timeout: 30000 }).toBe(true)
  const after = await workspace.api(`/api/chats/${chat.id}`)
  expect(after.execution.chatId).toBe(before.chatId)
  expect(after.execution.workspace).toBe(before.workspace)
  expect(after.paused).toBe(true)
  expect(after.messages.find((m: { id: string }) => m.id === followupId)?.status).toBe('queued')
  expect(after.execution.chatExecution.messageId).toBe(messageId)
  expect(await readFile(marker, 'utf8')).toBe('Work done before quota')
  expect(workspace.service.store.chatMessages(chat.id).filter((m: { id: string }) => m.id === messageId)).toHaveLength(1)
  const codexPicker = page.getByRole('button', { name: /^Agent, model, reasoning and speed: Codex/ })
  await expect(codexPicker).toBeVisible()
  await expect(card).toHaveCount(0)
  await page.reload()
  await expect(codexPicker).toBeVisible()
  await expect(card).toHaveCount(0)
})

test('an agent’s fallback takes over an exhausted model, and the conversation can go back', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  await connectClaude(workspace, 'Exhausted first model', 'fixture-code:switch-running@example.test')
  await seedCodexAccount(workspace, 'Fallback account', limits(10, 20))
  await workspace.api('/api/accounts/refresh', 'POST')
  const agent = workspace.service.agent({ name: 'Two models', provider: 'claude' })

  await useRelayForHttpMocks(page)
  await signIn(page, `/agents/${agent.id}`)
  await openAgentSection(page, 'Model')
  const section = page.getByRole('region', { name: 'Model', exact: true })
  const toggle = section.getByRole('switch', { name: 'Fallback model', exact: true })
  const picker = section.getByRole('button', { name: /^Fallback agent, model, reasoning and speed/ })
  await expect(toggle).not.toBeChecked()
  await expect(picker).toHaveCount(0)
  await expectHelp(section, 'Fallback model', 'New conversations start on the first model.')
  await toggle.click()
  await expect(picker).toHaveAccessibleName(/: Codex/)
  await expect(picker).toBeEnabled()
  for (const [width, theme] of [[1440, 'light'], [390, 'dark']] as const) {
    await page.setViewportSize({ width, height: 900 })
    await page.emulateMedia({ colorScheme: theme })
    await picker.scrollIntoViewIfNeeded()
    await expectSingleScroll(page)
    await page.screenshot({ path: testInfo.outputPath(`fallback-setting-${width}-${theme}.png`), animations: 'disabled' })
  }

  await saveAgent(page)
  expect((await workspace.api(`/api/agents/${agent.id}`)).fallback).toMatchObject({ provider: 'codex' })

  const chat = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Inspect the workspace. fixture:spend-limit' })
  const provider = async () => {
    const { execution } = await workspace.api(`/api/chats/${chat.id}`)
    return execution?.status === 'succeeded' && execution.snapshot.agent.provider
  }

  await expect.poll(provider, { timeout: 30000 }).toBe('codex')

  await page.goto(workspacePath(`/chats/${chat.id}`))
  const notice = page.getByTestId('chat-fallback')
  await expect(notice.getByText('Continuing on Codex', { exact: true })).toBeVisible()
  await expect(notice.getByRole('status')).toHaveText('Claude Code reached its usage limit.')
  await expect(page.getByRole('status', { name: 'Coding agent quota reached' })).toHaveCount(0)
  for (const [width, theme] of [[1440, 'light'], [390, 'dark']] as const) {
    await page.setViewportSize({ width, height: 900 })
    await page.emulateMedia({ colorScheme: theme })
    await expectSingleScroll(page)
    const back = notice.getByRole('button', { name: 'Return to Claude Code', exact: true })
    // One part: two would be laid out a gap apart.
    await expect(back.locator('span').first()).toHaveText(width > 900 ? 'Return to Claude Code' : 'Return', { useInnerText: true })
    await page.screenshot({ path: testInfo.outputPath(`fallback-chat-${width}-${theme}.png`), animations: 'disabled' })
  }

  await notice.getByRole('button', { name: 'Return to Claude Code', exact: true }).click()
  await expect(notice.getByRole('status')).toHaveText('Your next message returns to Claude Code.')
  await expect(notice.getByRole('button')).toHaveCount(0)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await expect(composer).toBeFocused()
  await composer.fill('Go on with the first model.')
  // Its answer is lost: the message stays in the composer.
  await page.route(`**/chats/${chat.id}/messages`, async (route) => {
    await route.fetch()
    await route.abort('failed')
  }, { times: 1 })
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  const sent = () => workspace.service.store.chatMessages(chat.id)
    .filter((message: { text: string }) => message.text === 'Go on with the first model.')
  await expect.poll(() => sent().length, { timeout: 15000 }).toBe(1)

  // Claude Code still has no usage left: the conversation moves again, and the next message
  // stays there until someone chooses to go back once more.
  await expect.poll(provider, { timeout: 30000 }).toBe('codex')
  await expect(notice.getByRole('status')).toHaveText('Claude Code reached its usage limit.')
  await expect(notice.getByRole('button', { name: 'Return to Claude Code', exact: true })).toBeVisible()

  // Sent again after the move, it is still the same message.
  await expect(composer).toHaveValue('Go on with the first model.')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(composer).toHaveValue('')
  expect(sent()).toHaveLength(1)
  expect(await provider()).toBe('codex')

  // A queued message for another model hides the notice while it runs. The same move, shown
  // again, keeps what was chosen since.
  const chosen = notice.getByRole('status')
  await notice.getByRole('button', { name: 'Return to Claude Code', exact: true }).click()
  await expect(chosen).toHaveText('Your next message returns to Claude Code.')
  const { codingAgentFallback } = workspace.service.store.run(chat.id)!
  expect(codingAgentFallback).toBeTruthy()
  const show = async (move: unknown, title: string) => {
    workspace.service.store.updateRun(chat.id, { codingAgentFallback: move })
    // The fixture writes from another process: a change of the server itself reaches the page.
    const { revision } = await workspace.api(`/api/chats/${chat.id}`)
    await workspace.api(`/api/chats/${chat.id}`, 'PUT', { title, revision })
  }

  await show(null, 'On another model')
  await expect(notice).toHaveCount(0)
  await show(codingAgentFallback, 'Back on the fallback')
  await expect(chosen).toHaveText('Your next message returns to Claude Code.')

  // A message still sending its file when the conversation moves goes with it.
  const upload = Promise.withResolvers<void>()
  await page.route(`**/chats/${chat.id}/attachments/**`, async (route) => {
    await upload.promise
    await route.continue()
  }, { times: 1 })
  await page.getByLabel('Attach files').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('Notes') })
  await composer.fill('Read this file.')
  const uploading = page.waitForRequest(request => request.url().includes(`/chats/${chat.id}/attachments/`))
  const posted = page.waitForRequest(request => request.method() === 'POST' && request.url().endsWith(`/chats/${chat.id}/messages`))
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await uploading
  const { from } = codingAgentFallback as { from: { at: number } }
  await show({ ...codingAgentFallback!, from: { ...from, at: from.at + 1 } }, 'Moved during the upload')
  await expect(chosen).toHaveText('Claude Code reached its usage limit.')
  upload.resolve()
  expect((await posted).postDataJSON()).toMatchObject({ text: 'Read this file.', provider: '', model: '' })
  await expect(composer).toHaveValue('')

  // Removing the fallback is said to the server, which keeps one that is only left out.
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await openAgentSection(page, 'Model')
  await expect(toggle).toBeChecked()
  await toggle.click()
  await expect(picker).toHaveCount(0)
  await saveAgent(page)
  expect((await workspace.api(`/api/agents/${agent.id}`)).fallback).toBeUndefined()
})

test('a new fallback starts on a coding agent connected since the last check', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Checks again', provider: 'opencode', model: 'auto/cat-jam-free' })
  await signIn(page, `/agents/${agent.id}`)
  await openAgentSection(page, 'Model')
  const section = page.getByRole('region', { name: 'Model', exact: true })
  const toggle = section.getByRole('switch', { name: 'Fallback model', exact: true })
  const picker = section.getByRole('button', { name: /^Fallback agent, model, reasoning and speed/ })
  await toggle.click()
  await expect(picker).toHaveAccessibleName(/: Codex/)
  await toggle.click()
  await expect(picker).toHaveCount(0)

  await connectClaude(workspace, 'Connected meanwhile')
  await toggle.click()
  await expect(picker).toHaveAccessibleName(/: Claude Code/)
})

for (const state of ['queued', 'failed'] as const) {
  test(`a ${state} quota switches the same request through the API and rejects stale identities`, async ({ workspace }) => {
    test.setTimeout(120000)
    await connectClaude(workspace, `Initially available ${state}`, `fixture-code:${state}@example.test`)
    const codex = await seedCodexAccount(workspace, 'Available', limits(10, 20))
    await workspace.api('/api/accounts/refresh', 'POST')
    const chat = await workspace.api('/api/chats', 'POST', {})
    if (state === 'queued') {
      const accounts = await workspace.api('/api/accounts')
      for (const claude of accounts.accounts.filter((a: { provider: string }) => a.provider === 'claude'))
        workspace.service.store.saveAccountFixture({ ...workspace.service.store.accountFixture(claude.id), exhausted: { at: Date.now(), model: '', usage: null } })
    }

    const messageId = crypto.randomUUID()
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: messageId, text: 'Preserve this request', provider: 'claude' })
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe(state === 'queued' ? 'queued' : 'succeeded')
    const before = (await workspace.api(`/api/chats/${chat.id}`)).execution
    if (state === 'queued') {
      await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.accountWaitReason).toContain('account with available usage.')
    }
    else {
      workspace.service.store.updateRun(chat.id, { status: 'failed', error: 'Account usage is exhausted.' })
      workspace.service.store.event(chat.id, 'turn.failed', 'Account usage is exhausted.', { type: 'turn.failed', error: { code: 'usage_limit_reached', message: 'Account usage is exhausted.' } })
    }

    const endpoint = `/api/chats/${chat.id}/coding-agent`
    const options = await workspace.api(endpoint)
    expect(options.choices.map((c: { provider: string }) => c.provider)).toEqual(['codex'])
    const request = {
      chatId: chat.id,
      turnId: options.turnId,
      requestId: crypto.randomUUID(),
      provider: 'codex',
    }
    await expect(workspace.api(endpoint, 'POST', { ...request, turnId: 'stale-turn' })).rejects.toThrow()
    await workspace.api(endpoint, 'POST', request)
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.snapshot.agent.provider, { timeout: 30000 }).toBe('codex')
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
    await workspace.api(`/api/accounts/${codex.id}`, 'PUT', { revision: codex.revision, settings: { name: codex.name, enabled: false, maxConcurrentRuns: codex.maxConcurrentRuns } })
    await workspace.api(endpoint, 'POST', request)
    const after = await workspace.api(`/api/chats/${chat.id}`)
    expect(after.execution.chatId).toBe(before.chatId)
    expect(after.execution.chatExecution.messageId).toBe(messageId)
    expect(after.execution.snapshot.agent.provider).toBe('codex')
    expect(after.codingAgentSwitch).toBeNull()
  })
}

test('a saved quota failure really resumes its session from the inline card', async ({ page, workspace }) => {
  test.setTimeout(120000)
  expect((await connectClaude(workspace, 'Resume quota test', 'fixture-code:resume-quota@example.test')).state).toBe('complete')
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Inspect the saved workspace', provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
  const before = (await workspace.api(`/api/chats/${chat.id}`)).execution
  const message = 'You\'ve hit your individual spend limit · your weekly limit resets 3pm (UTC)'
  // A saved structured failure keeps its real prepared session and workspace.
  workspace.service.store.updateRun(chat.id, { status: 'failed', error: message, resumeAvailable: true })
  workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, paused: true })
  workspace.service.store.event(chat.id, 'turn.failed', message, { type: 'turn.failed', error: { message } })
  workspace.service.store.event(chat.id, 'status', 'failed')
  await signIn(page, `/chats/${chat.id}`)
  const card = page.getByRole('status', { name: 'Coding agent quota reached' })
  await expect(card).toBeVisible()
  await expect(page.locator('.chat-notice')).toHaveCount(0)
  await card.getByRole('button', { name: 'Resume conversation', exact: true }).click()
  await expect.poll(async () => {
    const current = await workspace.api(`/api/chats/${chat.id}`)
    return current.execution?.status === 'succeeded' && current.execution.resumeCount > (before.resumeCount ?? 0) && !current.paused
  }, { timeout: 30000 }).toBe(true)
  const after = (await workspace.api(`/api/chats/${chat.id}`)).execution
  expect(after.sessionId).toBe(before.sessionId)
  expect(after.workspace).toBe(before.workspace)
  await expect(card).toHaveCount(0)
  await expect(page.locator('.chat-notice')).toHaveCount(0)
  await expect(page.getByText(/^You've hit your individual spend limit/)).toHaveCount(0)
})

test('Claude agents, chats, questions and scheduled work run on a connected Claude account', async ({ page, workspace }, testInfo) => {
  // Start this independent questionnaire journey with a fresh request budget.
  await workspace.restart()
  test.setTimeout(120000)
  expect((await connectClaude(workspace)).state).toBe('complete')
  await signIn(page, '/agents')
  await page.getByRole('link', { name: 'New agent', exact: true }).click()
  await page.getByLabel('Name', { exact: true }).fill('Claude engineer')
  await grantFullAccess(page)
  await openAgentSection(page, 'Model')
  await page.getByRole('button', { name: /^Agent, model, reasoning and speed/ }).click()
  const agentMenu = page.getByRole('dialog', { name: 'Agent & model' })
  await agentMenu.getByRole('radio', { name: 'Claude Code', exact: true }).click()
  await agentMenu.getByRole('radio', { name: 'Sonnet', exact: true }).click()
  await agentMenu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(page.getByRole('button', { name: /^Agent, model, reasoning and speed: Claude Code · Sonnet/ })).toBeVisible()
  await createAgent(page)
  const agent = (await workspace.api('/api/agents')).find((a: { name: string }) => a.name === 'Claude engineer')
  expect(agent.provider).toBe('claude')
  const chat = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Inspect this workspace' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')
  const first = await workspace.api(`/api/chats/${chat.id}`)
  expect(first.execution.summary).toContain('Claude fixture completed')
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Continue reviewing' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.resumeCount, { timeout: 20000 }).toBeGreaterThan(0)
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await expect(page.getByText('Claude fixture completed', { exact: true })).toHaveCount(2)
  await expectSingleScroll(page)
  await page.setViewportSize({ width: 390, height: 844 })
  await expectSingleScroll(page)
  await page.screenshot({ path: testInfo.outputPath('claude-chat-mobile.png') })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'fixture:cairn-question' })
  await expect.poll(async () => {
    const detail = await workspace.api(`/api/chats/${chat.id}`)
    if (detail.execution?.error)
      throw new Error(detail.execution.error)
    return detail.questions?.filter((q: { status: string }) => q.status === 'pending').length
  }, { timeout: 20000 }).toBe(1)
  const question = (await workspace.api(`/api/chats/${chat.id}`)).questions.find((q: { status: string }) => q.status === 'pending')
  await workspace.api(`/api/chats/${chat.id}/questions/${question.id}/answer`, 'POST', { id: crypto.randomUUID(), answers: { approach: { selected: ['small'], comment: 'Keep it focused' } } })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).questions.find((q: { id: string }) => q.id === question.id)?.status).toBe('answered')
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')

  const definition = scheduleDefinition('Claude scheduled work', agent.id, 'Review the workspace')
  // Keep the next automatic tick outside this manual run.
  const hour = (new Date().getUTCHours() + 6) % 24
  definition.trigger = { type: 'clock', cron: `0 ${hour} * * *`, timezone: 'UTC' }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  try {
    const scheduled = await runSchedule(workspace, rule)
    await expect.poll(async () => (await workspace.api(`/api/chats/${scheduled.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')
    const completed = (await workspace.api(`/api/chats/${scheduled.id}`)).execution
    const account = (await workspace.api('/api/accounts')).accounts.find((a: { id: string }) => a.id === completed.accountId)
    expect(account?.provider).toBe('claude')
  }
  finally {
    await workspace.api(`/api/hook-rules/${rule.id}`, 'DELETE')
  }
})

test('switching coding agents preserves one chat, context and provider selection after reload', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  await seedCodexAccount(workspace, 'Provider switching', limits(10, 20))
  await workspace.api('/api/accounts/refresh', 'POST')
  await ensureClaude(workspace)
  await signIn(page, '/connections')
  await expect(page.getByRole('region', { name: 'Claude Code accounts' })).toBeVisible({ timeout: 30000 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Preserve the existing design. Work on this conversation.' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  const first = await workspace.api(`/api/chats/${chat.id}`)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await page.getByRole('textbox', { name: 'Message', exact: true }).focus()
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  const menu = page.getByRole('dialog', { name: 'Agent & model' })
  await picker.click()
  await expect(menu.getByRole('radio', { name: 'Codex', exact: true })).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('radio', { name: 'Claude Code', exact: true }).click()
  await expect(menu.getByText('Starts a new session with this chat’s context.', { exact: true })).toBeVisible()
  await expectHelp(menu, 'the new session', 'The next message starts a new Claude Code session')
  // Claude's own "default" alias is merged into one card with its resolved model name.
  await expect(menu.getByRole('radio', { name: 'Default (recommended)', exact: true })).toHaveCount(0)
  await expect(menu.getByRole('radio', { name: 'Opus Fixture (1M context)', exact: true })).toHaveAccessibleDescription('Opus with 1M context · Best for everyday tasks')
  await expect(menu.getByRole('radio', { name: 'Opus Fixture (1M context)', exact: true })).toHaveAttribute('aria-checked', 'true')
  // The picker value names the model and effort behind the default, not the alias.
  await expect(picker).toHaveAccessibleName('Agent, model, reasoning and speed: Claude Code · Opus Fixture (1M context) · Medium reasoning')
  await menu.getByRole('radio', { name: 'Sonnet', exact: true }).click()
  await expect(menu.getByRole('radiogroup', { name: 'Reasoning' })).toBeVisible()
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(menu).toHaveCount(0)
  for (const width of [1440, 390, 320]) {
    await page.setViewportSize({ width, height: width === 320 ? 600 : 900 })
    await expectSingleScroll(page)
    await expect(page.getByRole('button', { name: 'Collapse composer' })).toBeInViewport()
    await expect(picker).toBeInViewport()
    await page.screenshot({ path: testInfo.outputPath(`chat-provider-${width}.png`), animations: 'disabled' })
    await picker.click()
    await expect(menu.getByRole('radio', { name: 'Sonnet', exact: true })).toBeInViewport()
    const bounds = await menu.boundingBox()
    expect(bounds!.x).toBeGreaterThanOrEqual(0)
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(width + 1)
    await page.screenshot({ path: testInfo.outputPath(`chat-provider-menu-${width}.png`), animations: 'disabled' })
    await page.keyboard.press('Escape')
    await expect(menu).toHaveCount(0)
  }

  await page.getByLabel('Message', { exact: true }).fill('Continue with Claude using the previous decisions.')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(async () => {
    const detail = await workspace.api(`/api/chats/${chat.id}`)
    return detail.execution?.snapshot.agent.provider === 'claude' && detail.execution.status === 'succeeded'
  }).toBe(true)
  const second = await workspace.api(`/api/chats/${chat.id}`)
  expect(second.execution.chatId).toBe(first.execution.chatId)
  expect(second.execution.workspace).toBe(first.execution.workspace)
  expect(second.execution.chatExecution.context).toContain('Preserve the existing design')
  await page.reload()
  await page.getByRole('textbox', { name: 'Message', exact: true }).focus()
  await expect(picker).toHaveAccessibleName(/^Agent, model, reasoning and speed: Claude Code/)
  await picker.click()
  await expect(menu.getByRole('radio', { name: 'Claude Code', exact: true })).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('radio', { name: 'Codex', exact: true }).click()
  await page.keyboard.press('Escape')
  await page.getByLabel('Message', { exact: true }).fill('Return to Codex and keep the work.')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(async () => {
    const detail = await workspace.api(`/api/chats/${chat.id}`)
    return detail.execution?.snapshot.agent.provider === 'codex' && detail.execution.status === 'succeeded'
  }).toBe(true)
  const last = await workspace.api(`/api/chats/${chat.id}`)
  expect(last.execution.chatId).toBe(first.execution.chatId)
  expect(last.execution.chatExecution.context).toContain('Claude fixture completed')
  expect(workspace.service.store.chatMessages(chat.id)).toHaveLength(3)
})

test('an agent idle until its background build finishes says it is waiting, not working', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  await useRelayForHttpMocks(page)
  await ensureClaude(workspace)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'fixture:background-slow', provider: 'claude' })
  await signIn(page, `/chats/${chat.id}`)
  const waiting = page.locator('.agent-waiting')
  await expect(waiting).toBeVisible({ timeout: 20000 })
  await expect(waiting).toHaveAccessibleName('Waiting for a background task: Wait for build. The agent resumes when it finishes.')
  await expect(waiting.getByText('Wait for build', { exact: true })).toBeVisible()
  await expect(page.locator('.agent-working')).toHaveCount(0)
  await expectPanelStatus(page, /^Background task$/)
  await page.screenshot({ path: testInfo.outputPath('claude-background-wait.png'), animations: 'disabled' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')
  await expect(waiting).toHaveCount(0)
  await expect(page.getByText('Build checked and task finished', { exact: true })).toBeVisible()
})

test('Claude retries and warnings read as the engine reported them, not as failures', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  await useRelayForHttpMocks(page)
  await ensureClaude(workspace)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'fixture:engine-retry-slow', provider: 'claude' })
  await signIn(page, `/chats/${chat.id}`)
  const retry = page.locator('.chat-notice').filter({ hasText: 'Claude Code is retrying the request · attempt 1/10' })
  await expect(retry).toBeVisible({ timeout: 20000 })
  await expect(retry.getByText('Servers overloaded · HTTP 529 · next attempt after under a second')).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('claude-engine-retry.png'), animations: 'disabled' })

  // Once work continues the retry leaves the conversation; the engine's warning stays.
  await expect(page.getByText('Answered after the retries', { exact: true })).toBeVisible({ timeout: 20000 })
  await expect(retry).toHaveCount(0)
  const warning = page.locator('.chat-notice').filter({ hasText: 'Claude Code warning' })
  await expect(warning).toBeVisible()
  await expect(warning.getByText('Context is almost full.')).toBeVisible()
  await expect(page.getByText('The agent ran into an error')).toHaveCount(0)
  await page.screenshot({ path: testInfo.outputPath('claude-engine-warning.png'), animations: 'disabled' })
})

test('a Claude limit that stops requests waits for an account and shows the reported reset', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  expect((await connectClaude(workspace, 'Structured limit', 'fixture-code:structured-limit@example.test')).state).toBe('complete')
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'fixture:usage-limit', provider: 'claude' })
  try {
    // The provider's wording is not a known quota message: only the engine's report says so.
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.accountWaitReason, { timeout: 30000 }).toContain('Usage exhausted.')
    await signIn(page, `/chats/${chat.id}`)
    const card = page.getByRole('status', { name: 'Coding agent quota reached' })
    await expect(card).toBeVisible()
    const reset = await page.evaluate(() => new Date(1893499200000).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' }))
    await expect(card.getByText(/Reset announced:/)).toContainText(reset)
    await expect(page.locator('.chat-notice').filter({ hasText: '5-hour limit reached' })).toHaveCount(0)
    await page.screenshot({ path: testInfo.outputPath('claude-structured-limit.png'), animations: 'disabled' })
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  }
})

test('Claude default names follow available metadata without pinning the model', async ({ page, workspace }, testInfo) => {
  expect((await connectClaude(workspace, 'Default labels')).state).toBe('complete')
  await useRelayForHttpMocks(page)
  let displayName = 'Opus Fixture (1M context)'
  let description = 'Model recommended for your subscription'
  await page.route('**/claude/models', route => route.fulfill({
    json: {
      models: [
        {
          model: 'default',
          displayName,
          description,
          isDefault: true,
          hidden: false,
          defaultReasoningEffort: '',
          supportedReasoningEfforts: [],
        },
        {
          model: 'sonnet',
          displayName: 'Sonnet',
          description: '',
          isDefault: false,
          hidden: false,
          defaultReasoningEffort: '',
          supportedReasoningEfforts: [],
        },
      ],
      checkedAt: Date.now(),
      stale: false,
      error: '',
    },
  }))
  await signIn(page, '/agents/new')
  await page.getByLabel('Name', { exact: true }).fill('Claude default labels')
  await openAgentSection(page, 'Model')
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await picker.click()
  const menu = page.getByRole('dialog', { name: 'Agent & model' })
  await menu.getByRole('radio', { name: 'Claude Code', exact: true }).click()
  for (const [name, details] of [
    ['Opus Fixture (1M context)', 'Model recommended for your subscription'],
    ['Opus description', 'Opus description · Details'],
    ['claude-opus-fixture[1m]', ''],
    ['Default (recommended)', ''],
  ]) {
    displayName = name
    description = details
    await menu.getByRole('button', { name: 'Refresh models', exact: true }).click()
    const title = name.startsWith('Default') ? 'Claude Code default' : name
    const choice = menu.getByRole('radio', { name: title, exact: true })
    await expect(choice).toBeVisible()
    await menu.getByRole('radio', { name: 'Sonnet', exact: true }).click()
    await choice.click()
    await expect(choice).toHaveAttribute('aria-checked', 'true')
    await menu.getByRole('button', { name: 'Close', exact: true }).click()
    await expect(picker).toHaveAccessibleName(`Agent, model, reasoning and speed: Claude Code · ${name}`)
    await picker.click()
  }

  displayName = 'Opus Fixture (1M context)'
  await menu.getByRole('button', { name: 'Refresh models', exact: true }).click()
  await expect(menu.getByRole('radio', { name: 'Opus Fixture (1M context)', exact: true })).toHaveAttribute('aria-checked', 'true')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.screenshot({ path: testInfo.outputPath('claude-default-mobile-dark.png'), animations: 'disabled' })
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await createAgent(page)
  const saved = (await workspace.api('/api/agents')).find((agent: { name: string }) => agent.name === 'Claude default labels')
  expect(saved).toMatchObject({ provider: 'claude', model: '', reasoning: '' })
})

async function waitForClaudeModel(page: Page) {
  // Model discovery widens the picker and moves Plan between pointer targeting and click.
  await expect(page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })).toHaveAccessibleName(/Claude Code.*Opus Fixture/)
}

test('plan drafts keep their mode across conversation switches and reloads', async ({ page, workspace }) => {
  test.setTimeout(120000)
  await connectClaude(workspace, 'Draft restoration', 'fixture-code:plan-drafts@example.test')
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  for (const [chat, text] of [[first, 'Plan draft conversation'], [second, 'Ordinary draft conversation']] as const) {
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text, provider: 'claude' })
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
    await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  }

  await signIn(page, `/chats/${first.slug}`)
  const message = page.getByRole('textbox', { name: 'Message' })
  const toggle = page.getByRole('button', { name: 'Plan first' })
  const fil = filList(page)
  await expect(page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })).toHaveAccessibleName('Agent, model, reasoning and speed: Claude Code · Opus Fixture (1M context) · Medium reasoning')
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await message.fill('Inspect the saved Plan draft')
  await showWholeFil(page)
  await fil.locator(`[data-fil-key="chat:${second.id}"]`).getByRole('button', { name: /^Open “/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${second.slug}`))
  await expect(message).toHaveValue('')
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await message.fill('Implement the separate ordinary draft')
  await showWholeFil(page)
  await fil.locator(`[data-fil-key="chat:${first.id}"]`).getByRole('button', { name: /^Open “/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${first.slug}`))
  await expect(message).toHaveValue('Inspect the saved Plan draft')
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await page.reload()
  await expect(message).toHaveValue('Inspect the saved Plan draft')
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${first.id}`)).messages.find((m: { text: string }) => m.text === 'Inspect the saved Plan draft')?.plan).toBe(true)
  // Persistence can precede the live batch that moves this chat to the top of
  // Fil. Observe that batch before a pointer gesture can straddle the reorder.
  await expect(page.getByTestId('queued-message')).toContainText('Inspect the saved Plan draft')
  await expect(message).toHaveValue('')

  await showWholeFil(page)
  await expect(fil.getByRole('region', { name: 'Recent', exact: true }).locator('[data-fil-key]').first()).toHaveAttribute('data-fil-key', `chat:${first.id}`)
  await fil.locator(`[data-fil-key="chat:${second.id}"]`).getByRole('button', { name: /^Open “/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${second.slug}`))
  await expect(message).toHaveValue('Implement the separate ordinary draft')
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await page.reload()
  await expect(message).toHaveValue('Implement the separate ordinary draft')
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${second.id}`)).messages.find((m: { text: string }) => m.text === 'Implement the separate ordinary draft')).toMatchObject({ text: 'Implement the separate ordinary draft' })
  const ordinary = (await workspace.api(`/api/chats/${second.id}`)).messages.find((m: { text: string }) => m.text === 'Implement the separate ordinary draft')
  expect(ordinary.plan).not.toBe(true)
})

test('a Plan draft never becomes ordinary when its engine resolves to OpenCode', async ({ page, workspace }) => {
  test.setTimeout(120000)
  await seedCodexAccount(workspace, 'Plan intent fallback', limits(10, 20))
  await workspace.api('/api/accounts', 'POST', {
    provider: 'opencode',
    name: 'Plan intent control',
    modelProvider: 'opencode',
    apiKey: 'synthetic-plan-intent-key',
  })
  const chat = await workspace.api('/api/chats', 'POST', {})
  const initial = crypto.randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: initial,
    text: 'Ordinary OpenCode control',
    provider: 'opencode',
    model: 'opencode/ling-3.1-flash-free',
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await useRelayForHttpMocks(page)
  await signIn(page, `/chats/${chat.id}`)
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed:/ })
  const choose = async (provider: string) => {
    await picker.click()
    const menu = page.getByRole('dialog', { name: 'Agent & model' })
    await menu.getByRole('radio', { name: provider, exact: true }).click()
    await menu.getByRole('button', { name: 'Close', exact: true }).click()
  }

  await expect(picker).toHaveAccessibleName(/OpenCode.*Ling 3\.1 Flash Free.*OpenCode Zen/)
  await choose('Codex')
  const toggle = page.getByRole('button', { name: 'Plan first' })
  const message = page.getByRole('textbox', { name: 'Message' })
  await toggle.click()
  await message.fill('Keep this request read-only')
  await page.reload()
  await expect(picker).toHaveAccessibleName(/OpenCode.*Ling 3\.1 Flash Free.*OpenCode Zen/)
  await expect(message).toHaveValue('Keep this request read-only')
  const attempt = page.waitForRequest(request => request.method() === 'POST' && request.url().endsWith(`/chats/${chat.id}/messages`), { timeout: 1000 }).catch(() => null)
  await message.press('Control+Enter')
  const submitted = await attempt
  expect(submitted?.postDataJSON() ?? null).toBeNull()
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByTestId('plan-unavailable')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Queue', exact: true })).toBeDisabled()
  expect((await workspace.api(`/api/chats/${chat.id}`)).execution.chatExecution.messageId).toBe(initial)
  await choose('Codex')
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).messages.find((m: { text: string }) => m.text === 'Keep this request read-only')?.plan).toBe(true)
  await message.fill('Only run ordinarily after I turn Plan off')
  await choose('OpenCode')
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByRole('button', { name: 'Queue', exact: true })).toBeDisabled()
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).messages.find((m: { text: string }) => m.text === 'Only run ordinarily after I turn Plan off')).toMatchObject({ provider: 'opencode' })
  const ordinary = (await workspace.api(`/api/chats/${chat.id}`)).messages.find((m: { text: string }) => m.text === 'Only run ordinarily after I turn Plan off')
  expect(ordinary.plan).not.toBe(true)
})

test('a plan turn proposes without changes and Implement continues the same chat', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  // This scenario orders competing requests at the HTTP acceptance boundary.
  await useRelayForHttpMocks(page)
  await ensureClaude(workspace)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Inspect this workspace', provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
  const conversation = chat.id
  await signIn(page, `/chats/${chat.id}`)

  await page.getByRole('textbox', { name: 'Message', exact: true }).focus()
  await waitForClaudeModel(page)
  const toggle = page.getByRole('button', { name: 'Plan first' })
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await page.getByRole('textbox', { name: 'Message' }).fill('fixture:plan-turn Plan the composer change')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  const proposal = page.getByTestId('proposed-plan')
  await expect(proposal).toContainText('Change main.rs', { timeout: 30000 })
  await expect(page.locator('.user-bubble').filter({ hasText: 'fixture:plan-turn' }).getByText('Plan', { exact: true })).toBeVisible()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
  expect((await workspace.api(`/api/chats/${chat.id}`)).execution.chatExecution.plan).toBe(true)
  // A later native child proposal is activity, never a second approval target.
  workspace.service.store.event(conversation, 'item.completed', '', {
    item: {
      id: 'plan-child',
      type: 'subagent',
      name: 'Research',
      status: 'completed',
    },
  })
  workspace.service.store.event(conversation, 'item.completed', '', {
    item: {
      id: 'child-plan',
      parent_id: 'plan-child',
      type: 'proposed_plan',
      text: 'Partial child approach',
    },
  })
  await page.reload()
  await page.getByTestId('subagent-team').getByRole('button', { name: /1 subagent/ }).click()
  await expect(page.getByTestId('subagent-team')).toContainText('Research')
  await expect(proposal).toHaveCount(1)
  await expect(proposal).toContainText('Change main.rs')
  await expect(proposal).not.toContainText('Partial child approach')
  await page.screenshot({ path: testInfo.outputPath('plan-turn-web.png'), animations: 'disabled' })

  const queue = page.getByTestId('conversation-queue')
  const implement = proposal.getByRole('button', { name: 'Implement' })

  // A queued revision must be reviewed before an ordinary implementation can follow it.
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  const revision = crypto.randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: revision,
    text: 'fixture:plan-turn Revise the approach before implementation',
    provider: 'claude',
    plan: true,
  })
  await page.reload()
  await expect(queue).toContainText('Revise the approach before implementation')
  await expect(implement).toBeDisabled()
  await workspace.api(`/api/chats/${chat.id}/messages/${revision}`, 'DELETE')
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: false })
  await expect(queue).toBeHidden()
  await expect(implement).toBeEnabled()

  // B reaches the manager after A captured its card, but before A's approval POST.
  await expect(page.getByRole('status', { name: 'Connection route' })).toHaveAttribute('data-transport-route', 'relay')
  // A client refetch cannot close this interleaving: the manager must reject it.
  const paused = await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await expect(queue.getByRole('button', { name: 'Resume' })).toBeVisible()
  await expect(implement).toBeEnabled()
  const concurrentRevision = crypto.randomUUID()
  let interceptedApproval: { sourceId: string, revision: string } | undefined
  const routePattern = `**/chats/${chat.id}/messages`
  await page.route(routePattern, async (route) => {
    const input = route.request().postDataJSON()
    interceptedApproval = input.planApproval
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
      id: concurrentRevision,
      text: 'Revise before approval',
      provider: 'claude',
      plan: true,
    })
    await route.continue()
  }, { times: 1 })
  await implement.click()
  await expect(page.getByText('The proposed plan changed.', { exact: false })).toBeVisible()
  expect(interceptedApproval?.sourceId).toMatch(new RegExp(`^${conversation}:\\d+$`))
  expect(interceptedApproval?.revision).toBe(paused.revision)
  const afterStale = await workspace.api(`/api/chats/${chat.id}`)
  expect(afterStale.messages.filter((m: { text: string }) => m.text === 'Implement the plan you proposed.')).toHaveLength(0)

  // A reload can enable Implement from a saved copy with a stale revision.
  // Observe the conflicting message, then its removal and the live resumption.
  await expect(queue).toContainText('Revise before approval')
  await workspace.api(`/api/chats/${chat.id}/messages/${concurrentRevision}`, 'DELETE')
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: false })
  await expect(queue).toBeHidden()
  await expect(implement).toBeEnabled()

  // Leaving plan mode is an ordinary message in the same chat, with the agent's usual access.
  await implement.click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.chatExecution?.text, { timeout: 30000 }).toBe('Implement the plan you proposed.')
  const implementation = (await workspace.api(`/api/chats/${chat.id}`)).execution
  expect(implementation.chatId).toBe(conversation)
  expect(implementation.chatExecution.plan).toBeUndefined()
  expect(implementation.chatExecution.afterPlan).toBe(true)
  await expect(toggle).toHaveAttribute('aria-pressed', 'false')
  await expect(implement).toHaveCount(0)
})

test('the quota card switches to OpenCode with an available model and preserves the sandbox', async ({ page, workspace }) => {
  test.setTimeout(120000)
  await connectClaude(workspace, 'OpenCode handoff', 'fixture-code:switch-opencode@example.test')
  await workspace.api('/api/accounts', 'POST', {
    provider: 'opencode',
    name: 'Quota alternative Zen',
    modelProvider: 'opencode',
    apiKey: 'synthetic-quota-zen-key',
  })
  const { chat, messageId } = await startSpendLimitChat(workspace, 'Continue my work.')
  const before = (await workspace.api(`/api/chats/${chat.id}`)).execution
  await signIn(page, `/chats/${chat.id}`)
  const card = page.getByRole('status', { name: 'Coding agent quota reached' })
  await card.getByRole('button', { name: 'Continue with OpenCode', exact: true }).click()
  await expect.poll(async () => {
    const execution = (await workspace.api(`/api/chats/${chat.id}`)).execution
    return execution?.snapshot.agent.provider === 'opencode' && execution.status === 'succeeded'
  }, { timeout: 30000 }).toBe(true)
  const after = (await workspace.api(`/api/chats/${chat.id}`)).execution
  expect(after.snapshot.agent.model).toMatch(/^auto\/.+/)
  expect(after.snapshot.agent.access).toEqual(before.snapshot.agent.access)
  expect(after.chatExecution.messageId).toBe(messageId)
  expect(after.workspace).toBe(before.workspace)
  await expect(card).toHaveCount(0)
})

for (const [status, content] of [['failed', 'Review is still incomplete'], ['cancelled', 'Review is still incomplete'], ['failed', ''], ['cancelled', '']] as const) {
  test(`an interrupted proposal cannot approve or alter Plan after ${status}, empty=${!content}`, async ({ page, workspace }) => {
    const { chat } = await completePlan(workspace, 'Inspect the design')
    // A newer unfinished root proposal must also suppress the older completed card.
    workspace.service.store.event(chat.id, 'item.started', '', {
      item: {
        id: 'interrupted-proposal',
        type: 'proposed_plan',
        text: content,
        status: 'in_progress',
      },
    })
    workspace.service.store.updateRun(chat.id, { status })
    workspace.service.store.event(chat.id, 'status', status)
    await signIn(page, `/chats/${chat.id}`)
    if (content)
      await expect(page.getByTestId('proposed-plan').filter({ hasText: content })).toBeVisible()
    else
      await expect(page.getByTestId('proposed-plan').first()).toBeVisible()
    await page.getByRole('textbox', { name: 'Message', exact: true }).focus()
    await waitForClaudeModel(page)
    const toggle = page.getByRole('button', { name: 'Plan first' })
    if (await toggle.getAttribute('aria-pressed') !== 'true')
      await toggle.click()
    await expect(toggle).toHaveAttribute('aria-pressed', 'true')
    await expect(page.getByRole('button', { name: 'Implement', exact: true })).toHaveCount(0)
    await expect(toggle).toHaveAttribute('aria-pressed', 'true')
    const detail = await workspace.api(`/api/chats/${chat.id}`)
    expect(detail.messages.some((m: { text: string }) => m.text === 'Implement the plan you proposed.')).toBe(false)
  })
}

async function expectImplementation(workspace: Workspace, chatId: string, messageId: string) {
  // A saved approval can still be queued for recovery without an account lease.
  // Wait for this turn to finish before teardown stops the chat and removes its account.
  await expect.poll(() => {
    const { messages, execution } = workspace.service.chats.detail(chatId)
    return {
      delivery: messages.find(message => message.id === messageId)?.status,
      messageId: execution?.chatExecution?.messageId,
      status: execution?.status,
      recoveryPending: execution?.recoveryPending,
    }
  }).toEqual({
    delivery: 'delivered',
    messageId,
    status: 'succeeded',
    recoveryPending: false,
  })
}

test('a replayed proposal retains its authored request boundary after clarification', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat, initial } = await completePlan(workspace, 'Review the design')
  const original = workspace.service.store.events(chat.id)
    .filter(event => event.type === 'item.completed')
    .map(event => event.payload?.item as Record<string, unknown> | undefined)
    .find(item => item?.type === 'proposed_plan' && !item.parent_id)!
  expect(original.request_id).toBe(initial)
  const clarification = crypto.randomUUID()
  workspace.service.store.event(chat.id, 'chat.user', 'Include the tests', { messageId: clarification, text: 'Include the tests' })
  // The recovery event has a new manager ID, but no newly authored approach.
  workspace.service.store.event(chat.id, 'item.completed', '', { item: original })
  await signIn(page, '/')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const originalProposals = page.getByTestId('proposed-plan').filter({ hasText: 'Change main.rs' })
  // Recovery replays the same authored item, so the timeline folds it to one card.
  await expect(originalProposals).toHaveCount(1)
  await expect(originalProposals.first()).toBeVisible()
  await expect(page.getByRole('button', { name: 'Implement', exact: true })).toHaveCount(0)
  workspace.service.store.event(chat.id, 'item.completed', '', {
    item: {
      ...original,
      id: 'revised',
      text: 'New approach including tests',
      request_id: clarification,
    },
  })
  await page.reload()
  const proposal = page.getByTestId('proposed-plan').filter({ hasText: 'New approach including tests' })
  await expect(proposal.getByRole('button', { name: 'Implement', exact: true })).toBeEnabled()
  const request = page.waitForRequest(request => request.url().endsWith(`/chats/${chat.id}/messages`) && request.method() === 'POST')
  await proposal.getByRole('button', { name: 'Implement', exact: true }).click()
  const sent = (await request).postDataJSON()
  await expectImplementation(workspace, chat.id, sent.id)
})

test('a proposal completed after steering remains implementable across history folding', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat } = await completePlan(workspace, 'Review the design')
  const clarification = crypto.randomUUID()
  workspace.service.store.event(chat.id, 'item.started', '', {
    item: { id: 'clarified-plan', type: 'proposed_plan', text: 'Initial revision' },
  })
  workspace.service.store.event(chat.id, 'chat.user', 'Include the tests', {
    messageId: clarification,
    text: 'Include the tests',
    plan: true,
  })
  workspace.service.store.event(chat.id, 'item.completed', '', {
    item: {
      id: 'clarified-plan',
      type: 'proposed_plan',
      text: 'Clarified plan including tests',
      request_id: clarification,
    },
  })
  const completion = Math.max(...workspace.service.store.events(chat.id).filter(event => event.type === 'item.completed').map(event => event.id))
  await signIn(page, `/chats/${chat.id}`)
  const proposal = page.getByTestId('proposed-plan').filter({ hasText: 'Clarified plan including tests' })
  await expect(proposal.getByRole('button', { name: 'Implement', exact: true })).toBeEnabled()
  await page.reload()
  await expect(proposal.getByRole('button', { name: 'Implement', exact: true })).toBeEnabled()
  const request = page.waitForRequest(request => request.url().endsWith(`/chats/${chat.id}/messages`) && request.method() === 'POST')
  await proposal.getByRole('button', { name: 'Implement', exact: true }).click()
  const sent = (await request).postDataJSON()
  expect(sent.planApproval.sourceId).toBe(`${chat.id}:${completion}`)
  await expectImplementation(workspace, chat.id, sent.id)
})

test('an attachment-only Plan request keeps its badge after server history reload', async ({ page, workspace }) => {
  test.setTimeout(120000)
  await useRelayForHttpMocks(page)
  await ensureClaude(workspace)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Prepare the conversation', provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
  await signIn(page, `/chats/${chat.slug}`)
  await page.getByRole('textbox', { name: 'Message', exact: true }).focus()
  await waitForClaudeModel(page)
  await page.getByRole('button', { name: 'Plan first', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Plan first', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([{
    name: 'design-plan.txt',
    mimeType: 'text/plain',
    buffer: Buffer.from('Explore the design before implementing it.'),
  }])
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
  const request = page.waitForRequest(request => request.method() === 'POST' && request.url().endsWith(`/chats/${chat.id}/messages`))
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  expect((await request).postDataJSON()).toMatchObject({ text: '', plan: true })
  const message = page.locator('.activity-message').filter({ has: page.locator('span.sr-only', { hasText: 'You' }) }).filter({ hasText: 'design-plan.txt' })
  await expect(message.getByText('Plan', { exact: true })).toBeVisible()
  await expect(message.getByTestId('message-delivered')).toBeVisible()
  await page.reload()
  await expect(message.getByText('Plan', { exact: true })).toBeVisible()
  await expect(message.getByTestId('message-delivered')).toBeVisible()
})

for (const [fromPlan, toPlan] of [[true, false], [false, true]] as const) {
  test(`navigation during upload cancels the original ${fromPlan ? 'Plan' : 'ordinary'} send without borrowing the destination mode`, async ({ page, workspace }) => {
    test.setTimeout(120000)
    await connectClaude(workspace, 'Upload navigation', `fixture-code:upload-navigation-${fromPlan}@example.test`)
    const first = await workspace.api('/api/chats', 'POST', {})
    const second = await workspace.api('/api/chats', 'POST', {})
    for (const chat of [first, second]) {
      await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Prepare upload navigation', provider: 'claude' })
      await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('succeeded')
      await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
    }

    await useRelayForHttpMocks(page)
    await signIn(page, `/chats/${second.slug}`)
    const toggle = page.getByRole('button', { name: 'Plan first', exact: true })
    const message = page.getByRole('textbox', { name: 'Message', exact: true })
    const fil = filList(page)
    await waitForClaudeModel(page)
    if (toPlan)
      await toggle.click()
    await message.fill('Destination draft must remain unchanged')
    await showWholeFil(page)
    await fil.locator(`[data-fil-key="chat:${first.id}"]`).click()
    await expect(message).toHaveValue('')
    await waitForClaudeModel(page)
    if (fromPlan)
      await toggle.click()
    await expect(toggle).toHaveAttribute('aria-pressed', String(fromPlan))
    const original = `Original upload request ${fromPlan}`
    await message.fill(original)
    await page.getByLabel('Attach files', { exact: true }).setInputFiles([{
      name: 'held-design.txt',
      mimeType: 'text/plain',
      buffer: Buffer.from('Review before execution'),
    }])
    const { promise: gate, resolve: release } = Promise.withResolvers<void>()
    const { promise: uploadStarted, resolve: started } = Promise.withResolvers<void>()

    // Route fulfillment precedes XHR onload. Wait for its response and the send
    // continuation to run in the browser before checking for message submissions.
    const upload = await page.evaluateHandle(() => {
      const { promise, resolve } = Promise.withResolvers<number>()
      const send = XMLHttpRequest.prototype.send
      XMLHttpRequest.prototype.send = function (body) {
        if (body instanceof File && body.name === 'held-design.txt') {
          XMLHttpRequest.prototype.send = send
          this.addEventListener('loadend', () => requestAnimationFrame(() => resolve(this.status)), { once: true })
        }

        send.call(this, body)
      }

      return { promise }
    })

    const posts: string[] = []
    page.on('request', (request) => {
      if (request.method() === 'POST' && /\/chats\/[^/]+\/messages$/.test(new URL(request.url()).pathname))
        posts.push(request.url())
    })
    await page.route(`**/chats/${first.id}/attachments/**`, async (route) => {
      const response = await route.fetch()
      started()
      await gate
      await route.fulfill({ response })
    })
    try {
      await page.getByRole('button', { name: 'Queue', exact: true }).click()
      await uploadStarted
      await showWholeFil(page)
      await fil.locator(`[data-fil-key="chat:${second.id}"]`).click()
      await expect(message).toHaveValue('Destination draft must remain unchanged')
      await expect(toggle).toHaveAttribute('aria-pressed', String(toPlan))
      release()
      const status = await upload.evaluate(({ promise }) => promise)
      expect(status).toBeGreaterThanOrEqual(200)
      expect(status).toBeLessThan(300)
      await expect(page.getByRole('button', { name: 'Queue', exact: true })).toBeEnabled()
      await expect(message).toHaveValue('Destination draft must remain unchanged')
      await expect(toggle).toHaveAttribute('aria-pressed', String(toPlan))
      for (const chat of [first, second]) {
        const { messages } = await workspace.api(`/api/chats/${chat.id}`)
        expect(messages.some((item: { text: string }) => item.text === original)).toBe(false)
      }

      expect(posts).toEqual([])
    }
    finally {
      release()
    }
  })
}

test('installation Plan opt-in controls the composer live and preserves an explicit draft choice', async ({ page, workspace }) => {
  const current = await workspace.api('/api/settings/chat-plan')
  await workspace.api('/api/settings/chat-plan', 'PUT', { ...current, enabled: false })
  await signIn(page, '/chats')
  await expect(page.getByTestId('plan-toggle')).toHaveCount(0)
  await page.goto(workspacePath('/settings/installation'))
  const enable = page.getByRole('switch', { name: 'Offer Plan in the composer' })
  await expect(enable).not.toBeChecked()
  await enable.click()
  // The checkbox changes before the manager commits the setting. Wait for
  // the save to finish before leaving the installation page.
  await expect(enable).toBeEnabled()
  await expect(enable).toBeChecked()
  await expect.poll(async () => (await workspace.api('/api/settings/chat-plan')).enabled).toBe(true)
  await page.goto(workspacePath('/chats'))
  const toggle = page.getByTestId('plan-toggle')
  await expect(toggle).toBeVisible()
  await toggle.click()
  await page.getByRole('textbox', { name: 'Message' }).fill('Explore before changing files')
  const enabled = await workspace.api('/api/settings/chat-plan')
  await workspace.api('/api/settings/chat-plan', 'PUT', { ...enabled, enabled: false })
  await expect(page.getByTestId('plan-unavailable')).toContainText('Plan is disabled for this installation')
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeDisabled()
  await page.reload()
  await expect(toggle).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByTestId('plan-unavailable')).toBeVisible()
  await toggle.click()
  await expect(toggle).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled()
})

test('disabling Plan preserves editing for an accepted queued Plan request', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  const id = crypto.randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id, text: 'Accepted plan request', plan: true })
  const enabled = await workspace.api('/api/settings/chat-plan')
  await workspace.api('/api/settings/chat-plan', 'PUT', { ...enabled, enabled: false })
  await signIn(page, `/chats/${chat.id}`)
  await page.getByRole('button', { name: 'Queued message options: Accepted plan request' }).click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await page.getByRole('textbox', { name: 'Message' }).fill('Accepted plan request with more context')
  await expect(page.getByTestId('plan-toggle')).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByTestId('plan-unavailable')).toHaveCount(0)
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(async () => {
    const detail = await workspace.api(`/api/chats/${chat.id}`)
    const message = detail.messages.find((message: { id: string }) => message.id === id)
    return { text: message?.text, plan: message?.plan }
  }).toEqual({ text: 'Accepted plan request with more context', plan: true })
})
