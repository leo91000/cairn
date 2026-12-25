import type { Page } from '@playwright/test'
import type { Workspace } from './fixtures'
import { randomUUID } from 'node:crypto'
import { sendMessageAndWaitForSuccess } from './chat-turn-setup'
import {
  signIn as authenticateWorkspace,
  expect,
  expectChatReady,
  expectPanelStatus,
  isolatedWorkspaceTest,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectClearScrollEdge, filList } from './navigation'

isolatedWorkspaceTest('a durable scheduled wait stays out of Unread and resumes after restart', async ({ page, workspace }) => {
  isolatedWorkspaceTest.setTimeout(90000)
  await workspace.api('/api/chats')
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Check CI and finish the original task' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  const wakeup = {
    id: randomUUID(),
    messageId: detail.execution.chatExecution.messageId,
    seconds: 420,
    reason: 'Wait for CI',
    createdAt: Date.now(),
    wakeAt: Date.now() + 420000,
  }
  workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, wakeup })
  workspace.service.store.event(chat.id, 'chat.sleep', wakeup.reason, wakeup)
  await workspace.restart()
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  const chatRow = page.locator(`[data-fil-key="chat:${chat.id}"]`)
  const waiting = filList(page).getByRole('region', { name: 'Waiting', exact: true })
  await expect(waiting.getByRole('button', { name: 'Waiting 1', exact: true })).toHaveAttribute('aria-expanded', 'true')
  await expect(filList(page).getByRole('region', { name: 'Unread', exact: true })).toHaveCount(0)
  await expect(waiting.locator(`[data-fil-key="chat:${chat.id}"]`)).toHaveCount(1)
  await expect(chatRow).toHaveAttribute('data-fil-kind', 'waiting')
  await expect(chatRow).not.toHaveAttribute('data-unread')

  await chatRow.getByRole('button', { name: /^Open “/ }).click()
  // One card in the conversation tells what it waits for, why and how long.
  const card = page.locator('.chat-wait')
  await expect(card).toHaveCount(1)
  await expect(card).toContainText(/Resumes at .+Wait for CI.*in \d+ min/)
  await expectPanelStatus(page, /^Resumes in \d+ min$/)
  await expect(page.getByRole('button', { name: 'Cancel scheduled wait', exact: true })).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Message' })).toHaveAttribute('placeholder', 'Reply now — this cancels the wait')
  // The Fil lists it apart, until it resumes.
  await expect(waiting.locator(`[data-fil-key="chat:${chat.id}"]`)).toContainText(/Resumes at .+\d min/)
  await expect(page.locator('.agent-waiting')).toHaveCount(0)
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expect(card).toBeVisible()
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
  }

  await page.getByRole('button', { name: 'Pause wait', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).paused).toBe(true)
  // Paused, it still names what it waits for and why.
  await expect(card).toContainText(/Resumes at .+Wait for CI.*Paused/)
  workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, wakeup: { ...wakeup, wakeAt: Date.now() } })
  await expect(page.getByRole('button', { name: 'Resume', exact: true })).toBeVisible()
  expect((await workspace.api(`/api/chats/${chat.id}`)).execution.status).toBe('succeeded')
  await page.getByRole('button', { name: 'Resume', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.summary).toContain('Cairn resumed this conversation')
  await expect(card).toContainText(/Scheduled time reached.*Wait for CI/)
  await expect(card.getByRole('button', { name: 'Pause wait' })).toHaveCount(0)
  await expect(waiting).toHaveCount(0)
  const resumed = await workspace.api(`/api/chats/${chat.id}`)
  expect(resumed.execution.chatId).toBe(detail.execution.chatId)
  expect(resumed.execution.sessionId).toBe(detail.execution.sessionId)
  const userEvents = workspace.service.store.events(chat.id, 0, 100).filter(event => event.type === 'chat.user')
  expect(userEvents).toHaveLength(1)
  expect(userEvents[0].text).toBe('Check CI and finish the original task')
  expect(resumed.wakeup).toBeNull()
})

for (const lateStart of [false, true]) {
  test(`a scheduled wait card follows its turn and clamps a long reason (late start: ${lateStart})`, async ({ page, workspace }) => {
    const chat = await workspace.api('/api/chats', 'POST', {})
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Ship the batch and check CI' })
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
    const detail = await workspace.api(`/api/chats/${chat.id}`)
    const reason = Array.from({ length: 12 }).fill('Check Quality and Android on the PR, fix failures, then continue the next batch.').join(' ')
    const wakeup = {
      id: randomUUID(),
      messageId: detail.execution.chatExecution.messageId,
      seconds: 420,
      reason,
      createdAt: Date.now(),
      wakeAt: Date.now() + 420000,
    }
    workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, wakeup })
    workspace.service.store.event(chat.id, 'chat.sleep', reason, wakeup)
    if (lateStart)
      workspace.service.store.event(chat.id, 'turn.started', '', {})
    workspace.service.store.event(chat.id, 'item.completed', '', { item: { id: 'after-wait', type: 'agent_message', text: 'CI is running; I will resume to check it.' } })
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const card = page.locator('.chat-wait')
    const reply = page.getByText('CI is running; I will resume to check it.')
    await expect(card).toHaveCount(1)
    await expect(reply).toBeVisible()
    // The wait starts once the turn ends: its card follows what the agent said after the call.
    expect((await card.boundingBox())!.y).toBeGreaterThan((await reply.boundingBox())!.y)
    const text = card.getByText(reason)
    const clamped = (await text.boundingBox())!.height
    await card.getByRole('button', { name: 'Show more', exact: true }).click()
    expect((await text.boundingBox())!.height).toBeGreaterThan(clamped * 2)
    await card.getByRole('button', { name: 'Show less', exact: true }).click()
    expect((await text.boundingBox())!.height).toBe(clamped)
  })
}

