import type { BrowserContext, Page } from '@playwright/test'
import type { Workspace } from './fixtures'
import { createHash, randomUUID } from 'node:crypto'
import { writeFile } from 'node:fs/promises'
import path from 'node:path'
import {
  signIn as authenticateWorkspace,
  expect,
  expectChatReady,
  expectFollowing,
  expectSingleScroll,
  initializeRepository,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { sidebar, signOutFromMenu } from './navigation'

// Readers receive calls summarized, so output no longer limits a page: these fixtures
// exceed the 300-event opening window instead. The output still exercises summaries.
function historyNoise(id: string) {
  return Array.from({ length: 128 }, (_, index) => createHash('sha256').update(`${id}:${index}`).digest('hex')).join('')
}

async function timelineChat(workspace: Workspace, title: string) {
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.store.put('chats', { id: chat.id, title })
  return { chat, execution: workspace.service.chatRun(chat.id, title) }
}

test('large timeline answers load completely through bounded content chunks', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat } = await timelineChat(workspace, 'Large timeline answer')
  const answer = `${'bounded fragment '.repeat(18_000)}end of large answer`
  workspace.service.store.event(chat.id, 'item.completed', '', {
    item: { id: 'large-answer', type: 'agent_message', text: answer },
  })
  const chunks: number[] = []
  page.on('response', (response) => {
    if (response.url().includes('/timeline-content'))
      chunks.push(response.status())
  })
  await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
  await authenticateWorkspace(page)
  await expect(page.locator('.activity-message').filter({ hasText: 'end of large answer' })).toBeVisible()
  expect(chunks.filter(status => status === 200).length).toBeGreaterThan(1)
})

test('chat groups visible calls despite diagnostics, updates and global event ID gaps', async ({ page, workspace }) => {
  const { chat, execution } = await timelineChat(workspace, 'Visible tool groups')
  // Seed the mocked stream in one native call. Omit a marker between each
  // start and update, just as a different conversation consumes a global ID.
  const calls = Array.from({ length: 65 }, (_, i) => {
    const item = { id: `group-tool-${i}`, type: 'command_execution', command: `echo grouping-${i}` }
    return [
      { type: 'item.started', text: '', payload: { item: { ...item, status: 'in_progress' } } },
      { type: 'diagnostic', text: 'heartbeat' },
      { type: 'diagnostic', text: 'other conversation' },
      { type: 'item.updated', text: '', payload: { item } },
      { type: 'item.completed', text: '', payload: { item: { ...item, exit_code: 0 } } },
    ]
  })
  workspace.service.store.seedEvents(chat.id, calls.flat())
  const events = workspace.service.store.events(chat.id, 0, 500).filter(event => event.text !== 'other conversation')
  expect(events.filter((event, index) => index > 0 && event.id > events[index - 1]!.id + 1).length).toBeGreaterThanOrEqual(65)
  await useRelayForHttpMocks(page)
  await page.route(`**/chats/${chat.id}/stream*`, route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: ${events.at(-1)!.id}\nevent: batch\ndata: ${JSON.stringify({
      events,
      state: { execution, chat: workspace.service.chats.detail(chat.id), artifacts: [] },
      reset: true,
      more: false,
      history: `grouping:${chat.id}`,
      hasOlder: false,
    })}\n\n`,
  }))
  await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const groups = page.getByTestId('agent-actions')
  await expect(groups).toHaveCount(1)
  await expect(groups).toContainText('Ran 65 commands')
  await groups.locator(':scope > button').click()
  const steps = groups.getByTestId('agent-step')
  await expect(steps).toHaveCount(30)
  await expect(steps.first()).toContainText('grouping-35')
  await groups.getByText('Previous steps').click()
  await expect(steps.first()).toContainText('grouping-5')
  await groups.getByText('Previous steps').click()
  await expect(steps).toHaveCount(5)
  await expect(steps.first()).toContainText('grouping-0')
  await groups.getByText('Newer steps (60)').click()
  await expect(steps.last()).toContainText('grouping-34')
  const latest = groups.getByText('Jump to latest (30)')
  await latest.scrollIntoViewIfNeeded()
  await expect(latest).toBeInViewport()
  await latest.click()
  await expect(steps.last()).toContainText('grouping-64')
  await groups.getByText('Previous steps').click()
  await steps.first().click()
  await expect(page.getByTestId('agent-step-sheet')).toContainText('step 6 of 65')
})

test('markdown tables wrap prose and keep wide columns reachable within the conversation', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat } = await timelineChat(workspace, 'Markdown tables')
  const description = 'Missing or running required checks keep waiting; required failure wakes the agent. Optional checks do not block. Push a new commit or close the PR and the old wait should report that change.'
  const longPath = `https://example.test/${'long-path-segment/'.repeat(20)}`
  const columns = Array.from({ length: 12 }, (_, i) => `Column ${i + 1}`)
  const text = [
    '| Feature | What to verify |',
    '| --- | --- |',
    `| Waiting for required PR checks | ${description} |`,
    `| Long link and code | [Reference](${longPath}) and \`${longPath}\` |`,
    '',
    'The paragraph after the table stays readable.',
    '',
    `| ${columns.join(' | ')} |`,
    `| ${columns.map(() => '---').join(' | ')} |`,
    `| ${columns.map((_, i) => `Value ${i + 1}`).join(' | ')} |`,
  ].join('\n')
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'table-layout', type: 'agent_message', text } })
  await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const message = page.locator('.activity-message').filter({ hasText: 'The paragraph after the table stays readable.' })
  await expect(message.getByRole('table')).toHaveCount(2)

  for (const width of [1488, 390, 320]) {
    await page.setViewportSize({ width, height: 900 })
    const proseTable = message.getByRole('table').first()
    const layout = await proseTable.evaluate((table) => {
      const markdown = table.closest('.markdown')!
      const cell = table.querySelector('tbody tr td:last-child')!
      const range = document.createRange()
      range.selectNodeContents(cell)
      return {
        tableWidth: table.getBoundingClientRect().width,
        messageWidth: markdown.clientWidth,
        messageOverflow: markdown.scrollWidth - markdown.clientWidth,
        textLines: range.getClientRects().length,
        cellFont: getComputedStyle(cell).fontSize,
        messageFont: getComputedStyle(markdown).fontSize,
      }
    })
    expect(layout.tableWidth).toBeLessThanOrEqual(layout.messageWidth + 1)
    expect(layout.messageOverflow).toBeLessThanOrEqual(1)
    expect(layout.textLines).toBeGreaterThan(1)
    expect(layout.cellFont).toBe(layout.messageFont)
    const output = page.getByRole('region', { name: 'Activity output' })
    expect(await output.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    await expect(message.getByRole('link', { name: 'Reference', exact: true })).toHaveAttribute('href', longPath)

    if (width === 320) {
      const wideTable = message.getByRole('table').last()
      const headerLines = await wideTable.getByRole('columnheader').first().evaluate((cell) => {
        const range = document.createRange()
        range.selectNodeContents(cell)
        return range.getClientRects().length
      })
      expect(headerLines).toBeLessThanOrEqual(2)
      const scroll = await wideTable.evaluate((table) => {
        const container = table.parentElement!
        container.scrollIntoView({ block: 'center', inline: 'nearest' })
        container.scrollLeft = container.scrollWidth
        return { left: container.scrollLeft, overflow: container.scrollWidth - container.clientWidth }
      })
      expect(scroll.overflow).toBeGreaterThan(0)
      expect(scroll.left).toBeGreaterThan(0)
      await expect(wideTable.getByRole('cell', { name: 'Value 12', exact: true })).toBeInViewport()
    }

    await message.scrollIntoViewIfNeeded()
    await page.screenshot({ path: test.info().outputPath(`markdown-tables-${width}.png`), animations: 'disabled' })
  }
})

