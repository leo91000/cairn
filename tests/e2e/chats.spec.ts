import type { Page } from '@playwright/test'
import type { ChatMessage } from '../../packages/contracts/chats'
import type { Workspace } from './fixtures'
import type { ResumeDiagnosticRecord } from './resume-diagnostic'
import { Buffer } from 'node:buffer'
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { readFileSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { reviewPrefix } from '../../apps/web/src/sent-review'
import { MAIN_AGENT_ID } from '../../packages/contracts/constants'
import { fillSessionStorage } from './account-draft-journey'
import { enableChatPlan } from './chat-plan-setup'
import { sendMessageAndWaitForSuccess } from './chat-turn-setup'
import {
  expect,
  expectChatReady,
  expectSingleScroll,
  initializeRepository,
  openChatDetails,
  signIn,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import {
  chooseTarget,
  expectTarget,
  filList,
  showWholeFil,
} from './navigation'
import { projectResumeDiagnostic, RESUME_DIAGNOSTIC_MARKER } from './resume-diagnostic'

type ResumeDiagnosticWindow = Window & {
  __cairnTestResumeDiagnostic?: (record: ResumeDiagnosticRecord) => void
  __cairnTestResumeDiagnosticRecords?: ResumeDiagnosticRecord[]
}

async function installResumeDiagnosticProbe(page: Page) {
  await page.addInitScript(() => {
    const records: ResumeDiagnosticRecord[] = []
    const diagnosticWindow = window as ResumeDiagnosticWindow
    diagnosticWindow.__cairnTestResumeDiagnosticRecords = records
    diagnosticWindow.__cairnTestResumeDiagnostic = (record) => {
      if (records.length < 16)
        records.push({ ...record })
    }
  })
}

async function reportResumeDiagnostic(page: Page, requestCount: number) {
  let report = projectResumeDiagnostic(requestCount, undefined)
  try {
    const source = await page.evaluate(() => (window as ResumeDiagnosticWindow).__cairnTestResumeDiagnosticRecords)
    report = projectResumeDiagnostic(requestCount, source)
  }
  catch {
    // Failure reporting must not replace the original request-count assertion.
  }

  try {
    await test.info().attach('resume-diagnostic.json', {
      body: JSON.stringify(report),
      contentType: 'application/json',
    })
  }
  catch {
    // Keep the collected stages in the console record even if the attachment fails.
  }

  try {
    console.error(`${RESUME_DIAGNOSTIC_MARKER} ${JSON.stringify(report)}`)
  }
  catch {
    // Keep the original assertion as the reported failure.
  }
}

async function expectSingleResumeRequest(page: Page, requestCount: () => number) {
  try {
    await expect.poll(() => ({ requests: requestCount() })).toMatchObject({ requests: 1 })
  }
  catch (failure) {
    try {
      await reportResumeDiagnostic(page, requestCount())
    }
    catch {
      // Diagnostic reporting cannot mask the original request-count assertion.
    }

    throw failure
  }
}

async function createFailedCodexQuotaChat(
  workspace: Workspace,
  agentSettings: { model: string, reasoning: string, speed: string },
  error?: { message: string, codexErrorInfo: string },
) {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Keep this Codex turn and session')

  const before = workspace.service.chats.detail(chat.id).execution!
  const turnId = before.chatExecution!.messageId
  const message = error?.message ?? 'Usage limit has been reached'
  workspace.service.store.updateRun(chat.id, {
    status: 'failed',
    error: message,
    resumeAvailable: true,
    snapshot: {
      ...before.snapshot,
      agent: {
        ...before.snapshot.agent,
        provider: 'codex',
        ...agentSettings,
      },
    },
  })
  workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, paused: true })
  workspace.service.store.event(chat.id, 'turn.failed', message, { type: 'turn.failed', ...(error && { error }) })
  workspace.service.store.event(chat.id, 'status', 'failed')

  return { chat, before, turnId }
}

test('expired environments retain the conversation and explain fresh resumption and cleanup retries', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Review the layout.')
  const expiredChat = { ...workspace.service.store.get('chats', chat.id)!, environmentExpired: true, environmentExpiredAt: Date.now() }
  workspace.service.store.put('chats', expiredChat)
  await signIn(page, `/chats/${chat.id}`)
  const divider = page.locator('.activity-conversation').getByTestId('environment-expiration')
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await expect(divider).toContainText('Environment expired')
  await expect(divider).toContainText('Next message starts fresh with history.')
  await expect(divider).toContainText('Unpushed changes are lost.')
  await expect(page.locator('.chat-dock')).not.toContainText('Environment expired')

  await page.emulateMedia({ reducedMotion: 'reduce' })
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expect(divider).toBeInViewport()
    await composer.focus()
    await expect(page.getByRole('button', { name: 'Collapse composer' })).toBeVisible()
    await expect(divider).toBeInViewport()
    await composer.press('Escape')
  }

  // The interruption and cleanup share a timestamp. They replace the fallback with one row.
  const payload = { environmentExpiredAt: expiredChat.environmentExpiredAt, environmentExpirationCause: 'inactivity' }
  workspace.service.store.event(chat.id, 'status', 'Environment expired', payload)
  workspace.service.store.event(chat.id, 'status', 'Environment removed', payload)
  workspace.service.store.put('chats', {
    ...expiredChat,
    environmentRetryAfter: Date.now() + 3600_000,
    environmentError: 'Node unavailable',
  })
  await page.reload()
  await expect(page.getByRole('status').filter({ hasText: 'Cleanup will retry: Node unavailable' })).toBeVisible()
  await expect(divider).toContainText('Next message starts fresh with history.')
  await expect(composer).toBeEditable()

  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Continue the review.')
  await page.reload()
  await expect(divider).toHaveText('Environment expired')
  await expect(page.locator('.activity-conversation').locator('.user-bubble > p:first-child, [data-testid="environment-expiration"]'))
    .toHaveText(['Review the layout.', 'Environment expired', 'Continue the review.'])
})

test('a fork that expired before its first run retains the divider on resumption', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Original request')
  const fork = await workspace.api(`/api/chats/${chat.id}/fork`, 'POST', { chatId: chat.id, requestId: randomUUID() })
  workspace.service.store.put('chats', {
    ...workspace.service.store.get('chats', fork.id)!,
    environmentExpired: true,
    environmentExpiredAt: Date.now(),
  })

  await signIn(page, `/chats/${fork.id}`)
  const divider = page.getByTestId('environment-expiration')
  await expect(divider).toContainText('Next message starts fresh with history.')

  await sendMessageAndWaitForSuccess(workspace, fork.id, 'Resume the fork')
  await page.reload()
  await expect(page.locator('.activity-conversation').locator('.user-bubble > p:first-child, [data-testid="environment-expiration"]'))
    .toHaveText(['Original request', 'Environment expired', 'Resume the fork'])
})

async function loseFirstMessageAcknowledgement(page: Page, checkSuccess: 'all' | 'first' | 'none') {
  await useRelayForHttpMocks(page)
  const attempts: { id: string, chatId: string }[] = []
  const messagePath = /\/chats\/[^/]+\/messages$/
  await page.route(messagePath, async (route) => {
    const request = route.request()
    if (request.method() !== 'POST')
      return route.continue()

    const first = attempts.length === 0
    const chatId = new URL(request.url()).pathname.split('/').at(-2)!
    attempts.push({ id: request.postDataJSON().id, chatId })

    const response = await route.fetch()
    if (checkSuccess === 'all' || (first && checkSuccess === 'first'))
      expect(response.ok()).toBe(true)

    return first ? route.abort('failed') : route.fulfill({ response })
  })
  return { attempts, messagePath }
}

test('a lost message acknowledgement retries the same submission without duplicating it', async ({ page, workspace }) => {
  const { attempts } = await loseFirstMessageAcknowledgement(page, 'all')
  await signIn(page, '/chats')
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Keep this message exactly once')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByText('Connection unavailable. Please try again.', { exact: true })).toBeVisible()
  await expect(composer).toHaveValue('Keep this message exactly once')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
  expect(attempts).toHaveLength(2)
  expect(attempts[1]).toEqual(attempts[0])
  const detail = workspace.service.chats.detail(attempts[0].chatId)
  expect(detail.messages).toHaveLength(1)
  expect(detail.messages[0].id).toBe(attempts[0].id)
})