test('a person ends the environment an agent kept', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Start Postgres for the review' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  workspace.service.store.environmentKeep(chat.id, 3600, 'Postgres for the review')
  expect((await workspace.api(`/api/chats/${chat.id}`)).environmentKeep.reason).toBe('Postgres for the review')

  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const notice = page.getByTestId('environment-keep')
  await expect(notice).toContainText('Environment kept until')
  await expect(notice).toContainText('Postgres for the review')
  await expect(page.getByText(/^Environment kept until/).first()).toBeVisible()

  const ended = page.waitForRequest(request => request.method() === 'POST' && request.url().endsWith(`/chats/${chat.id}/environment-keep/end`))
  await notice.getByRole('button', { name: 'End keep' }).click()
  await ended
  await expect(notice).toHaveCount(0)
  await expect(page.getByText('Environment keep ended', { exact: true })).toBeVisible()
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  expect(detail.environmentKeep ?? null).toBeNull()
  expect(detail.paused).toBe(false)
})

test('stopping a scheduled wait cancels its wakeup and pauses the conversation', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Wait for a remote review' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  workspace.service.store.put('chats', {
    ...workspace.service.store.get('chats', chat.id)!,
    wakeup: {
      id: randomUUID(),
      messageId: detail.execution.chatExecution.messageId,
      seconds: 420,
      reason: 'Wait for review',
      createdAt: Date.now(),
      wakeAt: Date.now() + 420000,
    },
  })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  // Its scheduling is outside the loaded history: the pending wait still has its card.
  const card = page.locator('.chat-wait')
  await expect(card).toContainText(/Resumes at .+Wait for review/)
  const cancel = page.getByRole('button', { name: 'Cancel scheduled wait', exact: true })
  await expect(cancel).toHaveAccessibleDescription('This also stops all active delegated tasks.')
  await expect(cancel).toHaveAttribute('title', /stop all active delegated tasks/)
  await cancel.click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).paused).toBe(true)
  expect((await workspace.api(`/api/chats/${chat.id}`)).wakeup).toBeNull()
  await expect(card).toHaveCount(0)
})

test('a turn that never ends after its wait shows it blocks the resume and resumes on request', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  // A turn that scheduled its wait 11 minutes ago, whose deadline passed, and which never
  // reported its end nor any progress since.
  workspace.service.chatRun(chat.id, 'Run the suite in the background, then report')
  workspace.service.store.updateRun(chat.id, { status: 'running', finishedAt: null })
  const wakeup = {
    id: randomUUID(),
    messageId: null,
    seconds: 60,
    reason: 'Wait for the test suite',
    createdAt: Date.now() - 11 * 60_000,
    wakeAt: Date.now() - 10 * 60_000,
  }
  workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, wakeup })
  workspace.service.store.event(chat.id, 'chat.sleep', wakeup.reason, wakeup)
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).waitResume?.state).toBe('blocked')

  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const card = page.locator('.chat-wait')
  await expect(card).toContainText(/The previous turn is blocking the resume.*Wait for the test suite/)
  await expectPanelStatus(page, 'Wait blocked')
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expect(card).toBeVisible()
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
  }

  await card.getByRole('button', { name: 'Stop it and resume', exact: true }).click()
  // The same conversation continues with the wait's result once the turn has stopped.
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.chatExecution?.messageId, { timeout: 30000 }).toBe(wakeup.id)
  const resumed = await workspace.api(`/api/chats/${chat.id}`)
  expect(resumed.paused).toBe(false)
  expect(resumed.wakeup).toBeNull()
  expect(resumed.execution.chatId).toBe(chat.id)
  expect(resumed.execution.chatExecution.text).toContain('Cairn stopped it on an explicit request')
  await expect(card.getByRole('button', { name: 'Stop it and resume' })).toHaveCount(0)
})

test('a paused queue still shows its accepted wait resume', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Finish the previous job')
  const messageId = randomUUID()
  const wakeup = {
    id: randomUUID(),
    messageId,
    seconds: 60,
    reason: 'Wait for the previous job',
    createdAt: Date.now() - 11 * 60_000,
    wakeAt: Date.now() - 10 * 60_000,
  }
  workspace.service.store.put('chats', {
    ...workspace.service.store.get('chats', chat.id),
    wakeup,
    paused: true,
  })
  workspace.service.store.set(`wait-takeover:${chat.id}`, {
    wakeupId: wakeup.id,
    runId: chat.id,
    turnId: messageId,
    requestedAt: Date.now(),
    observation: { state: 'completed', type: 'time', wakeAt: wakeup.wakeAt },
  })
  // The scheduler must see the paused queue and acceptance as soon as the turn stops.
  workspace.service.store.updateRun(chat.id, {
    status: 'cancelled',
    finishedAt: Date.now(),
    chatExecution: {
      messageId,
      text: 'Finish the previous job',
      attachments: [],
      recovery: false,
    },
  })
  workspace.service.store.event(chat.id, 'chat.sleep', wakeup.reason, wakeup)
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).waitResume?.state).toBe('stopping')

  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const card = page.locator('.chat-wait')
  await expect(card).toContainText('Resume requested')
  await expect(card).toContainText('The wait continues when you resume the conversation.')
  await expect(card.getByRole('button', { name: 'Stop it and resume' })).toHaveCount(0)
})