for (const viewport of ['phone', 'desktop'] as const) {
  test(`conversation on ${viewport} automatically fills folded history without a click or scroll`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    await page.setViewportSize(viewport === 'phone' ? { width: 390, height: 844 } : { width: 1440, height: 1100 })
    const { chat } = await timelineChat(workspace, 'Folded history')

    const messages = Array.from({ length: 100 }, (_, i) => {
      const text = `Buffered message ${i}: earlier conversation context.`
      return { type: 'item.completed', text, payload: { item: { id: `buffer-${i}`, type: 'agent_message', text } } }
    })

    // Reads fold into a single summary; a window of short rows still prefetches older pages.
    const reads = Array.from({ length: 600 }, (_, i) => ({
      type: 'item.completed',
      text: 'Checked a file',
      payload: {
        item: {
          id: `fold-${i}`,
          type: 'command_execution',
          command: 'cat README.md',
          exit_code: 0,
          aggregated_output: historyNoise(`fold-${i}`),
        },
      },
    }))
    workspace.service.store.seedEvents(chat.id, [
      ...messages,
      ...reads,
      { type: 'item.completed', text: 'Latest short answer', payload: { item: { id: 'latest-short', type: 'agent_message', text: 'Latest short answer' } } },
    ])
    const requests: string[] = []
    page.on('request', (request) => {
      if (request.url().includes('/history?'))
        requests.push(request.url())
    })
    await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
    await authenticateWorkspace(page)
    await expect(page.locator('.activity-message').filter({ hasText: 'Latest short answer' })).toBeVisible()
    await expect(page.locator('.activity-message').filter({ hasText: 'Buffered message 99:' })).toBeAttached()
    expect(requests.length).toBeGreaterThanOrEqual(1)
    expect(new Set(requests).size).toBe(requests.length)
    const summaries = await page.getByTestId('agent-actions').allTextContents()
    const readCounts = summaries.flatMap(text => [...text.matchAll(/Read (\d+) files/g)].map(match => Number(match[1])))
    expect(readCounts).toEqual([600])
    // Loading older pages must keep following the latest output.
    const scroller = page.getByRole('region', { name: 'Activity output' })
    await expect.poll(() => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(2)
    await expectFollowing(page)
    await page.screenshot({ path: test.info().outputPath(`${viewport}-automatic-history.png`), animations: 'disabled' })
  })
}

test('an older page preserves expanded newer tools and their open detail sheet', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat } = await timelineChat(workspace, 'Earlier timeline page')
  workspace.service.store.event(chat.id, 'turn.started', '')
  workspace.service.store.seedEvents(chat.id, Array.from({ length: 420 }, (_, i) => ({
    type: 'item.completed',
    text: '',
    payload: {
      item: {
        id: `inspect-${i}`,
        type: 'command_execution',
        command: `echo inspect-${i}`,
        exit_code: 0,
        aggregated_output: historyNoise(`inspect-${i}`),
      },
    },
  })))

  let release!: () => void
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  let requested = false
  await page.route('**/history?**', async (route) => {
    requested = true
    await gate
    await route.continue()
  })
  try {
    await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const groups = page.getByTestId('agent-actions')
    await expect(groups).toHaveCount(1)
    const group = groups.first()
    await group.locator(':scope > button').click()
    const step = group.getByTestId('agent-step').first()
    const label = (await step.textContent())!.match(/echo inspect-\d+/)![0]
    const stepCount = await group.getByTestId('agent-step').count()
    await step.click()
    const sheet = page.getByTestId('agent-step-sheet')
    await expect(sheet).toBeVisible()
    // A pending automatic page can finish while the reader inspects a tool.
    await expect.poll(() => requested).toBe(true)
    release()
    await expect(group).toContainText('Ran 420 commands')
    await expect(sheet).toBeVisible()
    await expect(sheet).toContainText(label)
    await expect(page.getByTestId('agent-step')).toHaveCount(stepCount)
  }
  finally {
    release()
    await page.unrouteAll({ behavior: 'wait' })
  }
})