for (const stage of ['creation', 'upload', 'message', 'message error'] as const) {
  test(`fresh conversation ignores a late ${stage} response`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const pattern = stage === 'creation' ? /\/chats$/ : stage === 'upload' ? /\/chats\/[^/]+\/attachments\// : /\/chats\/[^/]+\/messages$/
    const { promise: gate, resolve: release } = Promise.withResolvers<void>()
    const { promise: entered, resolve: enter } = Promise.withResolvers<void>()
    let held = false
    let oldChatId = ''
    const submitted: string[] = []
    page.on('request', (request) => {
      if (request.method() === 'POST' && /\/chats\/[^/]+\/messages$/.test(request.url()))
        submitted.push(new URL(request.url()).pathname.split('/').at(-2)!)
    })
    await page.route(pattern, async (route) => {
      if (held || !['POST', 'PUT'].includes(route.request().method()))
        return route.continue()
      held = true
      const response = await route.fetch()
      expect(response.ok()).toBe(true)
      oldChatId = stage === 'creation' ? (await response.json()).id : new URL(route.request().url()).pathname.split('/chats/').at(-1)!.split('/')[0]!
      enter()
      await gate
      if (stage === 'message error')
        return route.fulfill({ status: 503, json: { error: 'Late request failed' } })
      return route.fulfill({ response })
    })
    const completed = page.waitForResponse(response => pattern.test(response.url()) && ['POST', 'PUT'].includes(response.request().method()))
    try {
      await signIn(page, '/chats')
      const composer = page.getByRole('textbox', { name: 'Message', exact: true })
      await composer.fill('The first request is still in flight')
      if (stage === 'upload')
        await page.getByLabel('Attach files', { exact: true }).setInputFiles({ name: 'old-note.txt', mimeType: 'text/plain', buffer: Buffer.from('old note') })
      await page.getByRole('button', { name: 'Send', exact: true }).click()
      await entered
      await page.getByRole('link', { name: 'New conversation', exact: true }).click()
      await expect(composer).toHaveValue('')
      await composer.fill('Keep the replacement draft')
      if (stage === 'upload')
        await page.getByLabel('Attach files', { exact: true }).setInputFiles({ name: 'new-note.txt', mimeType: 'text/plain', buffer: Buffer.from('new note') })
      release()
      await (await completed).finished()
      await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
      await expect(page).toHaveURL(workspacePath('/chats'))
      await expect(composer).toHaveValue('Keep the replacement draft')
      await expect(page.getByText('Late request failed', { exact: true })).toHaveCount(0)
      if (stage === 'upload')
        await expect(page.getByText('new-note.txt', { exact: true })).toBeVisible()
      if (stage === 'creation' || stage === 'upload')
        expect(submitted).not.toContain(oldChatId)
      else
        expect(workspace.service.chats.detail(oldChatId).messages).toHaveLength(1)
    }
    finally {
      release()
    }
  })
}

test('a completed turn keeps server timings without a conversation subscriber', async ({ workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const path = `/api/chats/${chat.id}`
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Measure a turn fixture:activity')
  const completed = (await workspace.api(path)).execution
  const timing = completed.turnTiming
  expect(timing.queueMs).toBeGreaterThanOrEqual(0)
  expect(timing.firstActivityMs).toBeGreaterThanOrEqual(0)
  expect(timing.firstTextMs).toBeGreaterThanOrEqual(timing.firstActivityMs)
  expect(timing.executionMs).toBeGreaterThanOrEqual(timing.firstTextMs)
  expect(timing.totalMs).toBe(timing.queueMs + timing.executionMs)
  await workspace.restart()
  expect((await workspace.api(path)).execution.turnTiming).toEqual(timing)
})

test('a previous send cannot release a newer conversation submission', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { promise: oldGate, resolve: releaseOld } = Promise.withResolvers<void>()
  const { promise: newGate, resolve: releaseNew } = Promise.withResolvers<void>()
  const { promise: oldReady, resolve: oldEntered } = Promise.withResolvers<void>()
  const { promise: newReady, resolve: newEntered } = Promise.withResolvers<void>()
  const targets: string[] = []
  await page.route(/\/chats\/[^/]+\/messages$/, async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    const index = targets.length
    targets.push(new URL(route.request().url()).pathname.split('/').at(-2)!)
    const response = await route.fetch()
    expect(response.ok()).toBe(true)
    if (index === 0) {
      oldEntered()
      await oldGate
    }
    else {
      newEntered()
      await newGate
    }

    return route.fulfill({ response })
  })
  try {
    await signIn(page, '/chats')
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    await composer.fill('The previous request is still pending')
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await oldReady
    await page.getByRole('link', { name: 'New conversation', exact: true }).click()
    await composer.fill('The new request owns this conversation')
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await newReady
    expect(targets).toHaveLength(2)
    expect(targets[1]).not.toBe(targets[0])
    const oldResponse = page.waitForResponse(response => response.request().method() === 'POST' && response.url().endsWith(`/chats/${targets[0]}/messages`))
    releaseOld()
    await (await oldResponse).finished()
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
    await expect(page).toHaveURL(workspacePath('/chats'))
    await expect(page.getByRole('button', { name: 'Sending…', exact: true })).toBeDisabled()
    releaseNew()
    const destination = workspace.service.chats.detail(targets[1]!)
    await expect(page).toHaveURL(workspacePath(`/chats/${destination.slug}`))
    await expect(page.locator('article[data-prompt]').getByText('The new request owns this conversation', { exact: true })).toBeVisible()
  }
  finally {
    releaseOld()
    releaseNew()
  }
})

for (const entry of ['command', 'workspace link', 'search draft'] as const) {
  test(`new conversation through ${entry} clears an uncertain submission with identical content`, async ({ page, workspace }) => {
    const { attempts, messagePath } = await loseFirstMessageAcknowledgement(page, 'first')
    await signIn(page, '/chats')
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    await composer.fill('Same content, separate conversation')
    const lostAcknowledgement = page.waitForEvent('requestfailed', request => request.method() === 'POST' && messagePath.test(request.url()))
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await lostAcknowledgement
    await expect(page.getByText('Connection unavailable. Please try again.', { exact: true })).toBeVisible()
    await expect(page).toHaveURL(workspacePath('/chats'))
    if (entry === 'workspace link') {
      await page.getByRole('link', { name: 'New conversation', exact: true }).click()
    }
    else {
      if (entry === 'search draft')
        await showWholeFil(page)
      await page.keyboard.press('Control+k')
      const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
      if (entry === 'search draft') {
        await palette.getByRole('combobox', { name: 'Search', exact: true }).fill('Same content, separate conversation')
        const firstChat = attempts[0]!.chatId
        await expect.poll(() => workspace.service.chats.detail(firstChat).execution?.status).toBe('succeeded')
        const decoy = await workspace.api('/api/chats', 'POST', {})
        await workspace.api(`/api/chats/${decoy.id}`, 'PUT', { title: 'Same content, separate conversation decoy', revision: decoy.revision })
        const decoyOption = palette.getByRole('option', { name: 'Same content, separate conversation decoy Main agent', exact: true })
        await expect(decoyOption).toBeVisible()
        const filDecoy = page.getByRole('button', { name: 'Open “Same content, separate conversation decoy”', exact: true, includeHidden: true })
        await expect(filDecoy).toHaveCount(1)
        const start = palette.getByRole('option', { name: /^Give “/ })
        await start.hover()
        await page.mouse.down()
        await workspace.api(`/api/chats/${decoy.id}`, 'DELETE', {})
        // The Fil observes the same live list even while the modal is open.
        await expect(filDecoy).toHaveCount(0)
        await page.mouse.up()
      }
      else {
        await palette.getByRole('option', { name: 'New conversation C', exact: true }).click()
      }
    }

    await expect(composer).toHaveValue(entry === 'search draft' ? 'Same content, separate conversation' : '')
    await composer.fill('Same content, separate conversation')
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
    expect(attempts).toHaveLength(2)
    expect(attempts[1].chatId).not.toBe(attempts[0].chatId)
    expect(attempts[1].id).not.toBe(attempts[0].id)
    for (const attempt of attempts) {
      const detail = workspace.service.chats.detail(attempt.chatId)
      expect(detail.messages).toHaveLength(1)
      expect(detail.messages[0].id).toBe(attempt.id)
    }
  })
}

test('home is ready for new work while a message still leaves another conversation', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await useRelayForHttpMocks(page)
  const release = Promise.withResolvers<void>()
  await page.route(/\/chats\/[^/]+\/messages$/, async (route) => {
    await release.promise
    await route.continue()
  })
  try {
    await signIn(page, `/chats/${chat.id}`)
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    await composer.fill('Slow to leave')
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Sending…', exact: true })).toBeVisible()

    await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Fil', exact: true }).click()
    await expect(page.getByRole('heading', { name: /^(What are we building\?|All balanced)$/, level: 1 })).toBeVisible()
    await composer.fill('Other work')
    await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled()
    await expect(page.getByRole('button', { name: /^Agent: / })).toBeEnabled()
  }
  finally {
    release.resolve()
  }
})

for (const change of ['a new conversation', 'another agent'] as const) {
  test(`${change} from the home page leaves an uncertain first message behind`, async ({ page, workspace }) => {
    const ops = workspace.service.agent({ name: 'Apart' })
    const { attempts } = await loseFirstMessageAcknowledgement(page, 'none')
    await signIn(page, '/')
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    await composer.fill('Uncertain first message')
    await page.getByLabel('Attach files', { exact: true }).setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('notes') })
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(page.getByText('Connection unavailable. Please try again.', { exact: true })).toBeVisible()

    if (change === 'a new conversation') {
      await page.getByRole('link', { name: 'New conversation', exact: true }).first().click()
      await expect(page.getByText('Connection unavailable. Please try again.', { exact: true })).toHaveCount(0)
      await expect(composer).toHaveValue('')
      await composer.fill('Separate work')
    }
    else {
      await chooseTarget(page, 'Agent', 'Apart')
      // New words would start apart, with the usual agent: the search names that one.
      await page.keyboard.press('Control+k')
      const search = page.getByRole('dialog', { name: 'Search and commands', exact: true })
      await search.getByRole('combobox').fill('Something else')
      await expect(search.getByRole('option', { name: /^Give “Something else” to the main agent/ })).toBeVisible()
      await page.keyboard.press('Escape')
      await page.keyboard.press('Escape')
      await expect(search).toHaveCount(0)
    }

    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
    const chats = attempts.map(attempt => attempt.chatId)
    expect(chats).toHaveLength(2)
    expect(chats[1]).not.toBe(chats[0])
    if (change === 'another agent') {
      const detail = workspace.service.chats.detail(chats[1]!)
      expect(detail.agentId).toBe(ops.id)
      expect(detail.messages[0].attachments.map((attachment: { name: string }) => attachment.name)).toEqual(['notes.txt'])
    }
  })
}