test('a wait with a retired environment stays visible without a resume action', async ({ page, workspace }) => {
  const agent = workspace.service.store.get('agents', '00000000-0000-4000-8000-000000000001')!
  workspace.service.store.put('agents', { ...agent, access: { ...agent.access, delegation: true } })
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Finish the previous job')
  const completedChat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.store.put('chats', {
    ...workspace.service.store.get('chats', completedChat.id),
    requestedBy: { chatId: chat.id, requestId: null },
  })
  workspace.service.chatRun(completedChat.id, 'Completed work')
  workspace.service.store.updateRun(completedChat.id, { status: 'succeeded', finishedAt: Date.now() - 11 * 60_000 })
  const messageId = randomUUID()
  workspace.service.store.updateRun(chat.id, {
    status: 'cancelled',
    finishedAt: Date.now(),
    environmentExpired: true,
    chatExecution: {
      messageId,
      text: 'Finish the previous job',
      attachments: [],
      recovery: false,
    },
    retiredWait: { messageId },
  })
  const wakeup = {
    id: randomUUID(),
    messageId,
    seconds: 60,
    reason: 'Wait for the previous job',
    createdAt: Date.now() - 11 * 60_000,
    wakeAt: Date.now() - 10 * 60_000,
    condition: { type: 'task_finished', chatId: completedChat.id },
    observation: {
      state: 'completed',
      type: 'task_finished',
      chatId: completedChat.id,
      status: 'succeeded',
    },
  }
  workspace.service.store.put('chats', {
    ...workspace.service.store.get('chats', chat.id),
    wakeup,
    paused: true,
    environmentExpired: true,
  })
  workspace.service.store.event(chat.id, 'chat.sleep', wakeup.reason, wakeup)
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).waitResume?.state).toBe('environment_lost')

  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const card = page.locator('.chat-wait')
  await expect(card).toContainText('The saved environment is unavailable')
  await expect(card).toContainText('The task finished')
  await expect(card.getByRole('button', { name: 'Stop it and resume' })).toHaveCount(0)
  const retained = await workspace.api(`/api/chats/${chat.id}`)
  expect(retained.execution.status).toBe('cancelled')
  expect(retained.wakeup.id).toBe(wakeup.id)
})

test('a durable condition wait follows a dependency across restart and queue pause', async ({ page, workspace }) => {
  test.setTimeout(90000)
  const agent = workspace.service.store.get('agents', '00000000-0000-4000-8000-000000000001')!
  workspace.service.store.put('agents', { ...agent, access: { ...agent.access, delegation: true } })
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Finish after the dependency')
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  workspace.service.store.set('deployment-lease', 'condition-wait-fixture', Date.now() + 120000)
  try {
    const dependency = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
    workspace.service.store.put('chats', {
      ...workspace.service.store.get('chats', dependency.id),
      requestedBy: { chatId: chat.id, requestId: null },
    })
    await workspace.api(`/api/chats/${dependency.id}/messages`, 'POST', { id: randomUUID(), text: 'Condition dependency' })
    await expect.poll(async () => (await workspace.api(`/api/chats/${dependency.id}`)).execution?.status).toBe('queued')
    const wakeup = {
      id: randomUUID(),
      messageId: detail.execution.chatExecution.messageId,
      reason: 'Join dependency',
      seconds: 420,
      createdAt: Date.now(),
      wakeAt: Date.now() + 420000,
      condition: { type: 'task_finished' as const, chatId: dependency.id },
    }
    // A long generated title and a nearly full window crowd the row.
    workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, wakeup, title: 'Wait for the dependency task to finish before reviewing the release candidate notes' })
    workspace.service.store.updateRun(chat.id, {
      contextUsage: {
        contextTokens: 238000,
        contextWindow: 258400,
        cachedTokens: null,
        estimated: false,
      },
    } as any)
    await workspace.restart()
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    await expect(page.locator('.chat-wait')).toContainText(/Waiting for a delegated task to finish.*Join dependency.*up to \d+ min/)
    await expectPanelStatus(page, /^Awaiting result · up to \d+ min$/)
    // A countdown stays out of the live region, which would otherwise repeat it every minute.
    await expect(page.locator('.chat-header .sr-only[role="status"]')).toHaveText('')
    for (const width of [1440, 1000, 901, 700]) {
      await page.setViewportSize({ width, height: 800 })
      const title = (await page.locator('.chat-header h1').boundingBox())!
      const actions = (await page.getByRole('button', { name: 'Conversation panel', exact: true }).boundingBox())!
      expect(title.x + title.width).toBeLessThan(actions.x)
      expect(title.width).toBeGreaterThan(60)
    }

    await page.setViewportSize({ width: 1280, height: 720 })
    await expect(filList(page).getByRole('region', { name: 'Waiting', exact: true }).locator(`[data-fil-key="chat:${chat.id}"]`)).toContainText('Delegated task')
    await expect(page.locator('.agent-waiting')).toHaveCount(0)
    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 844 })
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    }

    await page.getByRole('button', { name: 'Pause wait', exact: true }).click()
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).paused).toBe(true)
    workspace.service.store.delete('deployment-lease')
    await expect.poll(async () => (await workspace.api(`/api/chats/${dependency.id}`)).execution?.status, { timeout: 15000 }).toBe('succeeded')
    expect((await workspace.api(`/api/chats/${chat.id}`)).execution.status).toBe('succeeded')
    await page.getByRole('button', { name: 'Resume', exact: true }).click()
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.summary).toContain('Cairn resumed this conversation')
    const resumed = await workspace.api(`/api/chats/${chat.id}`)
    expect(resumed.execution.sessionId).toBe(detail.execution.sessionId)
    expect(resumed.wakeup).toBeNull()
    expect(workspace.service.store.events(chat.id, 0, 100).filter(event => event.type === 'chat.user')).toHaveLength(1)
  }
  finally {
    workspace.service.store.delete('deployment-lease')
  }
})