test('one refresh reveals a failure interleaved by reordered history', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat } = await timelineChat(workspace, 'Parallel history')
  const call = (index: number, started: boolean) => ({
    type: started ? 'item.started' : 'item.completed',
    text: '',
    payload: {
      item: {
        id: `task-${index}`,
        type: 'command_execution',
        command: `echo task-${index}`,
        status: started ? 'in_progress' : index < 0 ? 'failed' : 'completed',
        ...(!started && { exit_code: index < 0 ? 1 : 0 }),
      },
    },
  })
  // The opening window contains only completions. The earlier page moves
  // the last command forward and inserts a failure inside the visible page.
  workspace.service.store.seedEvents(chat.id, [
    ...Array.from({ length: 269 }, (_, i) => call(i, true)),
    call(299, true),
    call(270, true),
    call(-1, false),
    ...Array.from({ length: 300 }, (_, i) => call(i, false)),
  ])

  let release!: () => void
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  await page.route('**/history?**', async (route) => {
    await gate
    await route.continue()
  })
  try {
    await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const group = page.getByTestId('agent-actions')
    await group.locator(':scope > button').click()
    const steps = group.getByTestId('agent-step')
    await expect(steps.first()).toContainText('task-270')
    release()
    const refresh = group.getByText('Show updates (1)')
    await expect(refresh).toBeVisible()
    await expect(steps.first()).toContainText('task-270')
    await refresh.click()
    await expect(refresh).toHaveCount(0)
    await expect(steps).toHaveCount(30)
    await expect(steps.first()).toContainText('Exit 1')
  }
  finally {
    release()
    await page.unrouteAll({ behavior: 'wait' })
  }
})

test('automatic history pauses on errors and resumes only after retry', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat } = await timelineChat(workspace, 'Retrying history')
  // More than the opening window and one older page, so a third request follows the retry.
  const events = Array.from({ length: 1400 }, (_, i) => ({
    type: 'item.completed',
    text: 'Checked a file',
    payload: {
      item: {
        id: `retry-${i}`,
        type: 'command_execution',
        command: 'cat README.md',
        exit_code: 0,
        aggregated_output: historyNoise(`retry-${i}`),
      },
    },
  }))
  workspace.service.store.seedEvents(chat.id, events)

  let requests = 0
  let fail = true
  await page.route('**/history?**', async (route) => {
    requests++
    if (fail)
      await route.fulfill({ status: 503, json: { error: 'History temporarily unavailable' } })
    else
      await route.continue()
  })
  await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const retry = page.getByRole('button', { name: 'Retry', exact: true })
  await expect(retry).toBeVisible()
  expect(requests).toBe(1)
  // Both resize and scroll normally trigger prefetch; neither should retry errors.
  await page.setViewportSize({ width: 1440, height: 1100 })
  await page.getByRole('region', { name: 'Activity output' }).evaluate(async (el) => {
    el.dispatchEvent(new Event('scroll'))
    await new Promise(requestAnimationFrame)
    await new Promise(requestAnimationFrame)
  })
  expect(requests).toBe(1)
  fail = false
  await retry.click()
  await expect(retry).not.toBeVisible()
  await expect.poll(() => requests).toBeGreaterThanOrEqual(3)
  await expectFollowing(page)

  const summary = page.getByTestId('agent-actions')
  await expect(summary).toHaveCount(1)
  await expect(summary).toContainText(/Read 1,?400 files/)
  await summary.locator(':scope > button').click()
  await expect(summary.getByTestId('agent-step')).toHaveCount(30)
  await expect(summary).toContainText('18–47 of 47')
})

test('signing out closes live subscriptions before the session is revoked', async ({ page, workspace }) => {
  await page.goto(workspacePath(workspace.url))
  await authenticateWorkspace(page)
  await sidebar(page).getByRole('link', { name: 'New conversation', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'What are we building?' })).toBeVisible()
  const unauthorized: string[] = []
  page.on('response', (response) => {
    if (response.status() === 401)
      unauthorized.push(response.url())
  })
  await page.route('**/api/account/logout', async (route) => {
    const response = await route.fetch()
    // Leave the UI mounted after revocation: an open stream would immediately
    // close and trigger its access check before the logout response arrives.
    await new Promise(resolve => setTimeout(resolve, 800))
    await route.fulfill({ response })
  })
  await signOutFromMenu(page)
  await expect(page.getByLabel('Email address')).toBeVisible()
  expect(unauthorized).toEqual([])
})