test('workspace search keeps pointer cancellation and keyboard selection after a live update', async ({ page, workspace }) => {
  const decoy = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${decoy.id}`, 'PUT', { title: 'Pointer cancellation decoy', revision: decoy.revision })
  await signIn(page, '/chats')
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Keep this draft until I choose')
  await showWholeFil(page)
  const filDecoy = page.getByRole('button', { name: 'Open “Pointer cancellation decoy”', exact: true, includeHidden: true })
  await expect(filDecoy).toHaveCount(1)
  await page.keyboard.press('Control+k')
  const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
  const search = palette.getByRole('combobox', { name: 'Search', exact: true })
  await search.fill('Pointer cancellation')
  const decoyOption = palette.getByRole('option', { name: 'Pointer cancellation decoy Main agent', exact: true })
  await expect(decoyOption).toBeVisible()
  const start = palette.getByRole('option', { name: /^Give “/ })
  await start.hover()
  await page.mouse.down()
  await workspace.api(`/api/chats/${decoy.id}`, 'DELETE', {})
  await expect(filDecoy).toHaveCount(0)
  await palette.getByRole('listbox').hover({ position: { x: 1, y: 1 } })
  await page.mouse.up()
  await expect(palette).toBeVisible()
  await expect(composer).toHaveValue('Keep this draft until I choose')
  await expect(decoyOption).toHaveCount(0)
  await search.press('ArrowDown')
  await search.press('Enter')
  await expect(palette).toBeHidden()
  await expect(composer).toHaveValue('Pointer cancellation')
})

test('new conversation on the same route clears the abandoned attempt’s error', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route(/\/chats\/[^/]+\/messages$/, route => route.request().method() === 'POST'
    ? route.fulfill({ status: 503, json: { error: 'Simulated send failure' } })
    : route.continue())
  await signIn(page, '/chats')
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Refused first message')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  const failure = page.getByText('Simulated send failure', { exact: true })
  await expect(failure).toBeVisible()
  await page.getByRole('link', { name: 'New conversation', exact: true }).click()
  await expect(page).toHaveURL(workspacePath('/chats'))
  await expect(composer).toHaveValue('')
  await expect(failure).toBeHidden()
})

test('a message sent again into the turn its first try started is not repeated', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const sent: { id: string, mode: string }[] = []
  await page.route(`**/api/chats/${chat.id}/messages`, async (route) => {
    sent.push(route.request().postDataJSON())
    // The server accepts the first try, whose response is lost.
    const response = await route.fetch()
    await (sent.length === 1 ? route.fulfill({ status: 502, json: { error: 'Lost' } }) : route.fulfill({ response }))
  })
  await signIn(page, `/chats/${chat.id}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const text = 'Review the navigation. fixture:chat-hang'
  await composer.fill(text)
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(() => sent.length).toBe(1)
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 30000 }).toBe('running')

  await expect(composer).toHaveValue(text)
  await page.getByRole('button', { name: 'Send now', exact: true }).click()
  await expect.poll(() => sent.length).toBe(2)
  expect(sent.map(message => message.mode)).toEqual(['queue', 'steer'])
  expect(sent[1]!.id).toBe(sent[0]!.id)
  await expect(composer).toHaveValue('')
  await page.reload()
  await expect(page.locator('.activity-message').filter({ hasText: text })).toHaveCount(1)
})

for (const outcome of ['success', 'failure'] as const) {
  test(`a late goal update ${outcome} leaves the next conversation alone`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const first = await workspace.api('/api/chats', 'POST', {})
    const second = await workspace.api('/api/chats', 'POST', {})
    await sendMessageAndWaitForSuccess(workspace, second.id, 'Another conversation')
    await workspace.api(`/api/chats/${first.id}/pause`, 'POST', { paused: true })
    await workspace.api(`/api/chats/${first.id}/messages`, 'POST', { id: randomUUID(), text: 'Review the work', goal: true })

    const path = `**/chats/${first.id}/goal`
    const entered = Promise.withResolvers<void>()
    const release = Promise.withResolvers<void>()
    await page.route(path, async (route) => {
      entered.resolve()
      await release.promise
      if (outcome === 'failure')
        return route.fulfill({ status: 503, json: { error: 'Late goal error' } })
      return route.fulfill({ json: first })
    })

    try {
      await page.goto(workspacePath(`/chats/${first.slug}`))
      await signIn(page)
      await expect(page.getByTestId('goal-bar')).toBeVisible()
      await showWholeFil(page)
      const composer = page.getByRole('textbox', { name: 'Message', exact: true })
      const send = page.locator('.chat-composer button[type=submit]')
      await composer.fill('/goal pause')
      const completed = page.waitForResponse(path)
      await send.click()
      await entered.promise
      await filList(page).locator(`[data-fil-key="chat:${second.id}"]`).click()
      await expect(page).toHaveURL(workspacePath(`/chats/${second.slug}`))
      await expect(composer).toHaveValue('')
      await composer.fill('/goal pause')
      await expect(send).toBeEnabled()
      release.resolve()
      await (await completed).finished()
      await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
      await expect(composer).toHaveValue('/goal pause')
      await expect(page.getByText('Late goal error', { exact: true })).toHaveCount(0)
    }
    finally {
      release.resolve()
    }
  })
}

test('switching queued edits preserves unsaved text and attachments', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  for (const text of ['First message', 'Second message'])
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await signIn(page)

  const edit = async (text: string) => {
    await page.getByRole('button', { name: `Queued message options: ${text}` }).click()
    await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  }

  await page.getByRole('button', { name: '+ 1 other message', exact: true }).click()
  await edit('First message')
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Unsaved words')
  await edit('Second message')
  await expect(composer).toHaveValue('Unsaved words')
  await composer.fill('First message')
  await page.getByLabel('Attach files', { exact: true }).setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('keep') })
  await edit('Second message')
  await expect(page.getByRole('button', { name: 'Remove notes.txt' })).toBeVisible()
  await expect(composer).toHaveValue('First message')

  const dismiss = page.getByRole('button', { name: 'Dismiss error' })
  await dismiss.click()
  const current = await workspace.api(`/api/chats/${chat.id}`)
  await workspace.api(`/api/chats/${chat.id}`, 'PUT', { revision: current.revision, title: 'Renamed elsewhere' })
  await expect(page.locator('.chat-header').getByRole('heading', { name: 'Renamed elsewhere' })).toBeVisible()
  await expect(dismiss).toHaveCount(0)
})

test('identical queued-message edits keep retry identity scoped to the edited message', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  const first = randomUUID()
  const second = randomUUID()
  for (const id of [first, second])
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id, text: 'Identical queued draft' })
  const attempts: { id: string, target: string }[] = []
  await page.route(/\/chats\/[^/]+\/messages\/[^/]+$/, async (route) => {
    if (route.request().method() !== 'PUT')
      return route.continue()
    attempts.push({ id: route.request().postDataJSON().id, target: new URL(route.request().url()).pathname.split('/').at(-1)! })
    return route.fulfill({ status: 503, json: { error: 'Simulated edit failure' } })
  })
  await signIn(page, `/chats/${chat.id}`)
  const save = page.getByRole('button', { name: 'Save', exact: true })
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await save.click()
  await expect(page.getByText('Simulated edit failure', { exact: true })).toBeVisible()
  await save.click()
  await expect(save).toBeEnabled()
  expect(attempts).toHaveLength(2)
  expect(attempts[1]).toEqual(attempts[0])
  await page.getByRole('button', { name: '+ 1 other message', exact: true }).click()
  await page.getByRole('button', { name: /^Queued message options/ }).nth(1).click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await save.click()
  await expect(save).toBeEnabled()
  expect(attempts).toHaveLength(3)
  expect(attempts[0].target).toBe(first)
  expect(attempts[2].target).toBe(second)
  expect(attempts[2].id).not.toBe(attempts[0].id)
})

test('a transient agent error shows a retry countdown and resumes without user input', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'fixture:agent-failures:[{"codexErrorInfo":"other","message":"workspace routing discovery timed out"}]',
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.retry?.attempt).toBe(1)
  const waiting = (await workspace.api(`/api/chats/${chat.id}`)).execution
  expect(waiting.status).toBe('queued')
  waiting.retry.nextAttemptAt = Date.now() + 60_000
  workspace.service.store.updateRun(chat.id, { retry: waiting.retry })
  // A retry keeps earlier conversation events, including an interrupted background wait.
  workspace.service.store.event(chat.id, 'turn.waiting', '', {
    tasks: [{ id: 'old-build', description: 'Earlier background build' }],
  })
  await signIn(page, `/chats/${chat.id}`)
  const notice = page.getByTestId('recovery-notice')
  await expect(notice).toBeVisible()
  // The failed attempt shows one card, marked as a temporary error Cairn retries itself.
  const failure = page.getByRole('note').filter({ hasText: 'workspace routing discovery timed out' })
  await expect(failure).toHaveCount(1)
  await expect(failure).toContainText('Temporary error — automatic retry 1/5')
  await expect(page.locator('.agent-waiting')).toHaveCount(0)
  await expect(page.getByText('Background task', { exact: true })).toHaveCount(0)
  const before = await notice.textContent()
  await expect.poll(() => notice.textContent()).not.toBe(before)
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [1280, 390, 320]) {
      await page.setViewportSize({ width, height: 900 })
      await expect(notice).toBeVisible()
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
      await page.screenshot({ path: test.info().outputPath(`agent-retry-${colorScheme}-${width}.png`) })
    }
  }

  expect((await workspace.api(`/api/chats/${chat.id}`)).paused).toBe(false)
  workspace.service.store.updateRun(chat.id, { retry: { ...waiting.retry, nextAttemptAt: Date.now() } })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  await expect(page.getByText('Ready for the next step.', { exact: false }).last()).toBeVisible()
  await expect(notice).toHaveCount(0)
  await expect(failure).toHaveCount(1)
})

