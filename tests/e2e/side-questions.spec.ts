import type { Locator, Page } from '@playwright/test'
import { randomUUID } from 'node:crypto'
import { connectClaude } from './accounts'
import {
  signIn as authenticateWorkspace,
  expect,
  expectSingleScroll,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectClearScrollEdge } from './navigation'

// The fixture's first reply of a turn, which side questions refer to.
const reply = 'I’ll trace the component boundaries and keyboard handling'

async function openOverview(page: Page) {
  const overview = page.getByRole('button', { name: 'Conversation panel', exact: true })
  await expect(page.locator('.chat-header, .activity-working, .activity-toolbar').getByTestId('side-question-button')).toHaveCount(0)
  await overview.click()
  return page.getByTestId('side-question-button')
}

/**
 * Selects characters `start` to `end` of a reply's first paragraph and asks about them:
 * replies offer no other action, so a question about one starts from a passage.
 */
async function askAboutSelection(page: Page, message: Locator, start = 5, end = 35) {
  await message.locator('.markdown p').first().evaluate((paragraph, [from, to]) => {
    const text = paragraph.firstChild!
    const range = document.createRange()
    range.setStart(text, from)
    range.setEnd(text, to)
    document.getSelection()!.removeAllRanges()
    document.getSelection()!.addRange(range)
  }, [start, end])
  await page.getByRole('button', { name: 'Ask about selection' }).click()
}

// Claude Code answers most of these side questions. The account belongs to this worker's workspace.
test.beforeAll(async ({ workspace }) => {
  const { accounts } = await workspace.api('/api/accounts')
  if (!accounts.some((account: { provider: string }) => account.provider === 'claude'))
    await connectClaude(workspace, 'Side questions', 'fixture-code:side-questions@example.test')
})

test('an earlier response preserves a newer reply draft', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const message = page.locator('.activity-message').filter({ hasText: reply })
  await expect(message).toBeVisible()
  let release!: () => void
  let received!: () => void
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  const started = new Promise<void>((resolve) => {
    received = resolve
  })
  await page.route('**/side-questions', async (route) => {
    if (route.request().method() === 'POST') {
      received()
      await gate
    }

    await route.continue()
  })
  try {
    await openOverview(page)
    await page.getByRole('button', { name: 'Ask a side question' }).click()
    const panel = page.getByRole('dialog', { name: 'Side questions' })
    await panel.getByRole('textbox', { name: 'Your question', exact: true }).fill('Earlier question')
    await panel.getByRole('button', { name: 'Ask', exact: true }).press('Enter')
    await started
    await expect(panel.getByRole('textbox')).toBeFocused()
    await panel.getByRole('button', { name: 'Close dialog' }).click()
    await askAboutSelection(page, message)
    await panel.getByRole('textbox', { name: 'Your question about this passage' }).fill('Later draft')
    release()
    await expect(panel.getByRole('button', { name: 'Ask', exact: true })).toBeEnabled()
    await expect(panel.getByRole('textbox', { name: 'Your question about this passage' })).toHaveValue('Later draft')
  }
  finally {
    release()
    await page.unroute('**/side-questions')
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
  }
})

test('asks before the first assistant reply appears', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:side-before-reply', provider: 'claude' })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const messages = page.locator('.activity-message')
  const user = page.getByText('You', { exact: true })
  const replies = messages.filter({ hasNot: user })

  try {
    // Load the transcript first: pending user messages also use activity-message.
    await expect(messages.filter({ has: user })).toBeVisible()
    await expect(replies).toHaveCount(0)
    await openOverview(page)
    await page.getByRole('button', { name: 'Ask a side question' }).click()
    const panel = page.getByRole('dialog', { name: 'Side questions' })
    await panel.getByRole('button', { name: 'How side questions work' }).click()
    await expect(panel.getByText(/managed-policy hooks can run/)).toBeVisible()
    await panel.getByRole('button', { name: 'How side questions work' }).click()
    await panel.getByRole('textbox', { name: 'Your question', exact: true }).fill('What are you doing?')
    await panel.getByRole('button', { name: 'Ask', exact: true }).click()
    await expect(panel.getByText(/Side answer: What are you doing/)).toBeVisible()
    await expect(panel.getByRole('button', { name: /^Go to original message/ })).toHaveCount(0)
    await expect(replies).toHaveCount(0)
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
  }
})