test('signIn settles an authenticated root redirect before reloading', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspace.url)
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: 'Fil', exact: true })).toBeVisible()

  // Keep the transient authenticated root observable before its navigation
  // begins. A stalled destination request alone makes Playwright locators wait
  // for navigation, hiding the race rather than exercising it.
  await page.addInitScript((installationSlug) => {
    if (location.pathname !== '/')
      return
    const target = window as typeof window & { releaseRootNavigation?: () => void }
    let destination = ''
    let blocked = true
    window.navigation?.addEventListener('navigate', (event) => {
      if (blocked && event.cancelable && new URL(event.destination.url).pathname === `/installations/${installationSlug}/`) {
        event.preventDefault()
        destination = event.destination.url
      }
    })
    target.releaseRootNavigation = () => {
      blocked = false
      if (destination)
        location.assign(destination)
    }
  }, workspace.installationSlug)
  await page.goto(workspace.url, { waitUntil: 'commit' })
  await expect(page.getByRole('button', { name: 'Sign out', exact: true, includeHidden: true }).first()).toBeAttached()
  const reload = page.reload.bind(page)
  page.reload = async (options) => {
    expect(new URL(page.url()).pathname, 'the fixture must settle the root redirect before reload').toBe(`/installations/${workspace.installationSlug}/`)
    return reload(options)
  }

  const authenticated = authenticateWorkspace(page).then(() => undefined, error => error)
  // A controlled navigation stall exposes the transient authenticated root;
  // this is fault injection, not extra time for a success assertion.
  await page.waitForTimeout(500)
  await page.evaluate(() => (window as typeof window & { releaseRootNavigation?: () => void }).releaseRootNavigation?.())
  expect(await authenticated).toBeUndefined()
  await expect(page).toHaveURL(new RegExp(`/installations/${workspace.installationSlug}/$`))
  await expect(page.getByRole('heading', { name: 'Fil', exact: true })).toBeVisible()
})

test('two independent clients follow deltas, recover offline, refresh mid-answer and survive a server restart', async ({ page, browser, workspace }) => {
  test.setTimeout(90000)
  initializeRepository(workspace.projectPath)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const contexts: BrowserContext[] = []
  // Workspace cleanup removes this control only after stopping its provider process.
  const streamLimit = path.join(workspace.projectPath, `fixture-stream-${randomUUID()}`)
  const releaseThrough = (part: number) => writeFile(streamLimit, String(part))
  const signIn = async (target: Page) => {
    await useRelayForHttpMocks(target)
    await target.goto(workspacePath(workspace.url))
    await authenticateWorkspace(target)
    await expect(target.getByRole('heading', { name: 'Fil', exact: true })).toBeVisible()
    // Reusing an authenticated page must also settle its account view safely.
    await authenticateWorkspace(target)
    await expect(target.getByRole('heading', { name: 'Fil', exact: true })).toBeVisible()
    await target.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
  }

  const message = (target: Page) => target.locator('.activity-message').filter({ hasText: 'Streaming proof:' })
  const requests: string[] = []
  page.on('request', (request) => {
    if (request.url().includes('/api/'))
      requests.push(request.url())
  })
  try {
    const second = await browser.newContext({ baseURL: workspace.url })
    contexts.push(second)
    const other = await second.newPage()
    await Promise.all([signIn(page), signIn(other)])
    await releaseThrough(5)
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: `fixture:stream\nfixture:stream-limit:${streamLimit}` })
    await expect(message(page)).toContainText('005')
    await expect(message(other)).toContainText('005')
    await other.setViewportSize({ width: 1201, height: 800 })
    await other.getByRole('button', { name: 'Conversation panel', exact: true }).click()
    await expect(other.getByRole('complementary', { name: 'Conversation panel' })).toBeVisible()
    // The beacon transport permits one finite read before its first live batch.
    // Once connected, deltas must arrive without recurring history/metadata reads.
    requests.length = 0
    await second.setOffline(true)
    await releaseThrough(20)
    await expect(message(page)).toContainText('020')
    const notice = other.getByRole('region', { name: 'Chat workspace', exact: true }).getByRole('status').filter({ hasText: /Offline|Reconnecting/ })
    await expect(notice).toBeVisible()
    await expect.poll(() => notice.evaluate((el) => {
      const pill = el.getBoundingClientRect()
      const column = document.querySelector('.chat-dock')!.getBoundingClientRect()
      return Math.abs(pill.left + pill.width / 2 - column.left - column.width / 2)
    })).toBeLessThan(1)
    await second.setOffline(false)
    await releaseThrough(25)
    await expect(message(other)).toContainText('025')
    expect(requests.some(url => /\/events\?|\/artifacts$/.test(url))).toBe(false)
    await page.reload()
    await releaseThrough(35)
    await expect(message(page)).toContainText('035')
    requests.length = 0
    await expect(message(page)).not.toContainText('100')
    await page.setViewportSize({ width: 390, height: 844 })
    await page.emulateMedia({ colorScheme: 'dark' })
    await expectSingleScroll(page)
    await page.screenshot({ path: test.info().outputPath('stream-mobile-dark.png'), animations: 'disabled' })
    // Each delivery deadline covers a bounded batch, independent of producer cadence.
    for (let part = 40; part <= 100; part += 5) {
      await releaseThrough(part)
      const checkpoint = String(part).padStart(3, '0')
      await expect(message(page)).toContainText(checkpoint)
      await expect(message(other)).toContainText(checkpoint)
    }

    await expect(message(page)).toContainText('100')
    await expect(message(other)).toContainText('100')
    await expect(message(page)).toHaveCount(1)
    await expect(message(other)).toHaveCount(1)
    // Compare streamed content: the header clock is not part of the provider output.
    expect(await message(page).locator('.markdown').textContent()).toBe(await message(other).locator('.markdown').textContent())
    await expectChatReady(page)
    // No event/metadata polling is required while watching the conversation.
    expect(requests.some(url => /\/events\?|\/artifacts$/.test(url))).toBe(false)
    await workspace.restart()
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'After server restart' })
    await expect(page.locator('.activity-message').filter({ hasText: 'After server restart' })).toHaveCount(2)
    await expect(other.locator('.activity-message').filter({ hasText: 'After server restart' })).toHaveCount(2)
    await expect(message(page)).toHaveCount(1)
    await expect(message(other)).toHaveCount(1)
    const third = await browser.newContext({ baseURL: workspace.url })
    contexts.push(third)
    const late = await third.newPage()
    await signIn(late)
    await expect(message(late)).toHaveCount(1)
    await expect(message(late)).toContainText('100')
    await expect(late.locator('.activity-message').filter({ hasText: 'After server restart' })).toHaveCount(2)
    // Route changes dispose old streams and cannot mix conversations.
    const empty = await workspace.api('/api/chats', 'POST', {})
    await page.goto(workspacePath(`${workspace.url}/chats/${empty.id}`))
    await expect(message(page)).toHaveCount(0)
    await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
    await expect(message(page)).toHaveCount(1)
  }
  finally {
    for (const context of contexts)
      await context.close()
  }
})