test('a large grouped wait pages through every condition and resumes once all are in', async ({ page, workspace }) => {
  test.setTimeout(90000)
  const agent = workspace.service.store.get('agents', '00000000-0000-4000-8000-000000000001')!
  workspace.service.store.put('agents', { ...agent, access: { ...agent.access, delegation: true } })
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Finish after all dependencies' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  workspace.service.store.set('deployment-lease', 'grouped-wait-fixture', Date.now() + 120000)
  try {
    const targets = await Promise.all(Array.from({ length: 23 }, (_, index) => `Grouped dependency ${index + 1}`).map(async (name) => {
      const dependency = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
      workspace.service.store.put('chats', {
        ...workspace.service.store.get('chats', dependency.id),
        requestedBy: { chatId: chat.id, requestId: null },
      })
      workspace.service.chatRun(dependency.id, name)
      workspace.service.store.updateRun(dependency.id, { status: 'queued', finishedAt: null })
      return dependency
    }))
    const first = targets[0]
    const last = targets.at(-1)!
    workspace.service.store.updateRun(first.id, { status: 'failed', finishedAt: Date.now() })
    const conditions = targets.map(target => ({ type: 'task_finished' as const, chatId: target.id }))
    const wakeup = {
      id: randomUUID(),
      messageId: detail.execution.chatExecution.messageId,
      reason: 'Join all dependencies',
      seconds: 420,
      createdAt: Date.now(),
      wakeAt: Date.now() + 420000,
      condition: { type: 'group' as const, mode: 'all' as const, conditions },
      members: targets.map(() => ({})),
    }
    workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, wakeup })
    workspace.service.store.event(chat.id, 'chat.wait', wakeup.reason, wakeup)
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const card = page.locator('.chat-wait')
    await expect(card).toContainText('The task failed')
    await expect(card.getByTestId('wait-member')).toHaveCount(0)
    await card.getByRole('button', { name: /1\/23/ }).click()
    // The failure already counts as a result: Cairn records it while the other task is pending.
    await expect(card.getByTestId('wait-member')).toHaveCount(10)
    await expect(card.getByTestId('wait-member').first()).toContainText('The task failed')
    await expect(card.getByTestId('wait-member').last()).toContainText('Waiting for it to finish')
    await expect(card).toContainText('1/23')
    await expect(filList(page).getByRole('region', { name: 'Waiting', exact: true }).locator(`[data-fil-key="chat:${chat.id}"]`)).toContainText('1 of 23 results')
    await expect(card.getByRole('link', { name: `Open task ${first.id.slice(0, 8)}` })).toHaveAttribute('href', new RegExp(`/chats/${first.id}$`))
    await expect(card.getByRole('button', { name: 'Previous conditions' })).toBeDisabled()
    await card.getByRole('button', { name: 'Next conditions' }).click()
    await expect(card).toContainText('11–20 of 23')
    await card.getByRole('button', { name: 'Next conditions' }).click()
    await expect(card.getByTestId('wait-member')).toHaveCount(3)
    await expect(card).toContainText('21–23 of 23')
    await expect(card.getByRole('button', { name: 'Next conditions' })).toBeDisabled()
    await expect(card.getByRole('link', { name: `Open task ${last.id.slice(0, 8)}` })).toHaveAttribute('href', new RegExp(`/chats/${last.id}$`))
    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 844 })
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    }

    for (const target of targets.slice(1))
      workspace.service.store.updateRun(target.id, { status: 'succeeded', finishedAt: Date.now() })
    workspace.service.store.delete('deployment-lease')
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.summary, { timeout: 30000 }).toContain('Cairn resumed this conversation')
    await expect(card).toContainText('All 23 results in')
    await expect(card).toContainText('1 failed · 22 succeeded')
  }
  finally {
    workspace.service.store.delete('deployment-lease')
  }
})

test('verbose tool calls keep their action steps with abbreviated details', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'fixture:verbose-tools',
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 15000 }).toBe('succeeded')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  await expect(page.getByText('Ready for the next step.', { exact: false }).last()).toBeVisible()
  const actions = page.getByTestId('agent-actions').filter({ hasText: /ran \d+ commands?/i })
  await expect(actions.first()).toBeVisible()
  const expandAll = async () => {
    for (const group of await actions.all()) {
      const header = group.locator(':scope > button')
      if (await header.getAttribute('aria-expanded') === 'false')
        await header.click()
    }
  }

  // The finished turn opens with its calls folded into one row per run; opening a folded
  // run reads its calls, which take its place.
  const folded = page.locator('[data-testid="agent-step"][aria-expanded="false"]')
  for (let attempt = 0; attempt < 10; attempt++) {
    await expandAll()
    const remaining = await folded.count()
    if (!remaining)
      break
    await folded.first().click()
    await expect(folded).not.toHaveCount(remaining)
  }

  // The fixture also searches once. Navigate the full run without mounting all its details.
  await expect(actions).toHaveCount(1)
  await expect(actions).toContainText(/ran 60 commands/i)
  const steps = actions.getByTestId('agent-step').filter({ hasText: 'fixture verbose output' })
  await expect(steps).toHaveCount(30)
  await actions.getByText('Previous steps').click()
  await expect(steps).toHaveCount(30)
  await actions.getByText('Newer steps (30)').click()
  await steps.last().click()
  const sheet = page.getByTestId('agent-step-sheet')
  await expect(sheet).toContainText('Completed')
  // The row arrived summarized: opening it reads the stored event, itself already abbreviated.
  await expect(sheet).toContainText('Details shortened: arguments and output were omitted.')
  await expect(sheet).not.toContainText('x'.repeat(100))
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expect(sheet).toBeVisible()
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    await page.screenshot({ path: test.info().outputPath(`abbreviated-tool-details-${width}.png`) })
  }
})