test('asks side questions about a running reply without steering, queuing or recording them', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review the layout. fixture:chat-hang', provider: 'claude' })
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const message = page.locator('.activity-message').filter({ hasText: reply })
  await expect(message).toBeVisible()

  const scrollEdge = () => page.locator('.activity-scroll').evaluate(el => el.getBoundingClientRect().right)
  const initialEdge = await scrollEdge()
  // A reply carries no ask action of its own: the conversation panel and
  // a selected passage are the ways in.
  await expect(message.getByRole('button', { name: /^Ask/ })).toHaveCount(0)
  await askAboutSelection(page, message)
  const panel = page.getByRole('dialog', { name: 'Side questions' })
  await expect(panel.getByRole('textbox', { name: 'Your question about this passage' })).toBeFocused()
  await panel.getByRole('button', { name: 'How side questions work' }).click()
  await expect(panel.getByText('Claude Code answers from the conversation so far and denies requested tools')).toBeVisible()
  await panel.getByRole('button', { name: 'How side questions work' }).click()
  // The docked thread stays open when another selection replaces the first.
  await askAboutSelection(page, message, 0, 10)
  await expect(panel.getByRole('textbox')).toBeFocused()
  await askAboutSelection(page, message)
  await expect(panel.getByRole('textbox')).toBeFocused()
  await expect(panel.getByText('trace the component boundaries', { exact: true })).toBeVisible()
  await panel.getByRole('textbox', { name: 'Your question about this passage' }).fill('Which boundaries?')
  await page.screenshot({ path: test.info().outputPath('side-question-desktop-light.png'), animations: 'disabled' })
  expect(await scrollEdge()).toBe(initialEdge)
  await expectClearScrollEdge(page.locator('.activity-scroll'))
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  // The agent received the passage with the question (the fixture echoes it).
  await expect(panel.getByText(/Side answer: About this passage of your reply:/)).toBeVisible()
  await expectSingleScroll(page)
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.screenshot({ path: test.info().outputPath('side-question-answer-desktop-dark.png'), animations: 'disabled' })
  await page.emulateMedia({ colorScheme: 'light' })

  await expect(panel.getByText('Show reply', { exact: true })).toHaveCount(0)
  await expect(panel.getByRole('button', { name: /^Go to original message/ })).toContainText('trace the component boundaries')
  // Following the answer back to its reply closes the panel and focuses the reply.
  await panel.getByRole('button', { name: /^Go to original message/ }).click()
  await expect(panel).not.toBeVisible()
  await expect(message).toBeFocused()
  await expect(message.getByRole('button', { name: 'Show 1 side question about this reply' })).toBeVisible()

  // The reply's question count reopens its questions, and asking there is about the
  // whole reply, which the agent receives with its start.
  await message.getByRole('button', { name: 'Show 1 side question about this reply' }).click()
  await panel.getByRole('textbox', { name: 'Your question about this reply' }).fill('Why trace the boundaries first?')
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  await expect(panel.getByText(/Side answer: About this reply of yours:/)).toBeVisible()
  await panel.getByRole('button', { name: 'Close dialog' }).click()

  // Nothing joined the queue or the conversation, and the reply keeps running.
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  expect(detail.execution.status).toBe('running')
  // Only the turn's own message, which this fixture never acknowledges as delivered.
  expect(detail.messages.map((queued: { text: string }) => queued.text)).toEqual(['Review the layout. fixture:chat-hang'])
  expect(detail.sideQuestions.map((question: { status: string }) => question.status)).toEqual(['answered', 'answered'])
  expect(detail.sideQuestions[0].quote).toBe('trace the component boundaries')
  expect(detail.sideQuestions[1].quote).toBe('')
  expect(detail.sideQuestions[0].itemId).toBe(detail.sideQuestions[1].itemId)
  const events = JSON.stringify(workspace.service.store.events(chat.id, 0, 200))
  for (const side of ['Why trace the boundaries first?', 'Which boundaries?', 'Side answer'])
    expect(events).not.toContain(side)

  // Steering still reaches the turn, which then finishes; side questions wait for the next reply.
  // Wait for the text to finish recentering after closing the thread.
  await page.getByRole('region', { name: 'Chat workspace' }).evaluate(async (workspace) => {
    await Promise.all(workspace.getAnimations().map(animation => animation.finished))
  })
  const header = message.locator('p').first()
  const running = (await header.boundingBox())!.height
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('finish now')
  await page.getByRole('button', { name: 'Send now' }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  // The end of the turn does not move the conversation, which keeps following its end.
  expect((await header.boundingBox())!.height).toBe(running)
  await message.getByRole('button', { name: 'Show 2 side questions about this reply' }).click()
  await expect(panel.getByText('Side questions are answered while the agent works on a reply. Send a message instead.')).toBeVisible()
  await expect(panel.getByText('About one reply')).toBeVisible()

  // Only the phone thread fills the screen. The desktop panel stays beside the feed.
  expect((await panel.boundingBox())!.width).toBeLessThan(500)
  await page.setViewportSize({ width: 390, height: 844 })
  await expect.poll(() => panel.boundingBox()).toEqual({
    x: 0,
    y: 0,
    width: 390,
    height: 844,
  })
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('side-question-mobile-light.png'), animations: 'disabled' })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.screenshot({ path: test.info().outputPath('side-question-mobile-dark.png'), animations: 'disabled' })
})