test('cached history survives reload, allows a rollback cache to reopen, and clears on logout', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Cache persistence proof' })
  // Create the previous cache on the same origin before the app can open its new cache.
  await page.route('**/history-cache-fixture', route => route.fulfill({ contentType: 'text/html', body: '<!doctype html>' }), { times: 1 })
  await page.goto('/history-cache-fixture')
  const openPreviousCache = () => page.evaluate(() => new Promise<boolean>((resolve, reject) => {
    let created = false
    const request = indexedDB.open('cairn-history-v4', 1)
    request.onupgradeneeded = () => {
      created = true
      const store = request.result.createObjectStore('entries', { keyPath: 'key' })
      store.createIndex('age', ['savedAt', 'size'])
      store.put({
        key: 'previous-conversation',
        savedAt: Date.now(),
        size: 2,
        text: '{}',
      })
    }

    request.onsuccess = () => {
      request.result.close()
      resolve(created)
    }

    request.onerror = () => reject(request.error)
  }))
  expect(await openPreviousCache()).toBe(true)
  await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
  await authenticateWorkspace(page)
  await expect(page.locator('.activity-message').filter({ hasText: 'Cache persistence proof' }).first()).toBeVisible()
  const count = (current = false) => page.evaluate(({ chatId, current }) => new Promise<number>((resolve, reject) => {
    const request = indexedDB.open('cairn-history-v5')
    request.onsuccess = () => {
      const db = request.result
      const tx = db.transaction('entries', 'readonly')
      const read = tx.objectStore('entries').getAll()
      read.onsuccess = () => resolve(current
        ? read.result.filter(entry => entry.key.endsWith(`/chats/${chatId}/stream`) && JSON.parse(entry.text).cursor > 0).length
        : read.result.length)
      tx.oncomplete = () => db.close()
    }

    request.onerror = () => reject(request.error)
  }), { chatId: chat.id, current })
  await expect.poll(() => count(true)).toBe(1)
  // The new client discards old snapshots. The previous client can still create
  // a working cache at its original database version after a server rollback.
  expect(await openPreviousCache()).toBe(true)
  const requests: string[] = []
  let release!: () => void
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  await page.route(`**/api/chats/${chat.id}/stream?**`, async (route) => {
    requests.push(route.request().url())
    await gate
    try {
      await route.continue()
    }
    catch (error) {
      // pageshow may replace an EventSource while its request is deliberately held.
      if (!(error instanceof Error) || !error.message.includes('Route is already handled'))
        throw error
    }
  })
  try {
    await page.reload()
    await expect(page.locator('.activity-message').filter({ hasText: 'Cache persistence proof' }).first()).toBeVisible()
    await expect.poll(() => requests.length).toBeGreaterThan(0)
    expect(new URL(requests[0]).searchParams.get('history')).toMatch(/^v2:/)
    expect(Number(new URL(requests[0]).searchParams.get('after'))).toBeGreaterThan(0)
  }
  finally {
    release()
    await page.unrouteAll({ behavior: 'wait' })
  }

  expect(await openPreviousCache()).toBe(true)
  await signOutFromMenu(page)

  // The installation can show the sign-in form before the browser reaches the account page.
  await page.waitForURL(new URL('/', workspace.url).href)
  await expect(page.getByLabel('Email address')).toBeVisible()
  await expect.poll(() => count()).toBe(0)
  expect(await openPreviousCache()).toBe(true)
})