test('cancelling automatic recovery pauses the conversation and preserves its work', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'fixture:agent-failures:[{"code":"server_overloaded","message":"Please try again"}]',
  })
  // The provider must receive and reject the message before the worker schedules recovery.
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution, { timeout: 15000 })
    .toMatchObject({ status: 'queued', retry: { attempt: 1 } })
  const waiting = (await workspace.api(`/api/chats/${chat.id}`)).execution
  workspace.service.store.updateRun(chat.id, { retry: { ...waiting.retry, nextAttemptAt: Date.now() + 60_000 } })
  await signIn(page, `/chats/${chat.id}`)
  const notice = page.getByTestId('recovery-notice')
  await expect(notice.getByText('Retry 1 of 5')).toBeVisible()
  await notice.getByText('What happened').click()
  await expect(notice.getByText('Please try again')).toBeVisible()
  await notice.getByRole('button', { name: 'Cancel retry' }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).paused).toBe(true)
  await expect(notice).toHaveCount(0)
  const stopped = (await workspace.api(`/api/chats/${chat.id}`)).execution
  expect(stopped.chatId).toBe(waiting.chatId)
  expect(stopped.workspace).toBe(waiting.workspace)
  expect(stopped.retry).toBeNull()
  expect(stopped.status).toBe('cancelled')
})

test('stopping a chat during native cleanup keeps the later message queued', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'Finish the current reply',
  })
  await expect.poll(() => {
    const execution = workspace.service.chats.detail(chat.id).execution
    return execution && { status: execution.status, recoveryPending: execution.recoveryPending }
  }).toEqual({ status: 'succeeded', recoveryPending: false })
  const completed = workspace.service.chats.detail(chat.id).execution!
  workspace.service.store.deferNativeCleanup(chat.id)
  const closing = workspace.service.chats.detail(chat.id).execution
  expect(closing?.executionBackend).toBe('firecracker')
  expect(closing?.nativeCleanupPending).toBe(true)
  await signIn(page, `/chats/${chat.id}`)
  await expect(page.getByRole('button', { name: 'Stop response' })).toBeVisible()
  const following = randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: following, text: 'Keep this for the next turn' })
  await page.getByRole('button', { name: 'Stop response' }).click()

  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('cancelled')
  const stopped = workspace.service.chats.detail(chat.id)
  expect(stopped.paused).toBe(true)
  expect(stopped.execution?.finishedAt).toBe(completed.finishedAt)
  expect(stopped.execution?.sessionId).toBe(completed.sessionId)
  expect(workspace.service.store.chatMessages(chat.id).find(message => message.id === following)?.status).toBe('queued')
})

test('native Codex reconnect notices remain visible until work continues', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'fixture:codex-reconnect fixture:chat-hang',
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('running')
  await signIn(page, `/chats/${chat.id}`)
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expect(page.getByText('Connection interrupted', { exact: true })).toBeVisible()
    await expect(page.getByText('Reconnecting... 2/5', { exact: true })).toBeVisible()
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
  }

  await expect(page.getByText('Ignored retry notification', { exact: true })).toHaveCount(0)
  const active = (await workspace.api(`/api/chats/${chat.id}`)).execution
  expect(active.retry ?? null).toBeNull()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'finish now', mode: 'steer' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  const completed = (await workspace.api(`/api/chats/${chat.id}`)).execution
  expect(completed.chatId).toBe(active.chatId)
  expect(completed.sessionId).toBe(active.sessionId)
  expect(completed.retry).toBeNull()
  await expect(page.getByText('Connection interrupted', { exact: true })).toHaveCount(0)
})