test('an open reply panel follows later snapshots without following a reused item ID', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
  try {
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
    const run = chat.id
    const snapshot = (text: string) => {
      workspace.service.store.event(run, 'item.updated', '', { item: { id: 'streamed-reply', type: 'agent_message', text } })
      const events = workspace.service.store.events(run, 0, 200) as Array<{ id: number, payload?: { item?: { id?: string } } }>
      return events.filter(event => event.payload?.item?.id === 'streamed-reply').at(-1)!.id
    }

    const ask = (text: string, anchor: number) => workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', {
      id: randomUUID(),
      text,
      itemId: 'streamed-reply',
      replyEventId: String(anchor),
    })
    await ask('Question about the first snapshot', snapshot('Streaming draft'))
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[0]?.status).toBe('answered')
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const message = page.locator('.activity-message').filter({ hasText: 'Streaming draft' })
    await message.getByRole('button', { name: 'Show 1 side question about this reply' }).click()
    const panel = page.getByRole('dialog', { name: 'Side questions' })
    const later = snapshot('Streaming draft with more content')
    await ask('Question about the later snapshot', later)
    await expect(panel.getByText('Question about the later snapshot', { exact: true })).toBeVisible()
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[1]?.status).toBe('answered')
    await expect(panel.getByText('Answered', { exact: true })).toHaveCount(2)

    workspace.service.store.event(run, 'turn.completed', '')
    workspace.service.store.event(run, 'status', 'Preparing workspace', { attempt: true })
    await ask('Question about a different attempt', snapshot('Another reply reuses the native ID'))
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[2]?.status).toBe('answered')
    await expect(panel.getByText('Question about a different attempt', { exact: true })).toHaveCount(0)
    await panel.getByRole('button', { name: 'Close dialog' }).click()
    await expect(await openOverview(page)).toHaveAccessibleName(/Side questions · Answer ready/)
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
  }
})