test('a cached conversation restores the reading offset while its stream is still connecting', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat } = await timelineChat(workspace, 'Saved reading position')
  const chatKey = chat.slug || chat.id
  for (let i = 0; i < 40; i++) {
    const text = `Saved reading position ${i}. A longer paragraph to exercise the scrolling activity view across reloads.`
    workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: `cache-${i}`, type: 'agent_message', text } })
  }

  await page.goto(workspacePath(`${workspace.url}/chats/${chatKey}`))
  await authenticateWorkspace(page)
  await expect(page.locator('.activity-message').filter({ hasText: 'Saved reading position 39.' })).toBeVisible()
  const scroller = page.getByRole('region', { name: 'Activity output' })
  // Reading older output pauses following.
  await scroller.evaluate(element => element.scrollTop = 300)
  await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toBeVisible()
  await expect.poll(() => scroller.evaluate(element => element.scrollTop)).toBe(300)
  await expect.poll(() => page.evaluate(() => new Promise<number>((resolve) => {
    const request = indexedDB.open('cairn-history-v5')
    request.onsuccess = () => {
      const db = request.result
      const tx = db.transaction('entries', 'readonly')
      const read = tx.objectStore('entries').getAll()
      read.onsuccess = () => resolve(read.result.map(entry => JSON.parse(entry.text).position?.top).find(top => top === 300) ?? -1)
      tx.oncomplete = () => db.close()
    }
  }))).toBe(300)
  // A previous visit may have cached "running" just before the conversation completed.
  await page.goto(workspacePath(`${workspace.url}/agents`))
  await page.evaluate(() => new Promise<void>((resolve, reject) => {
    const request = indexedDB.open('cairn-history-v5')
    request.onsuccess = () => {
      const db = request.result
      const tx = db.transaction('entries', 'readwrite')
      const store = tx.objectStore('entries')
      const read = store.getAll()
      read.onsuccess = () => {
        for (const entry of read.result) {
          const value = JSON.parse(entry.text)
          // The saved conversation list is not a conversation.
          if (value.state?.execution)
            value.state.execution.status = 'running'
          store.put({ ...entry, text: JSON.stringify(value) })
        }
      }

      tx.oncomplete = () => {
        db.close()
        resolve()
      }

      tx.onerror = () => reject(tx.error)
    }
  }))
  let release!: () => void
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  const streamRoute = new RegExp(`/api/chats/(?:${chat.id}|${chat.slug})/stream\\?`)
  await page.route(streamRoute, async (route) => {
    await gate
    try {
      await route.continue()
    }
    catch (error) {
      // pageshow may replace an EventSource while its request is deliberately held.
      if (!(error instanceof Error) || !error.message.includes('Route is already handled'))
        throw error
    }
  })
  try {
    await page.goto(workspacePath(`${workspace.url}/chats/${chatKey}`))
    // Restores the cached reading offset before the stream connects.
    // Scroll anchoring may then absorb a sub-pixel change above the reader by moving the offset.
    await expect.poll(() => scroller.evaluate(element => Math.abs(element.scrollTop - 300))).toBeLessThanOrEqual(1)
    await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toBeVisible()
  }
  finally {
    release()
    await page.unrouteAll({ behavior: 'wait' })
  }

  await expect(page.getByRole('status').filter({ hasText: 'Updating…' })).toHaveCount(0)
  // The way back resumes following and keeps keyboard focus in the reader.
  const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
  await latest.focus()
  await page.keyboard.press('Enter')
  await expect(scroller).toBeFocused()
  await expectFollowing(page)
  // Finish removing the previous button before starting a fresh reading gesture.
  await expect(latest).toHaveCount(0)
  // Scrolling up pauses following again; scrolling back to the end resumes it, as on Android.
  await scroller.evaluate(element => element.scrollTop = 300)
  await expect(latest).toBeVisible()
  // A scroll while the way back holds keyboard focus keeps it there.
  await latest.focus()
  await scroller.evaluate(element => element.scrollTop -= 40)
  await expect(latest).toBeFocused()
  // Reaching the end removes it, handing focus to the reader.
  await scroller.evaluate(element => element.scrollTop = element.scrollHeight)
  await expect(latest).toHaveCount(0)
  await expect(scroller).toBeFocused()
  await expectFollowing(page)
})

function savedHistory(page: Page, id: string) {
  return page.evaluate(chatId => new Promise<{ cursor: number, top?: number, follow?: boolean } | null>((resolve) => {
    const open = indexedDB.open('cairn-history-v5')
    open.onsuccess = () => {
      const db = open.result
      const tx = db.transaction('entries')
      const request = tx.objectStore('entries').getAll()
      request.onsuccess = () => {
        const value = request.result.map(entry => JSON.parse(entry.text)).find(entry => entry.state?.execution?.chatId === chatId)
        resolve(value ? { cursor: value.cursor, top: value.position?.top, follow: value.position?.follow } : null)
      }

      tx.oncomplete = () => db.close()
    }
  }), id)
}

// Capture even the shortest cascade before the browser can finish it.
async function trackResumeAnimations(page: Page) {
  await page.addInitScript(() => {
    const animate = Element.prototype.animate
    Element.prototype.animate = function (this: Element, ...args: Parameters<Element['animate']>) {
      const animation = animate.apply(this, args)
      if (animation.id === 'resume-message')
        this.setAttribute('data-resumed', String(animation.effect!.getTiming().delay))
      return animation
    }
  })
}

test('a saved conversation reveals only appended messages and respects reduced motion', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await trackResumeAnimations(page)
  const { chat } = await timelineChat(workspace, 'Saved preview')
  const url = workspacePath(`${workspace.url}/chats/${chat.slug || chat.id}`)
  const append = (text: string) => workspace.service.store.event(chat.id, 'item.completed', text, {
    item: { id: randomUUID(), type: 'agent_message', text },
  })
  const messages = page.locator('.chat-message')
  append('Already visible')
  await page.goto(url)
  await authenticateWorkspace(page)
  await expect(messages.last()).toContainText('Already visible')
  let cursor = 0

  for (const reducedMotion of ['no-preference', 'reduce'] as const) {
    await expect.poll(async () => (await savedHistory(page, chat.id))?.cursor ?? 0).toBeGreaterThan(cursor)
    cursor = (await savedHistory(page, chat.id))!.cursor
    await page.emulateMedia({ reducedMotion })
    await page.goto(workspacePath(`${workspace.url}/agents`))
    const text = `New reply with ${reducedMotion}`
    append(text)
    await page.goto(url)
    await expect(messages.last()).toContainText(text)
    await expect(page.locator('[data-resumed]')).toHaveCount(reducedMotion === 'reduce' ? 0 : 1)
    if (reducedMotion !== 'reduce')
      await expect(messages.last()).toHaveAttribute('data-resumed', '0')
  }
})