test('a delegated team row opens its child conversation directly', async ({ page, workspace }) => {
  const parent = await workspace.api('/api/chats', 'POST', {})
  const child = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${parent.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'Review the send queue.',
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${parent.id}`)).execution?.status, { timeout: 15000 }).toBe('succeeded')
  workspace.service.store.event(parent.id, 'chat.delegated', '', {
    chatId: child.id,
    title: 'Review on another coding agent',
    agentId: child.agentId,
    agentName: 'Reviewer',
    provider: 'codex',
    model: 'gpt-fixture-mini',
    task: 'Review the pushed send queue changes.',
  })
  await page.goto(workspacePath(`/chats/${parent.id}`))
  await authenticateWorkspace(page)
  const team = page.getByTestId('subagent-team')
  await expect(team).toContainText('1 delegated task')
  const header = team.locator(':scope > button')
  // The team starts open while loading and folds when the idle child arrives.
  await expect(header).toContainText('1 stopped')
  await expect(header).toHaveAttribute('aria-expanded', 'false')
  await header.click()
  await team.getByRole('link', { name: /^Review on another coding agent,/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${child.id}`))
  await expectChatReady(page)
})

test('a phone panel can open the second delegated task directly', async ({ page, workspace }) => {
  const parent = await workspace.api('/api/chats', 'POST', {})
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${parent.id}/messages`, 'POST', { id: randomUUID(), text: 'Start both reviews.' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${parent.id}`)).execution?.status).toBe('succeeded')

  try {
    for (const [child, title] of [[first, 'Keyboard review'], [second, 'Panel review']] as const) {
      await workspace.api(`/api/chats/${child.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:chat-hang' })
      workspace.service.store.event(parent.id, 'chat.delegated', '', {
        chatId: child.id,
        title,
        agentId: child.agentId,
        agentName: 'Reviewer',
        provider: 'codex',
        task: title,
      })
    }

    await page.setViewportSize({ width: 390, height: 844 })
    await page.goto(workspacePath(`/chats/${parent.id}`))
    await authenticateWorkspace(page)
    await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
    const bar = page.getByTestId('subagent-bar')
    await expect(bar.getByRole('button', { name: /^Keyboard review,/ })).toBeVisible()
    await bar.getByRole('button', { name: /^Panel review,/ }).click()
    await expect(page).toHaveURL(workspacePath(`/chats/${second.id}`))
    await expect(bar).toHaveCount(0)
  }
  finally {
    for (const child of [first, second])
      await workspace.api(`/api/chats/${child.id}/stop`, 'POST', {})
  }
})

test('subagents show as a team with their own steps and report', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', {
    id: randomUUID(),
    text: 'fixture:subagents',
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 15000 }).toBe('succeeded')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  await expect(page.getByText('Ready for the next step.', { exact: false }).last()).toBeVisible()
  const team = page.getByTestId('subagent-team')
  await expect(team).toContainText('1 subagent')
  await expect(team).toContainText('1 done')
  // A team that finished without failures folds into its summary.
  const header = team.locator(':scope > button')
  await expect(header).toHaveAttribute('aria-expanded', 'false')
  await header.click()
  const row = team.getByTestId('subagent').filter({ hasText: 'Review the keyboard handling' })
  await expect(row).toContainText('Keyboard handling looks right.')
  await expect(row).toContainText('Done')
  await row.locator(':scope > button').click()
  const detail = row.getByTestId('subagent-detail')
  await expect(detail).toContainText('Check every shortcut.')
  await expect(detail).toContainText('Report')
  await expect(detail).toContainText('gpt-fixture-mini')
  const steps = detail.getByTestId('agent-actions')
  await expect(steps).toContainText('Searched once')
  await steps.locator(':scope > button').click()
  await expect(steps.getByTestId('agent-step').filter({ hasText: 'rg -n shortcut src' })).toHaveCount(1)
  // The subagent's messages stay with it instead of reading as the agent's reply.
  await expect(page.locator('.activity-message').filter({ hasText: 'Keyboard handling looks right.' })).toHaveCount(0)
  // Its full activity opens beside the conversation, with each step's output.
  await row.getByTestId('open-subagent').click()
  const panel = page.getByRole('complementary', { name: 'Subagent activity' }).getByTestId('subagent-panel')
  await expect(panel).toContainText('Review the keyboard handling')
  await expect(panel).toContainText('Done')
  await expect(panel.getByTestId('subagent-steps')).toContainText('rg -n shortcut src')
  await expect(panel).toContainText('Keyboard handling looks right.')
  await page.screenshot({ path: test.info().outputPath('subagent-panel-1280.png'), animations: 'disabled' })
  await panel.getByRole('button', { name: 'Close subagent activity' }).click()
  await expect(panel).toHaveCount(0)
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 844 })
      await team.scrollIntoViewIfNeeded()
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
      await page.screenshot({ path: test.info().outputPath(`subagent-team-${colorScheme}-${width}.png`), animations: 'disabled' })
    }
  }
})

async function waitForWorkingSubagents(workspace: Workspace, chatId: string) {
  await workspace.api(`/api/chats/${chatId}/messages`, 'POST', {
    id: randomUUID(),
    text: 'fixture:subagents-working-team',
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chatId}`)).execution?.status, { timeout: 15000 }).toBe('running')
  const spawned = () => workspace.service.store.events(chatId, 0, 100)
    .filter(event => event.type === 'item.completed' && (event.payload?.item as Record<string, unknown> | undefined)?.type === 'subagent')
    .map(event => event.payload!.item as Record<string, unknown>)
  await expect.poll(() => spawned().length).toBe(2)
  // Mirror Claude's explicit background wait after its subagents have been launched.
  for (const agent of spawned())
    workspace.service.store.event(chatId, 'item.updated', '', { type: 'item.updated', item: { ...agent, task_id: agent.id } })
  workspace.service.store.event(chatId, 'turn.waiting', '', { type: 'turn.waiting', tasks: spawned().map(agent => ({ id: agent.id, description: agent.name })) })
}