test('keeps a reply filter when asking more than once', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const message = page.locator('.activity-message').filter({ hasText: reply })
  await askAboutSelection(page, message)
  const panel = page.getByRole('dialog', { name: 'Side questions' })
  // Answers echo the prompt; select the question's own paragraph, even after completion.
  const questionTexts = panel.getByRole('list', { name: 'Asked side questions' }).getByRole('listitem').locator(':scope > div:first-child > p')
  await panel.getByRole('textbox', { name: 'Your question about this passage' }).fill('First question')
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  await expect(panel.getByRole('status').filter({ hasText: 'Answered' })).toHaveCount(1)
  await expect(questionTexts.filter({ hasText: /^First question$/ })).toBeVisible()
  await panel.getByRole('button', { name: 'Close dialog' }).click()
  await message.getByRole('button', { name: 'Show 1 side question about this reply' }).click()
  await panel.getByRole('textbox', { name: 'Your question about this reply' }).fill('Second question')
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  await expect(panel.getByRole('status').filter({ hasText: 'Answered' })).toHaveCount(2)
  await expect(questionTexts.filter({ hasText: /^Second question$/ })).toBeVisible()
  await panel.getByRole('textbox', { name: 'Your question about this reply' }).fill('Third question')
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  await expect(panel.getByRole('status').filter({ hasText: 'Answered' })).toHaveCount(3)
  await expect(questionTexts.filter({ hasText: /^Third question$/ })).toBeVisible()
  await page.setViewportSize({ width: 1440, height: 540 })
  await questionTexts.last().scrollIntoViewIfNeeded()
  await panel.getByRole('button', { name: 'How side questions work' }).click()
  await expect(panel.getByText(/Claude Code answers from/)).toBeInViewport()
  await panel.getByRole('button', { name: 'How side questions work' }).click()
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  expect(new Set(detail.sideQuestions.map((question: { itemId: string }) => question.itemId)).size).toBe(1)
  expect(detail.sideQuestions[0].itemId).not.toBe('')
  await panel.getByRole('textbox', { name: 'Your question about this reply' }).fill('General draft')
  await panel.getByRole('button', { name: 'Ask a general question instead' }).click()
  await expect(panel.getByRole('textbox', { name: 'Your question', exact: true })).toHaveValue('General draft')
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions.at(-1)?.itemId).toBe('')
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
})

test('anchors an event-less question before an item ID is reused', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
  const run = chat.id
  workspace.service.store.event(run, 'turn.started', '')
  workspace.service.store.event(run, 'item.completed', '', { item: { id: 'reused-reply', type: 'agent_message', text: 'First distinct reply' } })
  const question = { id: randomUUID(), text: 'Why first?', itemId: 'reused-reply' }
  const asked = await workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', question)
  expect(asked.replyEventId).not.toBe('')
  workspace.service.store.event(run, 'turn.completed', '')
  workspace.service.store.event(run, 'status', 'Preparing workspace', { attempt: true })
  workspace.service.store.event(run, 'item.completed', '', { item: { id: 'reused-reply', type: 'agent_message', text: 'Second distinct reply' } })
  const retried = await workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', question)
  expect(retried.replyEventId).toBe(asked.replyEventId)
  workspace.service.store.seedEvents(run, Array.from({ length: 24 }, (_, i) => {
    const text = `Later reply ${i}. `.repeat(50)
    return { type: 'item.completed', text, payload: { item: { id: `later-${i}`, type: 'agent_message', text } } }
  }))
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const first = page.locator('.activity-message').filter({ hasText: 'First distinct reply' })
  const second = page.locator('.activity-message').filter({ hasText: 'Second distinct reply' })
  await expect(first.getByRole('button', { name: 'Show 1 side question about this reply' })).toBeVisible()
  await expect(second.getByRole('button', { name: /Show .* side question/ })).toHaveCount(0)
  // Following the latest output, jump back to the original reply through the drawer.
  await expect(first).not.toBeInViewport()
  await (await openOverview(page)).click()
  const source = page.getByRole('button', { name: /^Go to original message/ })
  await expect(source).toContainText('First distinct reply')
  await source.click()
  await expect(first).toBeFocused()
  await expect(first).toBeInViewport()
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
})