test('queued Claude conversation explains the missing account and continues after sign-in', async ({ page, workspace }) => {
  test.setTimeout(90000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Keep this request while connecting', provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.accountRequired).toBe('claude')
  expect((await workspace.api(`/api/chats/${chat.id}`)).execution.accountWaitReason).toBe('Connect a Claude Code account in Connections before running this agent.')
  await signIn(page, `/chats/${chat.id}`)
  await page.setViewportSize({ width: 390, height: 844 })
  const conversation = page.getByRole('region', { name: 'Chat workspace', exact: true })
  await expect(conversation.getByText('Claude Code account needed', { exact: true })).toBeVisible({ timeout: 30000 })
  await expect(page.getByText('Waiting for a Claude Code account', { exact: true })).toBeVisible()
  await expect(conversation.locator('.agent-working')).toHaveCount(0)
  await page.getByRole('link', { name: 'Open Connections', exact: true }).click()
  await expect(page).toHaveURL(workspacePath('/connections'))
  await page.getByRole('button', { name: 'Add Claude Code account', exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Continue to sign-in' }).click()
  const dialog = page.getByRole('dialog', { name: 'Connect your Claude account' })
  await dialog.getByLabel('Claude authorization code').fill('fixture-code')
  await dialog.getByRole('button', { name: 'Finish sign-in' }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')
  expect((await workspace.api(`/api/chats/${chat.id}`)).execution.accountRequired).toBeNull()
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await expect(page.getByText('Claude fixture completed', { exact: true })).toBeVisible()
  await expect(page.getByText('Claude Code account needed', { exact: true })).toHaveCount(0)
  await expect(page.locator('.activity-message').getByText('Keep this request while connecting', { exact: true })).toHaveCount(1)
})

async function mockCodexModels(page: Page, fastEfforts: string[], deepEfforts?: string[]) {
  const efforts = (values: string[]) => values.map(reasoningEffort => ({ reasoningEffort, description: '' }))
  const models = [{
    model: 'fixture-fast',
    displayName: 'Quick coder',
    description: 'Fast everyday coding',
    hidden: false,
    isDefault: true,
    defaultReasoningEffort: 'low',
    supportedReasoningEfforts: efforts(fastEfforts),
    routes: [],
    serviceTiers: [{ id: 'priority', name: 'Priority' }],
    defaultServiceTier: null,
    resolvedModel: null,
  }]
  if (deepEfforts) {
    models.push({
      model: 'fixture-deep',
      displayName: 'Deep thinker',
      description: 'Complex investigations',
      hidden: false,
      isDefault: false,
      defaultReasoningEffort: 'high',
      supportedReasoningEfforts: efforts(deepEfforts),
      routes: [],
      serviceTiers: [],
      defaultServiceTier: null,
      resolvedModel: null,
    })
  }

  await page.route('**/codex/models', route => route.fulfill({
    json: {
      models,
      checkedAt: Date.now(),
      stale: false,
      error: '',
    },
  }))
}

test('same-provider quota resume submits the saved turn with the picker-applied speed', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat, turnId, before } = await createFailedCodexQuotaChat(workspace, {
    model: 'fixture-fast',
    reasoning: 'low',
    speed: 'priority',
  }, {
    message: 'Your workspace is out of credits. Ask your workspace owner to refill in order to continue.',
    codexErrorInfo: 'usageLimitExceeded',
  })

  await mockCodexModels(page, ['low'], ['high', 'ultra'])
  const resumeRequests: Record<string, unknown>[] = []
  await installResumeDiagnosticProbe(page)
  await page.route(`**/chats/${chat.id}/resume`, async (route) => {
    expect(route.request().method()).toBe('POST')
    resumeRequests.push(route.request().postDataJSON())
    await route.fulfill({ json: { ...before, status: 'queued', resumeAvailable: false } })
  })

  await signIn(page, `/chats/${chat.id}`)
  const card = page.getByRole('status', { name: 'Coding agent quota reached' })
  await expect(card).toBeVisible()
  await expect(card).toContainText('Resume with another Codex account if one is available.')
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await picker.click()
  const menu = page.getByRole('dialog', { name: 'Agent & model' })
  const inheritedModel = menu.getByRole('radio', { name: 'Quick coder', exact: true })
  await expect(inheritedModel).toHaveAttribute('aria-checked', 'true')
  await expect(inheritedModel).toContainText('Conversation default')
  const selectedModel = menu.getByRole('radio', { name: 'Deep thinker', exact: true })
  await selectedModel.click()
  await expect(selectedModel).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('radio', { name: 'Ultra', exact: true }).click()
  await expect(menu.getByRole('radiogroup', { name: 'Speed' })).toContainText('Standard')
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Deep thinker · Ultra reasoning/)
  await card.getByRole('button', { name: 'Resume conversation', exact: true }).click()
  await expectSingleResumeRequest(page, () => resumeRequests.length)

  expect(resumeRequests[0]).toMatchObject({
    chatId: chat.id,
    turnId,
    selection: { model: 'fixture-deep', reasoning: 'ultra', speed: 'standard' },
  })
  expect(workspace.service.store.chatMessages(chat.id).map(message => message.id)).toContain(turnId)
})

test('same-provider quota resume retries a prelaunch turn without selection', async ({ page, workspace }) => {
  const failed = await createFailedCodexQuotaChat(workspace, {
    model: '',
    reasoning: '',
    speed: '',
  })
  workspace.service.store.updateRun(failed.chat.id, { resumeAvailable: false })
  await useRelayForHttpMocks(page)

  const requests: Record<string, unknown>[] = []
  await installResumeDiagnosticProbe(page)
  await page.route(`**/chats/${failed.chat.id}/resume`, async (route) => {
    requests.push(route.request().postDataJSON())
    await route.fulfill({ json: { ...failed.before, status: 'queued', resumeAvailable: false } })
  })
  await page.route(`**/chats/${failed.chat.id}/pause`, async (route) => {
    await route.fulfill({ json: { paused: false } })
  })

  await signIn(page, `/chats/${failed.chat.id}`)
  const card = page.getByRole('status', { name: 'Coding agent quota reached' })
  await expect(card).toBeVisible()
  await card.getByRole('button', { name: 'Resume conversation', exact: true }).click()
  await expectSingleResumeRequest(page, () => requests.length)

  expect(requests[0]).toMatchObject({
    chatId: failed.chat.id,
    turnId: failed.turnId,
  })
  expect(requests[0]).not.toHaveProperty('selection')
})

test('same-provider quota resume preserves an inherited blank model', async ({ page, workspace }) => {
  const unchanged = await createFailedCodexQuotaChat(workspace, {
    model: '',
    reasoning: '',
    speed: '',
  })
  const speedOnly = await createFailedCodexQuotaChat(workspace, {
    model: '',
    reasoning: '',
    speed: 'priority',
  })
  const reasoningOnly = await createFailedCodexQuotaChat(workspace, {
    model: '',
    reasoning: '',
    speed: '',
  })
  await useRelayForHttpMocks(page)
  await installResumeDiagnosticProbe(page)
  await mockCodexModels(page, ['low', 'high'])

  const requests = new Map<string, Record<string, unknown>[]>()
  for (const saved of [unchanged, speedOnly, reasoningOnly]) {
    const body: Record<string, unknown>[] = []
    requests.set(saved.chat.id, body)
    await page.route(`**/chats/${saved.chat.id}/resume`, async (route) => {
      body.push(route.request().postDataJSON())
      await route.fulfill({ json: { ...saved.before, status: 'queued', resumeAvailable: false } })
    })
  }

  await signIn(page, `/chats/${unchanged.chat.id}`)
  const unchangedCard = page.getByRole('status', { name: 'Coding agent quota reached' })
  await expect(unchangedCard).toBeVisible()
  await unchangedCard.getByRole('button', { name: 'Resume conversation', exact: true }).click()
  await expectSingleResumeRequest(page, () => requests.get(unchanged.chat.id)!.length)
  expect(requests.get(unchanged.chat.id)![0]).not.toHaveProperty('selection')

  await signIn(page, `/chats/${speedOnly.chat.id}`)
  const speedCard = page.getByRole('status', { name: 'Coding agent quota reached' })
  await expect(speedCard).toBeVisible()
  await page.getByRole('button', { name: /^Agent, model, reasoning and speed/ }).click()
  const speedMenu = page.getByRole('dialog', { name: 'Agent & model' })
  const inheritedModel = speedMenu.getByRole('radiogroup', { name: 'Model' })
    .getByRole('radio', { name: 'Quick coder', exact: true })
  await expect(inheritedModel).toHaveAttribute('aria-checked', 'true')
  await expect(inheritedModel).toContainText('Conversation default')
  await speedMenu.getByRole('radiogroup', { name: 'Speed' })
    .getByRole('radio', { name: 'Standard', exact: true })
    .click()
  await speedMenu.getByRole('button', { name: 'Close', exact: true }).click()
  await speedCard.getByRole('button', { name: 'Resume conversation', exact: true }).click()
  await expectSingleResumeRequest(page, () => requests.get(speedOnly.chat.id)!.length)
  expect(requests.get(speedOnly.chat.id)![0]).toMatchObject({
    chatId: speedOnly.chat.id,
    turnId: speedOnly.turnId,
    selection: {
      model: '',
      preserveModel: true,
      reasoning: '',
      speed: 'standard',
    },
  })

  await signIn(page, `/chats/${reasoningOnly.chat.id}`)
  const reasoningCard = page.getByRole('status', { name: 'Coding agent quota reached' })
  await expect(reasoningCard).toBeVisible()
  await page.getByRole('button', { name: /^Agent, model, reasoning and speed/ }).click()
  const reasoningMenu = page.getByRole('dialog', { name: 'Agent & model' })
  await reasoningMenu.getByRole('radiogroup', { name: 'Reasoning' })
    .getByRole('radio', { name: 'High', exact: true })
    .click()
  await reasoningMenu.getByRole('button', { name: 'Close', exact: true }).click()
  await reasoningCard.getByRole('button', { name: 'Resume conversation', exact: true }).click()
  await expectSingleResumeRequest(page, () => requests.get(reasoningOnly.chat.id)!.length)
  expect(requests.get(reasoningOnly.chat.id)![0]).toMatchObject({
    chatId: reasoningOnly.chat.id,
    turnId: reasoningOnly.turnId,
    selection: {
      model: '',
      preserveModel: true,
      reasoning: 'high',
      speed: 'standard',
    },
  })
})

// Each resume has its own real failed turn, request probe and Playwright deadline.
async function openQuotaResume(page: Page, workspace: Workspace, reasoning: string, speed: string) {
  await useRelayForHttpMocks(page)
  const { chat, turnId, before } = await createFailedCodexQuotaChat(workspace, {
    model: 'fixture-fast',
    reasoning,
    speed,
  })
  await mockCodexModels(page, ['low', 'high'], ['low', 'high'])
  const requests: Record<string, unknown>[] = []
  await installResumeDiagnosticProbe(page)
  await page.route(`**/chats/${chat.id}/resume`, async (route) => {
    requests.push(route.request().postDataJSON())
    await route.fulfill({ json: { ...before, status: 'queued', resumeAvailable: false } })
  })

  await signIn(page, `/chats/${chat.id}`)
  const card = page.getByRole('status', { name: 'Coding agent quota reached' })
  await expect(card).toBeVisible()
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  const menu = page.getByRole('dialog', { name: 'Agent & model' })

  async function resume() {
    await card.getByRole('button', { name: 'Resume conversation', exact: true }).click()
    await expectSingleResumeRequest(page, () => requests.length)
    expect(requests[0]).toMatchObject({ chatId: chat.id, turnId })
    return requests[0]
  }

  return { picker, menu, resume }
}

test('same-provider quota resume uses the new model default', async ({ page, workspace }) => {
  const { picker, menu, resume } = await openQuotaResume(page, workspace, 'low', 'priority')
  await picker.click()
  const selectedModel = menu.getByRole('radio', { name: 'Deep thinker', exact: true })
  await selectedModel.click()
  const changedDefault = menu.getByRole('radiogroup', { name: 'Reasoning' })
    .getByRole('radio', { name: 'High', exact: true })
  await expect(changedDefault).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Deep thinker · High reasoning/)
  expect(await resume()).toMatchObject({ selection: { model: 'fixture-deep', reasoning: 'high', speed: 'standard' } })
})

test('same-provider quota resume keeps the saved effort when changing speed', async ({ page, workspace }) => {
  const { picker, menu, resume } = await openQuotaResume(page, workspace, 'high', 'priority')
  await expect(picker).toHaveAccessibleName(/Quick coder · High reasoning/)
  await picker.click()
  const savedDefault = menu.getByRole('radiogroup', { name: 'Reasoning' })
    .getByRole('radio', { name: 'High', exact: true })
  await expect(savedDefault).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('radiogroup', { name: 'Speed' }).getByRole('radio', { name: 'Standard', exact: true }).click()
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Quick coder · High reasoning/)
  expect(await resume()).toMatchObject({ selection: { model: 'fixture-fast', reasoning: 'high', speed: 'standard' } })
})

test('same-provider quota resume leaves inherited settings untouched', async ({ page, workspace }) => {
  const { picker, resume } = await openQuotaResume(page, workspace, '', '')
  await expect(picker).toHaveAccessibleName(/Quick coder · Low reasoning/)
  expect(await resume()).not.toHaveProperty('selection')
})

test('same-provider quota resume preserves an inherited empty effort when changing speed', async ({ page, workspace }) => {
  const { picker, menu, resume } = await openQuotaResume(page, workspace, '', 'priority')
  await expect(picker).toHaveAccessibleName(/Quick coder · Low reasoning/)
  await picker.click()
  const inheritedEffort = menu.getByRole('radiogroup', { name: 'Reasoning' })
    .getByRole('radio', { name: 'Low', exact: true })
  await expect(inheritedEffort).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('radiogroup', { name: 'Speed' }).getByRole('radio', { name: 'Standard', exact: true }).click()
  await expect(inheritedEffort).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Quick coder · Low reasoning/)
  expect(await resume()).toMatchObject({ selection: { model: 'fixture-fast', reasoning: '', speed: 'standard' } })
})

test('same-provider quota resume sends the explicit default effort with a speed change', async ({ page, workspace }) => {
  const { picker, menu, resume } = await openQuotaResume(page, workspace, 'high', 'priority')
  await picker.click()
  const explicitModelDefault = menu.getByRole('radiogroup', { name: 'Reasoning' })
    .getByRole('radio', { name: 'Low', exact: true })
  await explicitModelDefault.click()
  await expect(explicitModelDefault).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('radiogroup', { name: 'Speed' })
    .getByRole('radio', { name: 'Standard', exact: true })
    .click()
  await expect(explicitModelDefault).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  expect(await resume()).toMatchObject({ selection: { model: 'fixture-fast', reasoning: 'low', speed: 'standard' } })
})