// Holds the next queued submission so its row appears while a press is still down. The hold
// has its own bound: a test timeout skips the caller's finally.
async function holdNextSubmission(page: Page, chatId: string, submission: PromiseWithResolvers<void>) {
  await page.route(`**/api/chats/${chatId}/messages`, async (route) => {
    await Promise.race([submission.promise, new Promise(resolve => setTimeout(resolve, 20000))])
    await route.continue()
  })
}

test('opening a later teammate reveals its focused tab in the conversation panel', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  try {
    await waitForWorkingSubagents(workspace, chat.id)
    for (let index = 1; index <= 5; index++) {
      const item = {
        id: `agent-${index}`,
        type: 'subagent',
        name: `Accessibility reviewer ${index}`,
        status: 'in_progress',
      }
      workspace.service.store.event(chat.id, 'item.completed', '', { type: 'item.completed', item })
    }

    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
    await page.getByTestId('subagent-bar').getByRole('button', { name: /^Accessibility reviewer 5,/ }).press('Enter')
    const tab = page.getByRole('tab', { name: 'Accessibility reviewer 5' })
    await expect(tab).toBeFocused()
    await expect(tab).toBeInViewport({ ratio: 0.99 })
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
  }
})

test('working subagents open from the conversation panel on desktop and phones', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const submission = Promise.withResolvers<void>()
  try {
    await waitForWorkingSubagents(workspace, chat.id)
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const overview = page.getByRole('button', { name: 'Conversation panel', exact: true })
    const closeOverview = page.getByRole('button', { name: 'Close conversation panel', exact: true })
    const bar = page.getByTestId('subagent-bar')
    await expect(bar).toHaveCount(0)
    await overview.click()
    await expect(bar).toContainText('2 running')
    // The bar replaces the working indicator while the agent only waits for its subagent.
    const waiting = page.getByRole('status', { name: /^Waiting for 2 background tasks/ })
    await expect(waiting).toHaveCount(0)
    await expect(page.getByText('Waiting for the worker…')).toHaveCount(0)
    await page.getByTestId('conversation-panel').getByRole('button', { name: 'Messages', exact: true }).click()
    await expect(bar).toBeHidden()
    await expect(waiting).toBeVisible()
    await page.getByTestId('conversation-panel').getByRole('button', { name: 'Overview', exact: true }).click()
    await expect(bar).toBeVisible()
    await expect(waiting).toHaveCount(0)
    const chip = bar.getByTestId('subagent-chip').filter({ hasText: 'Review the keyboard handling' })
    await page.screenshot({ path: test.info().outputPath('conversation-subagents.png'), animations: 'disabled' })
    await chip.press('Enter')
    await expect(chip).toHaveAttribute('aria-pressed', 'true')
    const panel = page.getByRole('complementary', { name: 'Subagent activity' }).getByTestId('subagent-panel')
    await expect(panel).toContainText('Running')
    await expectClearScrollEdge(page.locator('.activity-scroll'))
    await expect(panel.getByTestId('subagent-steps')).toContainText('rg -n shortcut src')
    const firstTab = panel.getByRole('tab', { name: 'Review the keyboard handling' })
    const secondTab = panel.getByRole('tab', { name: 'Check the panel accessibility' })
    await expect(firstTab).toBeFocused()
    await firstTab.press('ArrowRight')
    await expect(secondTab).toBeFocused()
    await expect(secondTab).toHaveAttribute('aria-selected', 'true')
    await expect(firstTab).toHaveAttribute('tabindex', '-1')
    await expect(panel.getByRole('tabpanel')).toHaveAccessibleName('Check the panel accessibility')
    await secondTab.press('Home')
    await expect(firstTab).toBeFocused()
    await expect(firstTab).toHaveAttribute('aria-selected', 'true')
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeInViewport()
    await panel.getByRole('button', { name: 'Close subagent activity' }).click()
    await expect(chip).toBeFocused()
    // Let the panel finish fading back in, so the longer duration only applies to its exit.
    const desktopPanel = page.locator('aside[aria-label="Conversation panel"]')
    await expect(desktopPanel).toHaveCSS('opacity', '1')

    // Make a second desktop exit on resize outlast the assertion timeout.
    await desktopPanel.evaluate(el => el.style.transitionDuration = '10s')

    // A click just inside a chip's left edge opens it. WebKit truncates mouse coordinates, so with
    // the edge on a half pixel the click reads as a quarter pixel left of the chip.
    await expect(bar.getByTestId('subagent-chip').first()).toContainText('Review the keyboard handling')
    await chip.evaluate((element) => {
      const left = element.getBoundingClientRect().left
      element.style.marginLeft = `${(1.5 - (left % 1)) % 1}px`
    })
    const chipBounds = (await chip.boundingBox())!
    expect(chipBounds.x % 1).toBeCloseTo(0.5)
    await page.mouse.click(chipBounds.x + 0.25, chipBounds.y + chipBounds.height / 2)
    await expect(chip).toHaveAttribute('aria-pressed', 'true')
    await chip.evaluate(element => element.style.removeProperty('margin-left'))
    await page.screenshot({ path: test.info().outputPath('subagent-bar-1440.png'), animations: 'disabled' })

    await page.setViewportSize({ width: 390, height: 844 })
    await expect(page.getByRole('complementary', { name: 'Subagent activity' })).toHaveCount(0)
    await expect(desktopPanel).toHaveCount(0)
    const drawer = page.getByRole('dialog', { name: 'Subagent activity' })
    await expect(drawer.getByTestId('subagent-panel')).toContainText('Review the keyboard handling')
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    await page.screenshot({ path: test.info().outputPath('subagent-drawer-390.png'), animations: 'disabled' })
    await drawer.getByRole('button', { name: 'Close subagent activity' }).click()
    await expect(drawer).toHaveCount(0)
    await closeOverview.click()
    const followUp = 'Keep going while I check the panel.'
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill(followUp)
    await holdNextSubmission(page, chat.id, submission)
    await page.getByRole('button', { name: 'Send after this turn', exact: true }).click()
    await overview.click()
    await expect(bar).toContainText('2 running')
    const phoneButton = bar.getByRole('button', { name: /2 subagents working/ })
    await expect(phoneButton).toBeInViewport()
    await bar.evaluate(el => Promise.all(el.closest('dialog')!.getAnimations().map(animation => animation.finished)))
    const buttonBounds = (await phoneButton.boundingBox())!
    const pressX = buttonBounds.x + buttonBounds.width / 2
    const pressY = buttonBounds.y + buttonBounds.height / 2
    await page.mouse.move(pressX, pressY)
    await page.mouse.down()
    submission.resolve()
    try {
      await expect(page.getByTestId('queued-message').getByText(followUp, { exact: true })).toBeVisible()
      // Changes to the queue behind the panel must leave the button under the pointer.
      await expect.poll(async () => Math.abs((await phoneButton.boundingBox())!.y - buttonBounds.y)).toBeLessThan(1)
      await page.mouse.move(pressX + 1, pressY + 1)
    }
    finally {
      await page.mouse.up()
    }

    await expect(drawer).toBeVisible()
    await expect(page.getByTestId('queued-message-sheet')).toHaveCount(0)
    await drawer.getByRole('button', { name: 'Close subagent activity' }).click()
    await expect(drawer).toHaveCount(0)
    await expect(phoneButton).toBeFocused()
    const movedBounds = (await phoneButton.boundingBox())!
    await page.mouse.move(movedBounds.x + movedBounds.width / 2, movedBounds.y + movedBounds.height / 2)
    await page.mouse.down()
    await page.mouse.move(1, 1)
    await page.mouse.up()
    await expect(drawer).toHaveCount(0)

    await phoneButton.press('Enter')
    await expect(drawer).toBeVisible()
  }
  finally {
    submission.resolve()
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).not.toBe('running')
  }
})