test('links reused native item IDs to the selected reply', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
  const run = chat.id
  workspace.service.store.event(run, 'turn.started', '')
  workspace.service.store.event(run, 'item.updated', '', { item: { id: 'reused-reply', type: 'agent_message', text: 'First draft' } })
  workspace.service.store.event(run, 'item.completed', '', { item: { id: 'reused-reply', type: 'agent_message', text: 'First distinct reply' } })
  // Claude may omit a native turn start; the manager marks each new execution attempt.
  workspace.service.store.event(run, 'turn.completed', '')
  workspace.service.store.event(run, 'status', 'Preparing workspace', { attempt: true })
  workspace.service.store.event(run, 'item.completed', '', { item: { id: 'reused-reply', type: 'agent_message', text: 'Second distinct reply' } })
  await expect(workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', {
    id: randomUUID(),
    text: 'Which reply?',
    itemId: 'reused-reply',
  })).rejects.toThrow(/ambiguous/)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const first = page.locator('.activity-message').filter({ hasText: 'First distinct reply' })
  const second = page.locator('.activity-message').filter({ hasText: 'Second distinct reply' })
  await expect(first).toBeVisible()
  await expect(second).toBeVisible()
  await askAboutSelection(page, first, 0, 'First distinct reply'.length)
  const panel = page.getByRole('dialog', { name: 'Side questions' })
  await panel.getByRole('textbox', { name: 'Your question about this passage' }).fill('Why the first reply?')
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[0]?.answer).toContain('First distinct reply')
  await panel.getByRole('button', { name: /^Go to original message/ }).click()
  await expect(first.getByRole('button', { name: 'Show 1 side question about this reply' })).toBeVisible()
  await expect(second.getByRole('button', { name: /Show .* side question/ })).toHaveCount(0)
  await page.reload()
  await expect(first.getByRole('button', { name: 'Show 1 side question about this reply' })).toBeVisible()
  await expect(second.getByRole('button', { name: /Show .* side question/ })).toHaveCount(0)
  await first.getByRole('button', { name: 'Show 1 side question about this reply' }).click()
  await expect(panel.getByText('Why the first reply?', { exact: true }).first()).toBeVisible()
  // Asked from its count, a question is about the whole reply, whose start the server
  // resolves itself: it must pick the first reply, not the one reusing its native ID.
  await panel.getByRole('textbox', { name: 'Your question about this reply' }).fill('Which reply is this?')
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[1]?.answer).toContain('First distinct reply')
  expect((await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[1].answer).not.toContain('Second distinct reply')
  await expect(second.getByRole('button', { name: /Show .* side question/ })).toHaveCount(0)
  await panel.getByRole('button', { name: /^Go to original message/ }).first().click()
  await expect(panel).not.toBeVisible()
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
})