test('following the latest output resumes a long backlog on the recent window, while a reader keeps its place', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  await trackResumeAnimations(page)
  const { chat } = await timelineChat(workspace, 'Backlog resume')
  const chatKey = chat.slug || chat.id
  const write = (from: number, to: number) => {
    // The native fixture starts a Rust helper for each call, so append each
    // disconnected batch in one transaction instead of one process per event.
    const events = Array.from({ length: to - from }, (_, offset) => {
      const i = from + offset
      const text = `Resume line ${String(i).padStart(3, '0')}. A paragraph to retain a stable reading position.`
      return { type: 'item.completed', text, payload: { item: { id: `resume-${i}`, type: 'agent_message', text } } }
    })
    workspace.service.store.seedEvents(chat.id, events)
  }

  const line = (i: number) => page.locator('.activity-message').filter({ hasText: `Resume line ${String(i).padStart(3, '0')}.` })
  const saved = () => savedHistory(page, chat.id)
  const streams: string[] = []
  page.on('request', (request) => {
    if (request.url().includes(`/api/chats/${chat.id}/stream?`) || request.url().includes(`/api/chats/${chat.slug}/stream?`))
      streams.push(request.url())
  })
  write(0, 40)
  await page.goto(workspacePath(`${workspace.url}/chats/${chatKey}`))
  await authenticateWorkspace(page)
  await expect(line(39)).toBeVisible()
  await expect.poll(async () => (await saved())?.cursor ?? 0).toBeGreaterThan(0)

  // Following viewers skip the backlog: the cached lines give way to the latest window.
  await page.goto(workspacePath(`${workspace.url}/agents`))
  // Exceed the 300-event opening window, leaving line 150 on the older page.
  write(40, 500)
  streams.length = 0
  await page.goto(workspacePath(`${workspace.url}/chats/${chatKey}`))
  await expect(line(499)).toBeVisible()
  await expect(line(499)).toHaveAttribute('data-resumed', '0')
  await expect(line(498)).toHaveAttribute('data-resumed', '30')
  await expect(line(496)).toHaveAttribute('data-resumed', '90')
  await expect(line(470)).not.toHaveAttribute('data-resumed')
  expect(new URL(streams[0]).searchParams.get('recent')).toBe('1')
  await expect(line(39)).toHaveCount(0)
  await expectFollowing(page)
  const scroller = page.getByRole('region', { name: 'Activity output' })
  const distanceFromEnd = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)

  // Pausing to read keeps the last rows in place as older entries acquire their real heights.
  await scroller.hover()
  await page.mouse.wheel(0, -160)
  await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toHaveCSS('opacity', '1')
  // A transient frame can reach the expected gap before deferred rows settle.
  await expect(scroller.locator('.activity-conversation:not(.defer-layout)')).toBeAttached()
  await expect.poll(async () => Math.abs(await distanceFromEnd() - 160)).toBeLessThan(2)

  // Older messages load from the window's boundary.
  await expect.poll(async () => {
    await scroller.evaluate(el => el.scrollTop = 0)
    return line(150).count()
  }).toBe(1)

  // A reader of older messages keeps the replay and its place. Reading mid-history
  // stays clear of older-page prefetching, which shifts the offset to hold the content.
  await scroller.evaluate(el => el.scrollTop = Math.round(el.scrollHeight / 2))
  await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toBeVisible()
  const top = await scroller.evaluate(el => el.scrollTop)
  await expect.poll(async () => (await saved())?.top).toBe(top)
  expect((await saved())?.follow).toBe(false)
  const anchor = await scroller.evaluate((el) => {
    const edge = el.getBoundingClientRect().top
    const first = [...el.querySelectorAll('.activity-message')].find(message => message.getBoundingClientRect().top >= edge)
    return Number(first?.textContent?.match(/Resume line (\d{3})\./)?.[1])
  })
  expect(anchor).toBeGreaterThan(0)
  const anchorTop = async () => (await line(anchor).boundingBox())?.y ?? Number.NaN
  const before = await anchorTop()
  await page.goto(workspacePath(`${workspace.url}/agents`))
  write(500, 960)
  streams.length = 0
  await page.goto(workspacePath(`${workspace.url}/chats/${chatKey}`))
  await expect(line(959)).toBeAttached()
  await expect(page.locator('[data-resumed]')).toHaveCount(0)
  expect(new URL(streams[0]).searchParams.get('recent')).toBeNull()
  await expect.poll(async () => Math.abs(await anchorTop() - before)).toBeLessThan(2)
  await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toBeVisible()
})