test('a touch on working subagents survives changes behind the conversation panel', async ({
  page,
  context,
  workspace,
  browserName,
}) => {
  test.skip(browserName !== 'chromium', 'Holding a touch needs Chromium input events')
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const submission = Promise.withResolvers<void>()
  try {
    await waitForWorkingSubagents(workspace, chat.id)
    await page.setViewportSize({ width: 390, height: 844 })
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const overview = page.getByRole('button', { name: 'Conversation panel', exact: true })
    const closeOverview = page.getByRole('button', { name: 'Close conversation panel', exact: true })
    const bar = page.getByTestId('subagent-bar')
    await expect(bar).toHaveCount(0)
    await overview.click()
    await expect(bar).toContainText('2 running')
    const phoneButton = bar.getByRole('button', { name: /2 subagents working/ })
    const drawer = page.getByRole('dialog', { name: 'Subagent activity' })
    const input = await context.newCDPSession(page)

    // A tap that drifts a few pixels past the edge of the unmoved button still opens it.
    await bar.evaluate(el => Promise.all(el.closest('dialog')!.getAnimations().map(animation => animation.finished)))
    const edge = (await phoneButton.boundingBox())!
    const near = { x: edge.x + edge.width / 2, y: edge.y + 2 }
    await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [near] })
    await input.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ ...near, y: near.y - 5 }] })
    await input.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await expect(drawer).toBeVisible()
    // The browser's own tap opened it, so the drawer's focus shows no keyboard ring.
    await expect.poll(() => page.evaluate(() => document.activeElement?.matches(':focus-visible'))).toBe(false)
    await drawer.getByRole('button', { name: 'Close subagent activity' }).click()
    await expect(drawer).toHaveCount(0)

    // Content that moves the button after the release, before the browser's tap, takes no tap.
    await page.evaluate(() => window.addEventListener('pointerup', () => {
      const shift = document.createElement('div')
      shift.dataset.testid = 'late-shift'
      shift.style.flex = '0 0 80px'
      document.querySelector('[data-testid="subagent-bar"]')!.before(shift)
    }, { once: true }))
    const center = { x: edge.x + edge.width / 2, y: edge.y + edge.height / 2 }
    await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [center] })
    await input.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await expect(page.getByTestId('late-shift')).toHaveCount(1)
    await expect.poll(async () => Math.abs((await phoneButton.boundingBox())!.y - edge.y)).toBeGreaterThan(10)
    await expect(drawer).toBeVisible()
    await page.evaluate(() => document.querySelector('[data-testid="late-shift"]')?.remove())
    await drawer.getByRole('button', { name: 'Close subagent activity' }).click()
    await expect(drawer).toHaveCount(0)

    await closeOverview.click()
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Keep going while I check the panel.')
    await holdNextSubmission(page, chat.id, submission)
    await page.getByRole('button', { name: 'Send after this turn', exact: true }).click()
    await overview.click()
    await bar.evaluate(el => Promise.all(el.closest('dialog')!.getAnimations().map(animation => animation.finished)))
    const bounds = (await phoneButton.boundingBox())!
    const touch = { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 }
    await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [touch] })
    submission.resolve()
    try {
      await expect(page.getByTestId('queued-message')).toBeVisible()
      await expect.poll(async () => Math.abs((await phoneButton.boundingBox())!.y - bounds.y)).toBeLessThan(1)
    }
    finally {
      await input.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    }

    // The browser's click after the touch would otherwise open the queued message under it.
    await expect(drawer).toBeVisible()
    await expect(page.getByTestId('queued-message-sheet')).toHaveCount(0)
    await drawer.getByRole('button', { name: 'Close subagent activity' }).click()
    await expect(drawer).toHaveCount(0)
    await expect(phoneButton).toBeFocused()

    await closeOverview.click()
    // A later tap on the queued message still opens it.
    const queued = (await page.getByTestId('queued-message').getByRole('button').first().boundingBox())!
    const tap = { x: queued.x + queued.width / 2, y: queued.y + queued.height / 2 }
    await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [tap] })
    await input.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await expect(page.getByTestId('queued-message-sheet')).toBeVisible()
  }
  finally {
    submission.resolve()
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).not.toBe('running')
  }
})