test('retained questions without a reply stay accessible after reopening', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1280, height: 520 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  const messageId = randomUUID()
  const text = 'Review. fixture:chat-hang'
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: messageId, text, provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
  await workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', { id: randomUUID(), text: 'General question' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[0]?.status).toBe('answered')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const trigger = await openOverview(page)
  await expect(trigger).toHaveAccessibleName('Side question · Saved (1)')
  await trigger.focus()
  workspace.service.store.event(chat.id, 'chat.user', text, { messageId, text })
  await expect(trigger).toBeFocused()
  await page.screenshot({ path: test.info().outputPath('side-question-overview.png'), animations: 'disabled' })
  await trigger.press('Enter')
  const panel = page.getByRole('dialog', { name: 'Side questions' })
  await expect(panel.getByText('General question', { exact: true })).toBeVisible()
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  await expect(panel.getByRole('textbox')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(panel).toBeHidden()
  await expect(trigger).toBeFocused()
  await expect(trigger).toBeInViewport({ ratio: 0.99 })
  await page.reload()
  await (await openOverview(page)).click()
  await expect(panel.getByText('General question', { exact: true })).toBeVisible()
  await panel.getByRole('button', { name: 'Close dialog' }).click()
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  await page.getByRole('button', { name: 'Open activity fullscreen', exact: true }).click()
  const fullscreen = page.getByRole('dialog', { name: 'Fullscreen activity' })
  await expect(fullscreen.getByRole('status').and(page.getByTestId('side-question-status'))).toHaveCount(1)
  await fullscreen.getByRole('button', { name: 'Conversation panel' }).click()
  await page.getByRole('dialog', { name: 'Conversation panel', exact: true }).getByTestId('side-question-button').click()
  await expect(panel.getByText('General question', { exact: true })).toBeVisible()
  await panel.getByRole('button', { name: 'Close dialog' }).click()
  await fullscreen.getByRole('button', { name: 'Exit fullscreen', exact: true }).click()
})

test('a saved general answer can be read by keyboard without a reply link', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
  try {
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
    // The fixture echoes the question in its answer. Plain paragraphs have no tab stops.
    const text = 'What does this step mean?\n\n'.repeat(40).trim()
    await workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', { id: randomUUID(), text })
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[0]?.status).toBe('answered')
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  }

  await page.setViewportSize({ width: 1440, height: 800 })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  await (await openOverview(page)).press('Enter')
  const panel = page.getByRole('dialog', { name: 'Side questions' })
  const history = panel.getByRole('region', { name: 'Side question history' })
  await expect(panel.getByRole('button', { name: /^Go to original message/ })).toHaveCount(0)
  await panel.getByRole('button', { name: 'Close dialog' }).press('Tab')
  await expect(history).toBeFocused()
  await page.keyboard.press('PageDown')
  await expect.poll(() => history.evaluate(element => element.scrollTop)).toBeGreaterThan(0)
})

test('keyboard focus stays in the conversation panel when asking becomes unavailable', async ({ page, workspace }) => {
  for (const openDrawer of [false, true]) {
    const chat = await workspace.api('/api/chats', 'POST', {})
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const trigger = await openOverview(page)
    const panel = page.getByRole('dialog', { name: 'Side questions' })
    await expect(trigger).toHaveAccessibleName('Ask a side question')
    if (openDrawer) {
      await trigger.press('Enter')
      await expect(panel).toBeVisible()
    }
    else {
      await trigger.focus()
    }

    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(false)
    if (openDrawer) {
      await page.keyboard.press('Escape')
      await expect(panel).toBeHidden()
    }

    await expect(trigger).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Close conversation panel' })).toBeFocused()
  }
})

test('acknowledging a message keeps the side-question row, focus and reading position in place', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  for (const follow of [false, true]) {
    const chat = await workspace.api('/api/chats', 'POST', {})
    const messageId = randomUUID()
    const text = 'Review. fixture:chat-hang'
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: messageId, text, provider: 'claude' })
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
    try {
      workspace.service.store.event(chat.id, 'item.completed', '', {
        item: { id: 'long-reply', type: 'agent_message', text: 'A line of earlier history.\n\n'.repeat(85) },
      })
      await page.goto(workspacePath(`/chats/${chat.id}`))
      await authenticateWorkspace(page)

      const scroller = page.getByRole('region', { name: 'Activity output' })
      await expect.poll(() => scroller.evaluate(element => element.scrollTop)).toBeGreaterThan(500)
      // The message is still on its way, and the agent already thinking about it.
      const panelButton = await openOverview(page)
      await expect(panelButton).toHaveCount(1)
      await expect(page.locator('.chat-header').getByTestId('side-question-button')).toHaveCount(0)
      if (follow) {
        await panelButton.focus()
      }
      else {
        await scroller.evaluate((element) => {
          element.scrollTop = 0
        })
        await expect(page.getByRole('button', { name: 'Latest messages' })).toBeVisible()
      }

      workspace.service.store.event(chat.id, 'chat.user', text, { messageId, text })
      await expect.poll(() => workspace.service.store.events(chat.id, 0, 500).some((event: { type: string }) => event.type === 'chat.user')).toBe(true)
      // Let the live stream deliver the acknowledgement; nothing on screen may move for it.
      await page.waitForTimeout(500)
      await expect(panelButton).toHaveCount(1)
      if (follow)
        await expect(panelButton).toBeFocused()
      else
        expect(await scroller.evaluate(element => element.scrollTop)).toBe(0)
    }
    finally {
      await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
    }
  }
})