test('same-provider quota resume sends the explicit default effort without a speed change', async ({ page, workspace }) => {
  const { picker, menu, resume } = await openQuotaResume(page, workspace, 'high', '')
  await picker.click()
  await menu.getByRole('radiogroup', { name: 'Reasoning' })
    .getByRole('radio', { name: 'Low', exact: true })
    .click()
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  expect(await resume()).toMatchObject({ selection: { model: 'fixture-fast', reasoning: 'low', speed: 'standard' } })
})

test('same-provider quota resume clears default intent when returning to the saved effort', async ({ page, workspace }) => {
  const { picker, menu, resume } = await openQuotaResume(page, workspace, 'high', '')
  await picker.click()
  await menu.getByRole('radiogroup', { name: 'Reasoning' })
    .getByRole('radio', { name: 'Low', exact: true })
    .click()
  await menu.getByRole('radiogroup', { name: 'Reasoning' })
    .getByRole('radio', { name: 'High', exact: true })
    .click()
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  expect(await resume()).not.toHaveProperty('selection')
})

// Each Chromium and WebKit journey starts with its own account read budget.
test('starts project chats, steers, edits the queue and preserves a compact mobile composer', async ({ page, workspace }) => {
  // This long journey nears 30 seconds in WebKit on a slow runner.
  test.setTimeout(60000)
  initializeRepository(workspace.projectPath)
  await signIn(page, '/projects')
  await page.getByRole('link', { name: 'New task in Design system', exact: true }).click()
  await expectTarget(page, 'Agent', 'Main agent')
  await expectTarget(page, 'Project', 'Design system')
  await page.setViewportSize({ width: 1440, height: 1000 })
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('chat-new-desktop-light.png'), animations: 'disabled' })
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Review our component architecture. fixture:chat-hang')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
  const chatKey = new URL(page.url()).pathname.split('/').at(-1)!
  const chatId = (await workspace.api(`/api/chats/${chatKey}`)).id
  const pendingMessages = async (): Promise<ChatMessage[]> => (await workspace.api(`/api/chats/${chatId}`)).messages

  // The header stays quiet while the agent works: the avatar's ring says it.
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  await expect(page.getByTestId('conversation-panel').locator('.avatar-orbit')).toHaveCount(1)
  await page.getByRole('button', { name: 'Close conversation panel' }).click()
  // Closing the desktop panel moves the queue button. Let the workspace settle before clicking it.
  await page.locator('.chat-workspace').evaluate(el => Promise.allSettled(el.getAnimations().map(a => a.finished)))
  await expect(page.getByTestId('agent-actions').filter({ hasText: 'Followed the run' })).toHaveCount(0)
  await expect(page.locator('.activity-message').filter({ hasText: 'Review our component architecture' })).toBeVisible()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Add a regression test for the composer')
  await page.getByRole('button', { name: 'Send after this turn', exact: true }).click()
  await expect(page.getByTestId('queued-message')).toHaveCount(1)
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  const editedText = 'Add a regression test for keyboard navigation'
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill(editedText)
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  // Saving an edit while the agent works keeps the message queued for the next turn.
  await expect(page.getByTestId('queued-message')).toContainText(editedText)
  await expect.poll(async () => (await pendingMessages()).find(message => message.text === editedText)?.mode).toBe('queue')
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Focus on accessibility first.')
  await page.getByRole('button', { name: 'Send now' }).click()
  await expect(page.locator('.activity-message').filter({ hasText: 'Focus on accessibility first.' }).first()).toBeVisible()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Consider the mobile experience too')
  await page.setViewportSize({ width: 390, height: 844 })
  // Phones show work the same way: the ring on the header's avatar.
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  await expect(page.getByTestId('conversation-panel').locator('.avatar-orbit')).toHaveCount(1)
  await page.getByRole('button', { name: 'Close conversation panel' }).click()
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect(page.getByRole('navigation', { name: 'Workspace navigation' })).toBeHidden()
  await expectSingleScroll(page)
  await expect(page.getByRole('button', { name: 'Send after this turn', exact: true })).toBeInViewport()
  await page.screenshot({ path: test.info().outputPath('chat-mobile-dark.png'), animations: 'disabled' })
  await page.emulateMedia({ colorScheme: 'light' })
  await page.screenshot({ path: test.info().outputPath('chat-mobile-light.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 320, height: 600 })
  await expect(page.getByRole('button', { name: 'Send after this turn', exact: true })).toBeInViewport()
  await page.emulateMedia({ colorScheme: 'dark' })
  await expectSingleScroll(page)
  await expect(page.getByRole('button', { name: 'Send now' })).toBeInViewport()
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.screenshot({ path: test.info().outputPath('chat-desktop-dark.png'), animations: 'disabled' })
  await page.emulateMedia({ colorScheme: 'light' })
  await page.screenshot({ path: test.info().outputPath('chat-desktop-light.png'), animations: 'disabled' })
  await page.reload()
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Consider the mobile experience too')
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('finish now')
  await page.getByRole('button', { name: 'Send now' }).click()

  // The steer finishes the active turn. The edited message needs a new turn before Codex can acknowledge it.
  const editedMessage = page.locator('.activity-message').filter({ hasText: editedText })
  await expect(editedMessage.getByTestId('message-delivered')).toBeVisible({ timeout: 15000 })
  await expect.poll(pendingMessages).toEqual([])
  await expectChatReady(page)

  // The HTTP window omits delivered messages. Verify the saved edit in the full history.
  const { messages } = workspace.service.chats.detail(chatId)
  expect(messages.find(message => message.text === editedText)).toMatchObject({ mode: 'queue', status: 'delivered' })
  expect(messages.filter(message => message.status !== 'delivered')).toHaveLength(0)
  await expect(editedMessage.last()).toBeVisible()
  await page.goto(workspacePath('/agents'))
  await page.locator('li[data-agent-card]').filter({ has: page.getByRole('heading', { name: 'Release engineer', exact: true }) }).getByRole('link', { name: /New task/ }).click()
  await expectTarget(page, 'Agent', 'Release engineer')
})

test('undoing an edit while Send is in flight leaves the composer empty after reload', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', { agentId: MAIN_AGENT_ID })
  await signIn(page, `/chats/${chat.slug}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const text = 'Do not restore these sent words'
  await composer.fill(text)

  const messages = `**/api/chats/${chat.id}/messages`
  const { promise: entered, resolve: enter } = Promise.withResolvers<void>()
  const { promise: gate, resolve: release } = Promise.withResolvers<void>()
  await page.route(messages, async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()

    enter()
    await gate
    return route.continue()
  })
  try {
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await entered
    await composer.press('End')
    await composer.press('x')
    await expect(composer).toHaveValue(`${text}x`)
    await composer.press('Backspace')
    await expect(composer).toHaveValue(text)
    release()
    await expect(composer).toHaveValue('')
    await page.reload()
    await expect(composer).toHaveValue('')
  }
  finally {
    release()
  }
})

test('sending with full session storage preserves the empty Plan composer on reload', async ({ page, workspace }) => {
  await enableChatPlan(workspace.api)
  const chat = await workspace.api('/api/chats', 'POST', { agentId: MAIN_AGENT_ID })
  await signIn(page, `/chats/${chat.slug}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const plan = page.getByRole('button', { name: 'Plan first', exact: true })
  await expect(plan).toBeEnabled()
  await fillSessionStorage(page)
  await plan.click()
  await expect(plan).toHaveAttribute('aria-pressed', 'true')
  await composer.fill('Plan a rehearsal before making changes')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(composer).toHaveValue('')
  await expect(plan).toHaveAttribute('aria-pressed', 'true')
  await page.reload()
  await expect(composer).toHaveValue('')
  await expect(plan).toHaveAttribute('aria-pressed', 'true')
})

async function createGitReviewChat({ projectPath, service, api }: Workspace) {
  initializeRepository(projectPath)
  const original = 'export const tone = \'red\'\n'
  writeFileSync(path.join(projectPath, 'palette.ts'), original)
  execFileSync('git', ['-C', projectPath, 'add', 'palette.ts'])
  execFileSync('git', ['-C', projectPath, '-c', 'user.name=Test', '-c', 'user.email=test@example.test', 'commit', '-m', 'Initial palette'])
  const projectId = service.store.projects()[0]!.id
  const chat = await api('/api/chats', 'POST', { projectId })
  const endpoint = `/api/chats/${chat.id}/review`
  const latestTurn = async () => {
    const { revisions } = await api(endpoint, 'POST', { action: 'list' })
    return revisions.find((item: { kind: string }) => item.kind === 'turn')
  }

  return {
    chat,
    projectId,
    original,
    endpoint,
    latestTurn,
  }
}

test('keeps the final Git turn diff when the adapter fails after editing files', async ({ workspace }) => {
  test.setTimeout(60000)
  const {
    chat,
    projectId,
    endpoint,
    latestTurn,
  } = await createGitReviewChat(workspace)
  const turnId = randomUUID()
  const route = `/api/chats/${chat.id}`
  await workspace.api(`${route}/messages`, 'POST', {
    id: turnId,
    text: 'Update the theme. fixture:review-changes fixture:fail',
  })
  await expect.poll(async () => (await workspace.api(route)).execution?.status, { timeout: 30000 }).toBe('failed')

  const turn = await latestTurn()
  expect(turn).toMatchObject({
    turnId,
    projectId,
    status: 'failed',
    count: 2,
  })

  // A provisional sample can inherit the failure status, but only a final capture is current.
  const { revision } = turn
  const detail = await workspace.api(endpoint, 'POST', { action: 'open', revision })
  expect(detail.latest).toBe(true)
  expect(detail.files).toMatchObject([
    { path: 'palette.ts', kind: 'modified' },
    { path: 'theme.ts', kind: 'added' },
  ])
  const { lines } = await workspace.api(endpoint, 'POST', {
    action: 'file',
    revision,
    path: 'palette.ts',
    offset: 0,
  })
  expect(lines).toEqual([
    { oldLine: 1, newLine: null, text: 'export const tone = \'red\'' },
    { oldLine: null, newLine: 1, text: 'export const tone = \'blue\'' },
  ])

  const events = JSON.stringify(workspace.service.store.events(chat.id))
  expect(events).toContain('The fixture task failed.')
  expect(events).not.toContain('@review')
})

test('a stopped Git turn keeps its diff and requires a final capture to guide or send a review', async ({ workspace }) => {
  test.setTimeout(120000)
  const {
    chat,
    projectId,
    endpoint,
    latestTurn,
  } = await createGitReviewChat(workspace)
  const route = `/api/chats/${chat.id}`
  const { api } = workspace

  // Carry a real draft into the next turn so the send check has a valid batch and anchor.
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Update the theme. fixture:review-changes')
  const { version } = await api(endpoint, 'POST', {
    action: 'draft',
    revision: (await latestTurn()).revision,
    id: randomUUID(),
    path: 'palette.ts',
    side: 'new',
    line: 1,
    comment: 'Keep blue as the main tone',
  })
  const guide = (revision: string) => api(endpoint, 'POST', { action: 'guide', revision })
  const send = (revision: string) => api(endpoint, 'POST', { action: 'send', revision, version })
  const expectProvisional = async (revision: string) => {
    await expect(guide(revision)).rejects.toThrow(/latest verified revision/)
    await expect(send(revision)).rejects.toThrow(/latest verified revision/)
    expect(workspace.service.chats.detail(chat.id).messages).toHaveLength(2)
  }

  const turnId = randomUUID()
  await api(`${route}/messages`, 'POST', {
    id: turnId,
    text: 'Add an accent. fixture:review-accent fixture:hang',
  })
  // The first sample with an edit replaces the empty placeholder after 30 seconds.
  const expected = { turnId, projectId, count: 1 }
  await expect.poll(latestTurn, { timeout: 65000, intervals: [1000, 2000] })
    .toMatchObject({ ...expected, status: 'partial' })
  const sample = await latestTurn()
  await expectProvisional(sample.revision)
  await api(`${route}/stop`, 'POST', {})
  await expect.poll(async () => (await api(route)).execution?.status, { timeout: 20000 }).toBe('cancelled')

  const turn = await latestTurn()
  expect(turn).toMatchObject({ ...expected, status: 'cancelled' })
  const { revision } = turn
  const detail = await api(endpoint, 'POST', { action: 'open', revision })
  expect(detail.files).toMatchObject([{ path: 'palette.ts', added: 1, removed: 0 }])
  expect(detail.drafts).toMatchObject([{ stale: false, line: 1 }])
  const { lines } = await api(endpoint, 'POST', {
    action: 'file',
    revision,
    path: 'palette.ts',
    offset: 0,
  })
  expect(lines).toEqual([
    { oldLine: 1, newLine: 1, text: 'export const tone = \'blue\'' },
    { oldLine: null, newLine: 2, text: 'export const accent = \'green\'' },
  ])

  // If the final capture times out during Stop, settlement preserves the same sample ID.
  if (revision === sample.revision) {
    expect(detail.latest).toBe(false)
    expect(turn.warnings).toContainEqual(expect.stringContaining('earlier sample'))
    await expectProvisional(revision)
  }
  else {
    expect(detail.latest).toBe(true)
    expect((await guide(revision)).guide).toContain('palette.ts')
    expect((await send(revision)).drafts).toEqual([])
    expect(workspace.service.chats.detail(chat.id).messages.at(-1)).toMatchObject({
      id: version,
      text: expect.stringContaining('Keep blue as the main tone'),
    })
  }
})

test('reviews a Git turn on desktop and sends all saved comments together on mobile', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const { projectPath, service } = workspace
  const { chat, original } = await createGitReviewChat(workspace)
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Update the theme. fixture:review-changes')
  await useRelayForHttpMocks(page)
  await signIn(page, `/chats/${chat.id}`)

  const open = async () => {
    const panel = await openChatDetails(page)
    await panel.action('Review changes').click()
  }

  const review = page.getByRole('dialog', { name: 'Review changes' })
  const comment = async (side: string, text: string) => {
    await review.getByRole('button', { name: `Comment on ${side} line 1` }).click()
    const editor = page.getByRole('dialog', { name: 'Add review comment' })
    await editor.getByRole('textbox', { name: 'Comment' }).fill(text)
    await editor.getByRole('button', { name: 'Save draft' }).click()
    await expect(editor).toBeHidden()
  }

  // Hold the real patch in its provisional UI state independently of the
  // worker's sampling timer. All file reads and mutations hit the installation.
  const endpoint = `/api/chats/${chat.id}/review`
  await page.route(`**${endpoint}`, async (route) => {
    if (route.request().postDataJSON().action !== 'open')
      return route.continue()
    const response = await route.fetch()
    expect(response.ok()).toBe(true)
    const detail = await response.json()
    detail.revision.status = 'partial'
    detail.latest = false
    for (const file of detail.files) {
      if (file.path === 'palette.ts') {
        file.oldMode = '100644'
        file.newMode = '100755'
        file.oldNoNewline = true
        file.newNoNewline = false
      }
    }

    return route.fulfill({ response, json: detail })
  })
  await open()
  await review.getByRole('button', { name: 'palette.ts', exact: true }).click()
  await expect(review).toContainText('Wait until the turn ends to add comments.')
  await expect(review.getByRole('region', { name: 'File diff' })).toContainText('Mode 100644 → 100755 · No final newline on the old side')
  for (const side of ['old', 'new'])
    await expect(review.getByRole('button', { name: `Comment on ${side} line 1` })).toBeDisabled()
  await page.unroute(`**${endpoint}`)
  await review.getByRole('button', { name: 'Refresh review' }).click()
  await expect(review).toContainText('Choose an old or new line number')
  await expect(review.getByRole('region', { name: 'File diff' })).not.toContainText('No final newline')
  const turns = review.getByRole('combobox', { name: 'Turn' })
  const comparisons = review.getByRole('combobox', { name: 'Comparison' })
  await expect(turns.locator('option')).toHaveCount(1)
  await expect(turns.locator('option:checked')).toContainText('Update the theme.')
  await expect(comparisons.locator('option')).toHaveCount(4)
  const turn = await comparisons.inputValue()
  await comparisons.selectOption({ index: 1 })
  await expect(comparisons.locator('option:checked')).toContainText('Uncommitted')
  await comparisons.selectOption(turn)
  await expect(review.getByRole('region', { name: 'File diff' })).toContainText('export const tone = \'blue\'')
  await review.getByRole('button', { name: 'Mark read' }).click()
  await expect(review).toContainText('1/2 read')
  const unread = review.getByRole('button', { name: 'Unread', exact: true })
  await unread.click()
  await expect(review.getByRole('button', { name: 'palette.ts' })).toHaveCount(0)
  await expect(review.getByRole('button', { name: 'theme.ts' })).toBeVisible()
  await unread.click()
  await expect(review.locator('.hljs-keyword').first()).toBeVisible()
  // Lose the first save acknowledgement, then fail the focus refresh while
  // the editor is still open. Reconnecting must retry the exact same draft.
  const retries: { id: string, revision: string }[] = []
  let offline = false
  await page.route(`**${endpoint}`, async (route) => {
    const input = route.request().postDataJSON()
    if (offline && input.action === 'list')
      return route.fulfill({ status: 503, json: { error: 'Review unavailable while offline' } })
    if (input.action !== 'draft')
      return route.continue()
    retries.push({ id: input.id, revision: input.revision })
    const response = await route.fetch()
    expect(response.ok()).toBe(true)
    if (retries.length === 1)
      return route.fulfill({ status: 503, json: { error: 'Review acknowledgement unavailable' } })
    return route.fulfill({ response })
  })
  await review.getByRole('button', { name: 'Comment on old line 1' }).click()
  const editor = page.getByRole('dialog', { name: 'Add review comment' })
  const field = editor.getByRole('textbox', { name: 'Comment' })
  const save = editor.getByRole('button', { name: 'Save draft' })
  await field.fill('Check MY_SECRET=synthetic-password')
  await expect(field).toHaveValue('Check MY_⟦hidden⟧')
  await field.fill('Keep red for warnings')
  await save.click()
  await expect(editor.getByRole('alert')).toContainText('Review acknowledgement unavailable')
  offline = true
  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  await expect(editor.getByRole('alert')).toContainText('Review unavailable while offline')
  await expect(field).toHaveValue('Keep red for warnings')
  await expect(save).toBeDisabled()
  offline = false
  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  await expect(save).toBeEnabled()
  await expect(field).toHaveValue('Keep red for warnings')
  await save.click()
  await expect(editor).toBeHidden()
  expect(retries).toHaveLength(2)
  expect(retries[1]).toEqual(retries[0])
  await page.unroute(`**${endpoint}`)
  await comment('new', 'Check the blue contrast')
  await review.getByRole('button', { name: 'theme.ts', exact: true }).click()
  await comment('new', 'Add a light option')
  await review.getByRole('button', { name: 'Guide', exact: true }).click()
  await review.getByRole('button', { name: 'Generate review guide' }).click()
  await expect(review.getByRole('region', { name: 'Review guide' }).locator('pre')).not.toBeEmpty()
  await review.getByRole('button', { name: 'Diff', exact: true }).click()
  await page.screenshot({ path: test.info().outputPath('code-review-desktop.png'), animations: 'disabled' })
  await review.getByRole('button', { name: 'Close dialog' }).click()

  await page.setViewportSize({ width: 390, height: 844 })
  await open()
  await expect(review).toContainText('1/2 read')
  await review.getByRole('button', { name: 'Drafts (3)' }).click()
  await expect(review.getByRole('article')).toHaveCount(3)
  await expect(review).toContainText('palette.ts · old line 1')
  await expect(review).toContainText('export const tone = \'red\'')
  await expect(review).toContainText('export const theme = \'dark\'')
  await page.screenshot({ path: test.info().outputPath('code-review-mobile.png'), animations: 'disabled' })
  // Drop only the response, after the real queue transaction has committed.
  // Live reconciliation may clear the drafts first. Replay the exact original
  // request, as another connection retrying the same batch would do.
  const lost = page.waitForEvent('requestfailed', request => request.url().endsWith(endpoint) && request.postDataJSON().action === 'send')
  await page.route(`**${endpoint}`, async (route) => {
    if (route.request().postDataJSON().action !== 'send')
      return route.continue()
    const response = await route.fetch()
    expect(response.ok()).toBe(true)
    return route.abort('failed')
  })
  await review.getByRole('button', { name: 'Send review (3)' }).click()
  const batch = (await lost).postDataJSON()
  const replay = await workspace.api(endpoint, 'POST', batch)
  expect(replay.drafts).toEqual([])
  await page.reload()
  await open()
  await expect(review.getByRole('button', { name: 'Drafts (0)' })).toBeVisible()
  await expect.poll(() => service.chats.detail(chat.id).messages.map(item => item.text))
    .toEqual([expect.stringContaining('fixture:review-changes'), expect.stringMatching(/Keep red for warnings/)])
  const message = service.chats.detail(chat.id).messages.at(-1)!
  expect(message.id).toBe(batch.version)
  const sent = message.text
  expect(sent).toContain('Check the blue contrast')
  expect(sent).toContain('Add a light option')
  await review.getByRole('button', { name: 'Close dialog' }).click()
  const receipt = page.getByRole('region', { name: 'Code review', exact: true })
  await expect(receipt).toContainText('3 comments · 2 files')
  await expect(receipt).not.toContainText('"annotations"')
  await expect(receipt.locator('details')).toHaveCount(2)
  await expect(receipt.locator('.hljs-keyword').first()).toBeVisible()
  await expect(receipt).toContainText('Old L1')
  await expect(receipt).toContainText('New L1')
  await expect(receipt.getByText('Keep red for warnings')).toBeVisible()
  await expect(receipt.getByText('Check the blue contrast')).toBeVisible()
  await expect(receipt.getByText('Add a light option')).toBeVisible()
  await expect(page.getByTestId('conversation-panel')).toBeHidden()
  await receipt.scrollIntoViewIfNeeded()
  await expect.poll(() => receipt.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
  await receipt.screenshot({ path: test.info().outputPath('sent-review-mobile.png'), animations: 'disabled' })
  await receipt.locator('summary').filter({ hasText: 'palette.ts' }).click()
  await expect(receipt.getByText('Keep red for warnings')).toBeHidden()
  await expect(receipt.getByText('Add a light option')).toBeVisible()
  await receipt.locator('summary').filter({ hasText: 'palette.ts' }).click()
  await page.setViewportSize({ width: 1360, height: 900 })
  await receipt.scrollIntoViewIfNeeded()
  await receipt.screenshot({ path: test.info().outputPath('sent-review-desktop.png'), animations: 'disabled' })
  expect(readFileSync(path.join(projectPath, 'palette.ts'), 'utf8')).toBe(original)
})

test('a sent code review preserves distinct spaces in file names', async ({ page, workspace }) => {
  const { chat } = await createGitReviewChat(workspace)
  const paths = ['src/my file.ts', 'src/my  file.ts']
  const review = {
    project: 'Design system',
    projectId: 'p',
    turnId: 't',
    revision: 'r',
    comparison: 'turn',
    base: 'a'.repeat(40),
    head: 'b'.repeat(40),
    annotations: paths.map(path => ({
      path,
      side: 'new',
      line: 1,
      excerpt: 'const x = 1',
      comment: 'Use a name',
    })),
  }
  await sendMessageAndWaitForSuccess(workspace, chat.id, reviewPrefix + JSON.stringify(review))
  await signIn(page, `/chats/${chat.id}`)
  const names = page.getByRole('region', { name: 'Code review', exact: true }).locator('summary bdi')
  await expect(names).toHaveCount(2)
  expect(await names.allInnerTexts()).toEqual(paths)
})

test('a queued code review stays readable before delivery and preserves the edit payload', async ({ page, workspace }) => {
  const { chat } = await createGitReviewChat(workspace)
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Update the theme. fixture:review-changes')
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await signIn(page, `/chats/${chat.id}`)
  const panel = await openChatDetails(page)
  await panel.action('Review changes').click()
  const review = page.getByRole('dialog', { name: 'Review changes' })
  await review.getByRole('button', { name: 'palette.ts' }).click()
  await review.getByRole('button', { name: 'Comment on old line 1', exact: true }).click()
  const editor = page.getByRole('dialog', { name: 'Add review comment' })
  await editor.getByRole('textbox').fill('Review the shade')
  await editor.getByRole('button', { name: 'Save draft' }).click()
  await review.getByRole('button', { name: 'Drafts (1)' }).click()
  await review.getByRole('button', { name: 'Send review (1)' }).click()
  await review.getByRole('button', { name: 'Back to conversation' }).click()
  const queued = page.getByTestId('queued-message')
  await expect(queued).toContainText('Code review · Design system · 1 comment · 1 file')
  await queued.getByRole('button', { name: /^Queued message options/ }).click()
  const sheet = page.getByTestId('queued-message-sheet')
  await expect(sheet.getByRole('region', { name: 'Code review' })).toContainText('Review the shade')
  const original = workspace.service.chats.detail(chat.id).messages.at(-1)!.text
  await sheet.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue(original)
})

test('pages a large code review without retaining earlier diffs', async ({ page, workspace }) => {
  test.setTimeout(90000)
  const { chat } = await createGitReviewChat(workspace)
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Update the theme. fixture:review-changes')
  await useRelayForHttpMocks(page)
  await signIn(page, `/chats/${chat.id}`)
  const files = Array.from({ length: 400 }, (_, i) => ({
    path: `src/group${Math.floor(i / 10)}/file${i}.ts`,
    added: i ? 1 : 4000,
    removed: 0,
    kind: 'added',
    read: false,
    binary: false,
    truncated: false,
  }))
  await page.route(`**/api/chats/${chat.id}/review`, async (route) => {
    const { action, offset } = route.request().postDataJSON()
    if (action === 'open') {
      const response = await route.fetch()
      return route.fulfill({ response, json: { ...await response.json(), files } })
    }

    if (action !== 'file')
      return route.continue()
    const lines = Array.from({ length: 200 }, (_, i) => ({
      newLine: offset + i + 1,
      text: `export const value${offset + i} = "sample" // line of TypeScript`,
    }))
    return route.fulfill({ json: { lines, nextOffset: offset < 3800 ? offset + 200 : null } })
  })
  const panel = await openChatDetails(page)
  await panel.action('Review changes').click()
  const diff = page.getByRole('region', { name: 'File diff' })
  await expect(diff).toContainText('value199 ')
  const times = await diff.evaluate(async (root) => {
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
    const samples = []
    for (let i = 1; i < 20; i++) {
      const start = performance.now()
      const next = Array.from(root.querySelectorAll('button')).find(b => b.textContent?.trim() === 'Next lines')
      next!.click()
      while (!root.textContent?.includes(`value${i * 200 + 199} `)) {
        if (performance.now() - start > 6000)
          throw new Error('Review page did not settle')
        await frame()
      }

      await frame()
      samples.push(Math.round(performance.now() - start))
    }

    return samples
  })
  const timings = test.info().outputPath('review-page-to-frame-ms.json')
  writeFileSync(timings, JSON.stringify(times))
  await test.info().attach('review-page-to-frame-ms', {
    path: timings,
    contentType: 'application/json',
  })
  await expect(diff).not.toContainText('value199 ')
  await expect(diff.locator('.hljs-keyword').first()).toBeVisible()
  expect(await diff.locator('code .hljs-comment').count()).toBeLessThan(100)
  await diff.getByRole('button', { name: 'Comment on new line 4000' }).scrollIntoViewIfNeeded()
  await expect(diff.locator('code').filter({ hasText: 'value3999' }).locator('.hljs-keyword').first()).toBeVisible()
  await expect(diff.getByRole('button', { name: /Comment on new/ })).toHaveCount(200)
  await expect(diff.getByRole('button', { name: 'Next lines' })).toBeDisabled()
})