test('the agent plan shows once where it was written, then each change where it happened', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:plan' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 15000 }).toBe('succeeded')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const plan = page.getByTestId('agent-plan')
  await expect(plan).toHaveCount(1)
  // A finished plan folds into its summary.
  const header = plan.locator(':scope > button')
  await expect(header).toContainText('Plan complete')
  await expect(header).toContainText('4 steps')
  await expect(header).toHaveAttribute('aria-expanded', 'false')
  await header.click()
  await expect(plan).toContainText('Data model first, then the middleware.')
  await expect(plan.getByTestId('plan-step')).toHaveCount(4)
  await expect(plan.locator('[data-testid="plan-step"][data-state="done"]')).toHaveCount(4)
  const updates = page.getByTestId('plan-update')
  await expect(updates).toHaveCount(2)
  await expect(updates.first()).toContainText('Explore the auth middleware')
  await expect(updates.first()).toContainText('Add the session expiry migration')
  await expect(updates.first()).toContainText('Run the checks')
  await expect(updates.first()).toContainText('1/4')
  await expect(updates.last()).toContainText('4/4')
  await expect(page.getByText('Updated the plan')).toHaveCount(0)
  await expect(page.getByTestId('plan-bar')).toHaveCount(0)
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 844 })
      await plan.scrollIntoViewIfNeeded()
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
      await page.screenshot({ path: test.info().outputPath(`agent-plan-${colorScheme}-${width}.png`), animations: 'disabled' })
    }
  }
})

test('the plan of the current request stays beside the composer while the agent follows it', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  try {
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:plan-working' })
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 15000 }).toBe('running')
    await page.setViewportSize({ width: 1280, height: 844 })
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const bar = page.getByTestId('plan-bar')
    await expect(bar).toContainText('Add the session expiry migration')
    await expect(bar).toContainText('1/4')
    await expect(bar).toHaveAccessibleName(/^Plan, 1 of 4 done\. Add the session expiry migration\. Show the plan$/)
    await expect(page.getByTestId('agent-plan')).toContainText('Live')
    await bar.click()
    const popover = page.getByTestId('plan-popover')
    await expect(popover).toContainText('1 of 4 done')
    await expect(popover).toContainText('Data model first, then the middleware.')
    await expect(popover.locator('[data-testid="plan-step"][data-state="active"]')).toContainText('Add the session expiry migration')
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeInViewport()
    await page.screenshot({ path: test.info().outputPath('plan-bar-1280.png'), animations: 'disabled' })
    await page.keyboard.press('Escape')
    await expect(popover).toHaveCount(0)
    await expect(bar).toBeFocused()

    await page.setViewportSize({ width: 390, height: 844 })
    await expect(bar).toContainText('Add the session expiry migration')
    await bar.click()
    await expect(popover).toBeVisible()
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    await page.screenshot({ path: test.info().outputPath('plan-bar-390.png'), animations: 'disabled' })
    // Pressing elsewhere closes it.
    await page.getByRole('textbox', { name: 'Message', exact: true }).click()
    await expect(popover).toHaveCount(0)
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).not.toBe('running')
  }
})

test('early and nested subagents keep one row and their own steps', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:subagents-lifecycle' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 15000 }).toBe('succeeded')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const team = page.getByTestId('subagent-team').first()
  await expect(team).toContainText('2 subagents')
  await team.locator(':scope > button').click()
  const row = team.locator(':scope > ul > li').filter({ has: page.getByRole('button', { name: /^keyboard, Done,/ }) })
  await row.locator(':scope > button').click()
  const nested = row.getByTestId('subagent-team')
  await expect(nested).toContainText('1 done')
  await nested.locator(':scope > button').click()
  await nested.getByTestId('subagent').locator(':scope > button').click()
  const actions = nested.getByTestId('agent-actions')
  await expect(actions).toContainText('Ran 1 command')
  await actions.locator(':scope > button').click()
  await expect(actions.getByTestId('agent-step')).toContainText('pnpm test')
  await expect(team.locator(':scope > ul > li').filter({ hasText: 'Stopped' })).toHaveCount(1)
})