test('a filtered panel leaves hidden answers unread', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
  const run = chat.id
  workspace.service.store.event(run, 'item.completed', '', { item: { id: 'reply-a', type: 'agent_message', text: 'Reply A' } })
  workspace.service.store.event(run, 'item.completed', '', { item: { id: 'reply-b', type: 'agent_message', text: 'Reply B' } })
  const events = workspace.service.store.events(run, 0, 200) as Array<{ id: number, payload?: { item?: { id?: string } } }>
  const a = events.find(event => event.payload?.item?.id === 'reply-a')!.id
  const b = events.find(event => event.payload?.item?.id === 'reply-b')!.id
  await workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', {
    id: randomUUID(),
    text: 'Question A',
    itemId: 'reply-a',
    replyEventId: String(a),
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[0]?.status).toBe('answered')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  await page.locator('.activity-message').filter({ hasText: 'Reply A' }).getByRole('button', { name: 'Show 1 side question about this reply' }).click()
  const panel = page.getByRole('dialog', { name: 'Side questions' })
  await workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', {
    id: randomUUID(),
    text: 'fixture:side-slow Question B',
    itemId: 'reply-b',
    replyEventId: String(b),
  })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).sideQuestions[1]?.status, { timeout: 10000 }).toBe('answered')
  await expect(panel.getByText('fixture:side-slow Question B', { exact: true })).toHaveCount(0)
  await panel.getByRole('button', { name: 'Close dialog' }).click()
  await expect(await openOverview(page)).toHaveAccessibleName(/Side questions · Answer ready/)
  await page.getByRole('button', { name: /Side questions · Answer ready/ }).click()
  await expect(panel.getByText('fixture:side-slow Question B', { exact: true }).first()).toBeVisible()

  // Retarget the already open, docked thread from the keyboard.
  const second = page.locator('.activity-message').filter({ hasText: 'Reply B' }).getByRole('button', { name: 'Show 1 side question about this reply' })
  await second.press('Enter')
  const close = panel.getByRole('button', { name: 'Close dialog' })
  await expect(close).toBeFocused()
  await panel.getByRole('button', { name: 'Show all' }).press('Enter')
  await expect(close).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(second).toBeFocused()
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
})

test('a short phone viewport keeps Ask visible for a quoted multiline draft', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:chat-hang', provider: 'claude' })
  try {
    await page.setViewportSize({ width: 390, height: 844 })
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await authenticateWorkspace(page)
    await askAboutSelection(page, page.locator('.activity-message').filter({ hasText: reply }), 0, 80)
    const panel = page.getByRole('dialog', { name: 'Side questions' })
    await panel.getByRole('textbox').fill('Long draft\n'.repeat(12))
    await page.evaluate(() => {
      Object.defineProperty(window.visualViewport!, 'height', { configurable: true, value: 240 })
      window.visualViewport!.dispatchEvent(new Event('resize'))
    })
    await expect.poll(async () => (await panel.boundingBox())!.height).toBe(240)
    const ask = panel.getByRole('button', { name: 'Ask', exact: true })
    const bounds = (await ask.boundingBox())!
    expect(bounds.y + bounds.height).toBeLessThanOrEqual(240)
    await ask.click()
    await expect(panel.getByRole('status').filter({ hasText: 'Answered' })).toHaveCount(1)
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  }
})