test('recent history loads older pages without moving the reader and survives a blocked reconnect', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)

  // Keep this history bounded in its own conversation.
  const other = await timelineChat(workspace, 'Preceding conversation')
  workspace.service.store.event(other.chat.id, 'diagnostic', 'boundary')
  const previousEventId = workspace.service.store.events(other.chat.id).at(-1)?.id ?? 0
  const { chat } = await timelineChat(workspace, 'Paged history')
  const chatKey = chat.slug || chat.id
  // Keep the first 250 messages outside the 300-event opening window.
  const events = Array.from({ length: 550 }, (_, i) => {
    const text = `Paged line ${String(i).padStart(3, '0')}. A paragraph to retain a stable reading position.`
    return { type: 'item.completed', text, payload: { item: { id: `page-${i}`, type: 'agent_message', text } } }
  })
  workspace.service.store.seedEvents(chat.id, events)

  const savedEvents = workspace.service.store.events(chat.id)
  expect(savedEvents).toHaveLength(550)
  expect(savedEvents.map(({
    chatId,
    type,
    text,
    payload,
  }) => ({
    chatId,
    type,
    text,
    payload,
  }))).toEqual(
    events.map(event => ({ chatId: chat.id, ...event })),
  )
  expect(savedEvents[0].id).toBeGreaterThan(previousEventId)
  expect(new Set(savedEvents.map(event => event.id)).size).toBe(550)
  expect(savedEvents.every((event, index) => index === 0 || event.id > savedEvents[index - 1].id)).toBe(true)

  await page.goto(workspacePath(`${workspace.url}/chats/${chatKey}`))
  await authenticateWorkspace(page)
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 549' })).toBeVisible()
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 249' })).toHaveCount(0)
  let release!: () => void
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  let requested = false
  await page.route('**/history?**', async (route) => {
    requested = true
    await gate
    await route.continue()
  })
  const scroller = page.getByRole('region', { name: 'Activity output' })
  // Prefetch before reaching the start, as on Android.
  await scroller.evaluate(el => el.scrollTop = 2 * el.clientHeight)
  await expect.poll(() => requested).toBe(true)
  // Continue scrolling while the older page is in flight.
  await scroller.evaluate(el => el.scrollTop -= 120)
  const anchor = page.locator('.activity-message').filter({ hasText: 'Paged line 250' })
  const top = (await anchor.boundingBox())!.y
  release()
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 150' })).toBeAttached()
  await expect.poll(async () => Math.abs((await anchor.boundingBox())!.y - top)).toBeLessThan(2)
  await page.unrouteAll({ behavior: 'wait' })
  await useRelayForHttpMocks(page)
  // Read beyond the former 200-event cache window, then persist all loaded pages.
  await scroller.evaluate(el => el.scrollTop = 0)
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 050' })).toBeAttached()
  await scroller.evaluate(el => el.scrollTop = 0)
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 000' })).toBeAttached()
  // Wait for the complete history and pagination boundary to reach disk before
  // asserting that reopening needs no history requests at all.
  await expect.poll(async () => {
    await scroller.evaluate(el => el.scrollTop = 0)
    return page.evaluate(chatId => new Promise<boolean>((resolve) => {
      const open = indexedDB.open('cairn-history-v5')
      open.onsuccess = () => {
        const db = open.result
        const tx = db.transaction('entries')
        const request = tx.objectStore('entries').getAll()
        request.onsuccess = () => resolve(request.result.some((entry) => {
          const saved = JSON.parse(entry.text)
          return saved.state?.execution?.chatId === chatId && saved.entries.length >= 550 && saved.hasOlder === false
        }))
        tx.oncomplete = () => db.close()
      }
    }), chat.id)
  }).toBe(true)
  // Move back to the latest content and let its bounded disk snapshot commit.
  await page.getByRole('button', { name: 'Latest messages', exact: true }).click()
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 549' })).toBeVisible()
  await expect.poll(() => page.evaluate(() => new Promise<number>((resolve) => {
    const open = indexedDB.open('cairn-history-v5')
    open.onsuccess = () => {
      const db = open.result
      const tx = db.transaction('entries')
      const request = tx.objectStore('entries').getAll()
      request.onsuccess = () => resolve(Math.max(0, ...request.result.map(e => JSON.parse(e.text).entries?.length ?? 0)))
      tx.oncomplete = () => db.close()
    }
  }))).toBeGreaterThanOrEqual(550)
  let repeatedHistoryReads = 0
  page.on('request', (request) => {
    if (request.url().includes(`/chats/${chat.id}/history?`) || request.url().includes(`/chats/${chat.slug}/history?`))
      repeatedHistoryReads++
  })
  const streamRoute = new RegExp(`/api/chats/(?:${chat.id}|${chat.slug})/stream\\?`)
  await page.route(streamRoute, route => route.abort())
  await page.reload()
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 549' })).toBeVisible()
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 000' })).toBeAttached()
  await scroller.evaluate(el => el.scrollTop = 0)
  await page.waitForTimeout(750)
  expect(repeatedHistoryReads).toBe(0)
  await page.unroute(streamRoute)
  await page.reload()
  await expect(page.locator('.activity-message').filter({ hasText: 'Paged line 000' })).toBeAttached()
  await scroller.evaluate(el => el.scrollTop = 0)
  await page.waitForTimeout(750)
  expect(repeatedHistoryReads).toBe(0)
})

test('disk admission stays in the conversation title until startup is confirmed', async ({ page, workspace }) => {
  test.setTimeout(90000)
  await page.setViewportSize({ width: 390, height: 844 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Prepare the release. fixture:chat-hang' })
  await expect.poll(() => workspace.service.store.run(chat.id)?.status, { timeout: 30000 }).toBe('running')
  const reason = 'Waiting for capacity. No authorized node has a free execution slot and enough shared headroom. Titan needs 2.15 GB more disk space (staging reserve). The existing environment is preserved.'
  workspace.service.store.updateRun(chat.id, { accountWaitReason: reason })
  try {
    await page.goto(workspacePath(`${workspace.url}/chats/${chat.id}`))
    await authenticateWorkspace(page)
    const title = page.locator('.chat-header h1')
    await expect(title.getByText('Waiting for disk space')).toBeVisible()
    await expect(page.getByText(reason)).toHaveCount(0)
    const trigger = title.getByRole('button', { name: 'Waiting for disk space' })
    await trigger.click()
    const preview = page.getByRole('dialog', { name: 'Disk space' })
    await expect(preview.getByText('Titan', { exact: true })).toBeVisible()
    await expect(preview.getByText('2.15 GB more needed', { exact: true })).toBeVisible()
    const anchor = (await title.boundingBox())!
    const bounds = (await preview.boundingBox())!
    expect(Math.abs(bounds.x + bounds.width / 2 - (anchor.x + anchor.width / 2))).toBeLessThan(2)
    expect(bounds.y).toBeGreaterThanOrEqual(anchor.y + anchor.height)
    expect(bounds.y).toBeLessThan(anchor.y + anchor.height + 12)
    await trigger.click()
    await expect(preview).toBeHidden()
    await trigger.click()
    await expect(preview).toBeVisible()
    workspace.service.store.updateRun(chat.id, { accountWaitReason: null })
    await expect(title.getByText('Waiting for disk space')).toHaveCount(0, { timeout: 20000 })
    await expect(preview).toHaveCount(0)
    await expect(title).toBeVisible()
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  }
})