test('a pending side question can be withdrawn while the reply continues', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review the layout. fixture:chat-hang', provider: 'claude' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
  const asked = await workspace.api(`/api/chats/${chat.id}/side-questions`, 'POST', { id: randomUUID(), text: 'fixture:side-pending Why this order?' })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  await openOverview(page)
  await page.getByRole('button', { name: /^Side question · Claude Code is answering/ }).click()
  const panel = page.getByRole('dialog', { name: 'Side questions' })
  await expect(panel.getByText('Answering…')).toBeVisible()
  await expect.poll(() => panel.boundingBox()).toEqual({
    x: 0,
    y: 0,
    width: 390,
    height: 844,
  })
  const field = panel.getByRole('textbox')
  await field.fill('Keep this draft')
  // Simulate a keyboard that pans the visual viewport but leaves innerHeight unchanged.
  await page.evaluate(() => {
    const viewport = window.visualViewport!
    Object.defineProperty(viewport, 'height', { configurable: true, value: 420 })
    Object.defineProperty(viewport, 'offsetTop', { configurable: true, value: 32 })
    viewport.dispatchEvent(new Event('resize'))
  })
  await expect.poll(() => panel.boundingBox()).toEqual({
    x: 0,
    y: 32,
    width: 390,
    height: 420,
  })
  const input = (await field.boundingBox())!
  expect(input.y + input.height).toBeLessThanOrEqual(452)
  expect(input.y).toBeGreaterThan(340)
  await page.evaluate(() => {
    const viewport = window.visualViewport!
    Reflect.deleteProperty(viewport, 'height')
    Reflect.deleteProperty(viewport, 'offsetTop')
    viewport.dispatchEvent(new Event('resize'))
  })
  await expect(field).toHaveValue('Keep this draft')
  await expect.poll(() => panel.boundingBox()).toEqual({
    x: 0,
    y: 0,
    width: 390,
    height: 844,
  })
  await panel.getByRole('button', { name: 'Withdraw' }).press('Enter')
  await expect(panel.getByText('Withdrawn')).toBeVisible()
  await expect(panel.getByRole('button', { name: 'Close dialog' })).toBeFocused()
  await panel.getByRole('button', { name: 'Back to conversation panel' }).click()
  await expect(page.getByTestId('side-question-button')).toBeFocused()
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  expect(detail.sideQuestions[0]).toMatchObject({ id: asked.id, status: 'cancelled' })
  expect(detail.execution.status).toBe('running')
  // Frees the workspace's runner for the next journey.
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
})

test('a Codex reply answers side questions from its running turn', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review the layout. fixture:chat-hang', provider: 'codex' })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const message = page.locator('.activity-message').filter({ hasText: reply })
  await expect(message).toBeVisible()
  await askAboutSelection(page, message)
  const panel = page.getByRole('dialog', { name: 'Side questions' })
  await panel.getByRole('button', { name: 'How side questions work' }).click()
  await expect(panel.getByText('Codex answers in a single reply. If it tries to run a tool')).toBeVisible()
  await panel.getByRole('button', { name: 'How side questions work' }).click()
  await panel.getByRole('textbox', { name: 'Your question about this passage' }).fill('Why trace the boundaries first?')
  await panel.getByRole('button', { name: 'Ask', exact: true }).click()
  await expect(panel.getByText('Side answer: Why trace the boundaries first?')).toBeVisible()
  // The question neither steered nor joined the running turn.
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  expect(detail.execution.status).toBe('running')
  expect(detail.sideQuestions.map((question: { status: string }) => question.status)).toEqual(['answered'])
  const events = JSON.stringify(workspace.service.store.events(chat.id, 0, 200))
  for (const side of ['Why trace the boundaries first?', 'Side answer'])
    expect(events).not.toContain(side)
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
})
