import type { Page } from '@playwright/test'
import { randomUUID } from 'node:crypto'
import { sendMessageAndWaitForSuccess } from './chat-turn-setup'
import {
  signIn as authenticateWorkspace,
  expect,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { filList, showWholeFil } from './navigation'

async function expectSavedStream(page: Page, stream: string, savedAfter = 0) {
  await expect.poll(() => page.evaluate(({ stream, savedAfter }) => new Promise<boolean>((resolve) => {
    const open = indexedDB.open('cairn-history-v5')
    open.onsuccess = () => {
      const db = open.result
      const tx = db.transaction('entries')
      const request = tx.objectStore('entries').getAll()
      request.onsuccess = () => resolve(request.result.some(entry => entry.key.endsWith(stream) && entry.savedAt >= savedAfter))
      tx.oncomplete = () => db.close()
    }
  }), { stream, savedAfter })).toBe(true)
}

for (const change of ['start', 'stop'] as const) {
  test(`returning to a saved conversation keeps a ${change === 'start' ? 'running' : 'stopped'} conversation in the current Fil while reconnecting`, async ({ page, workspace }) => {
    test.setTimeout(90000)
    await useRelayForHttpMocks(page)
    await page.emulateMedia({ reducedMotion: 'reduce' })
    const first = await workspace.api('/api/chats', 'POST', {})
    const second = await workspace.api('/api/chats', 'POST', {})
    try {
      for (const [chat, text] of [[first, 'Saved navigation conversation'], [second, 'Current navigation conversation']] as const) {
        await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text })
        await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
      }

      if (change === 'stop') {
        await workspace.api(`/api/chats/${second.id}/messages`, 'POST', { id: randomUUID(), text: 'Keep working. fixture:chat-hang' })
        await expect.poll(() => workspace.service.chats.detail(second.id).execution?.status).toBe('running')
      }

      const firstDetail = await workspace.api(`/api/chats/${first.id}`)
      const secondDetail = await workspace.api(`/api/chats/${second.id}`)
      await page.setViewportSize({ width: 1440, height: 900 })
      await page.goto(workspacePath(`/chats/${firstDetail.slug}`))
      await authenticateWorkspace(page)
      await showWholeFil(page)
      await expect(page.locator('.activity-message').getByText('Saved navigation conversation', { exact: true }).first()).toBeVisible()
      await expectSavedStream(page, `/chats/${firstDetail.slug}/stream`)

      const fil = filList(page)
      await showWholeFil(page)
      const secondRow = fil.locator(`[data-fil-key="chat:${second.id}"]`)
      await secondRow.click()
      await expect(page).toHaveURL(workspacePath(`/chats/${secondDetail.slug}`))
      await expect(page.locator('.activity-message').getByText('Current navigation conversation', { exact: true }).first()).toBeVisible()
      if (change === 'start')
        await workspace.api(`/api/chats/${second.id}/messages`, 'POST', { id: randomUUID(), text: 'Keep working. fixture:chat-hang' })
      else
        await workspace.api(`/api/chats/${second.id}/stop`, 'POST')
      const currentSection = filList(page)
      await expect(currentSection.locator(`[data-fil-key="chat:${second.id}"]`)).toBeVisible()
      await expect(secondRow).toHaveCount(1)
      await expect(secondRow).toHaveAttribute('data-fil-kind', change === 'start' ? 'running' : 'paused')
      const order = await fil.locator('[data-fil-key]').evaluateAll(rows => rows.map(row => row.getAttribute('data-fil-key')))

      // A slow or disconnected target still restores its messages from disk, but must
      // not restore an old installation-wide list over the state just seen on screen.
      await page.route(`**/api/chats/${firstDetail.slug}/stream?**`, route => route.abort())
      await page.route(`**/api/chats/${firstDetail.slug}`, route => route.abort())
      await fil.locator(`[data-fil-key="chat:${first.id}"]`).click()
      await expect(page.locator('.activity-message').getByText('Saved navigation conversation', { exact: true }).first()).toBeVisible()
      await expect(currentSection.locator(`[data-fil-key="chat:${second.id}"]`)).toBeVisible()
      await expect(secondRow).toHaveAttribute('data-fil-kind', change === 'start' ? 'running' : 'paused')
      await expect(secondRow).toHaveCount(1)
      expect(await fil.locator('[data-fil-key]').evaluateAll(rows => rows.map(row => row.getAttribute('data-fil-key')))).toEqual(order)
      await page.screenshot({ path: test.info().outputPath(`navigation-${change}-after.png`), animations: 'disabled' })

      await page.unrouteAll({ behavior: 'wait' })
      await useRelayForHttpMocks(page)
      await page.reload()
      await showWholeFil(page)
      await expect(currentSection.locator(`[data-fil-key="chat:${second.id}"]`)).toBeVisible()
    }
    finally {
      for (const chat of [first, second])
        await workspace.api(`/api/chats/${chat.id}`, 'DELETE', { confirm: true })
    }
  })
}

for (const view of ['conversation', 'fil'] as const) {
  test(`reloading the saved ${view} offline restores the Fil`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const chat = await workspace.api('/api/chats', 'POST', {})
    try {
      await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Saved offline navigation conversation' })
      await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
      const detail = await workspace.api(`/api/chats/${chat.id}`)
      const path = view === 'conversation' ? `/chats/${detail.slug}` : '/'
      // The Fil saves only its list; a conversation saves its own history.
      const stream = view === 'conversation' ? `/chats/${detail.slug}/stream` : ':list'
      await page.setViewportSize({ width: 1440, height: 900 })
      await page.goto(workspacePath(path))
      await authenticateWorkspace(page)
      await showWholeFil(page)
      const row = page.locator(`.fil [data-fil-key="chat:${chat.id}"]`)
      await expect(row).toBeVisible()
      await expectSavedStream(page, stream)
      // The list is saved once, apart from the conversations.
      await expectSavedStream(page, ':list')

      await page.route('**/api/chats**', route => route.abort())
      await page.reload()
      await showWholeFil(page)
      await expect(row).toBeVisible()
      // Persist the restored reading position before another offline load.
      const savedAfter = await page.evaluate(() => {
        const now = Date.now()
        window.dispatchEvent(new PageTransitionEvent('pagehide'))
        return now
      })
      // The Fil has nothing new to save offline: its saved list stays as it was.
      if (view === 'conversation')
        await expectSavedStream(page, stream, savedAfter)
      await page.reload()
      await showWholeFil(page)
      await expect(row).toBeVisible()
      if (view === 'conversation')
        await expect(page.locator('.activity-message').getByText('Saved offline navigation conversation', { exact: true }).first()).toBeVisible()
    }
    finally {
      await workspace.api(`/api/chats/${chat.id}`, 'DELETE', { confirm: true })
    }
  })
}

test('returning from the Fil restores a saved conversation before its stream responds', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  let release!: () => void
  const pending = new Promise<void>(resolve => release = resolve)
  try {
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Saved across the Fil' })
    await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
    const detail = await workspace.api(`/api/chats/${chat.id}`)
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(workspacePath(`/chats/${detail.slug}`))
    await authenticateWorkspace(page)
    await showWholeFil(page)
    const message = page.locator('.activity-message').getByText('Saved across the Fil', { exact: true }).first()
    await expect(message).toBeVisible()
    await expectSavedStream(page, `/chats/${detail.slug}/stream`)

    await page.getByRole('link', { name: 'Fil', exact: true }).click()
    await expect(page).toHaveURL(workspacePath('/'))
    await page.route(`**/api/chats/${detail.slug}/stream?**`, async (route) => {
      await pending
      await route.continue()
    })
    await filList(page).locator(`[data-fil-key="chat:${chat.id}"]`).click()
    await expect(message).toBeVisible()
    await expect(page.getByText('Loading conversation…', { exact: true })).toHaveCount(0)
  }
  finally {
    release()
    await page.unrouteAll({ behavior: 'wait' })
    await workspace.api(`/api/chats/${chat.id}`, 'DELETE', { confirm: true })
  }
})

test('the Fil keeps receiving conversations after a missing deep link fails', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const missing = randomUUID()
  const failed = page.waitForResponse(response => response.url().endsWith(`/api/chats/${missing}`) && response.status() === 404)
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath(`/chats/${missing}`))
  await authenticateWorkspace(page)
  await failed

  const chat = await workspace.api('/api/chats', 'POST', {})
  try {
    await showWholeFil(page)
    await expect(filList(page).locator(`[data-fil-key="chat:${chat.id}"]`)).toBeVisible()
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}`, 'DELETE', { confirm: true })
  }
})

// Samples every animation frame while switching conversations: which conversation the
// URL selects, which one the reader shows, and whether the shell stays mounted.
async function recordFrames(page: Page) {
  await page.evaluate(() => {
    const w = window as any
    w.__frames = []
    document.querySelector('aside[aria-label="Sidebar"] .fil')!.setAttribute('data-probe', '1')
    document.querySelector('textarea')!.setAttribute('data-probe', '1')
    const sample = () => {
      const heading = document.querySelector('.chat-page h1:not(.sr-only)')
      w.__frames.push({
        path: location.pathname,
        loading: !!Array.from(document.querySelectorAll('[role="status"]')).some(e => e.textContent?.includes('Loading conversation')),
        filRemounted: !document.querySelector('aside[aria-label="Sidebar"] .fil[data-probe]'),
        composerRemounted: !document.querySelector('textarea[data-probe]'),
        filItems: document.querySelectorAll('aside[aria-label="Sidebar"] .fil [data-fil-key]').length,
        title: heading?.textContent?.trim() ?? '',
        messages: Array.from(document.querySelectorAll('.activity-message'), message => message.textContent ?? ''),
      })
      if (w.__frames.length < 120)
        requestAnimationFrame(sample)
    }

    requestAnimationFrame(sample)
  })
}

test('switching conversations never shows the previous one and reopens saved ones at once', async ({ page, workspace }) => {
  test.setTimeout(90000)
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${first.id}/messages`, 'POST', { id: randomUUID(), text: 'First conversation message' })
  await workspace.api(`/api/chats/${second.id}/messages`, 'POST', { id: randomUUID(), text: 'Second conversation message' })
  await expect.poll(() => workspace.service.chats.detail(first.id).execution?.status).toBe('succeeded')
  await expect.poll(() => workspace.service.chats.detail(second.id).execution?.status).toBe('succeeded')
  workspace.service.store.put('chats', { ...workspace.service.chats.detail(first.id), title: 'Alpha conversation' })
  workspace.service.store.put('chats', { ...workspace.service.chats.detail(second.id), title: 'Beta conversation' })
  await page.setViewportSize({ width: 1440, height: 900 })
  // Opened by identifier: the copy is saved where the Fil's slug link finds it.
  await page.goto(workspacePath(`/chats/${first.id}`))
  await authenticateWorkspace(page)
  await showWholeFil(page)
  await expect(page.locator('.activity-message').getByText('First conversation message', { exact: true }).first()).toBeVisible({ timeout: 30000 })
  const fil = filList(page)
  for (const chat of [first, second])
    await expect(fil.locator(`[data-fil-key="chat:${chat.id}"]`)).toBeVisible()
  const switches = [
    ['Beta conversation', 'Second conversation message', 'First conversation message', 'first visit'],
    ['Alpha conversation', 'First conversation message', 'Second conversation message', 'saved'],
    ['Beta conversation', 'Second conversation message', 'First conversation message', 'saved'],
  ] as const
  for (const [target, text, previous, visit] of switches) {
    await recordFrames(page)
    await fil.getByText(target, { exact: true }).first().click()
    await expect(page.locator('.activity-message').getByText(text, { exact: true }).first()).toBeVisible()
    await page.waitForFunction(() => (window as any).__frames.length >= 120)
    const frames: any[] = await page.evaluate(() => (window as any).__frames)
    const selected = frames.filter(f => f.path === new URL(page.url()).pathname)
    expect(selected.length).toBeGreaterThan(0)
    // Once the target is selected, the previous conversation never shows again, and the
    // header names the target from the Fil while it opens.
    expect(selected.filter(f => f.messages.some((message: string) => message.includes(previous)))).toEqual([])
    expect(selected.every(f => f.title === target)).toBe(true)
    // A conversation read earlier in the page shows in the first frame after the click.
    if (visit === 'saved') {
      expect(selected.filter(f => f.loading || !f.messages.length)).toEqual([])
    }

    expect(frames.some(f => f.filRemounted || f.composerRemounted)).toBe(false)
    expect(Math.min(...frames.map(f => f.filItems))).toBeGreaterThan(0)
  }
})

test('inline table headings stay below the floating conversation controls', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 390, height: 740 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Train timetable')
  const rows = Array.from({ length: 48 }, (_, index) => `| T${index} | 10:00 |`)
  const text = ['| Train | Departure |', '| --- | --- |', ...rows].join('\n')
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'trains', type: 'agent_message', text } })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)

  const feed = page.getByRole('region', { name: 'Activity output' })
  const corner = feed.getByRole('columnheader', { name: 'Train' })
  await expect(corner).toBeVisible()
  await feed.evaluate(el => el.scrollTop = 320)
  const controls = await page.locator('.chat-header').boundingBox()
  await expect.poll(async () => (await corner.boundingBox())!.y).toBeGreaterThanOrEqual(controls!.y + controls!.height - 1)
  await expect.poll(async () => (await corner.boundingBox())!.y).toBeLessThan(controls!.y + controls!.height + 30)
})

test('an edge swipe over a wide table only opens the drawer', async ({
  page,
  context,
  workspace,
  browserName,
}) => {
  test.skip(browserName !== 'chromium', 'Native touch input requires Chromium CDP')
  await page.setViewportSize({ width: 390, height: 740 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Train timetable')
  const rows = Array.from({ length: 48 }, (_, index) => `| T${index} | 10:00 | 12:00 | Paris | 36 | 21 € |`)
  const text = ['| Train | Departure | Arrival | Via | Seats | Price |', '|---|---|---|---|---|---|', ...rows].join('\n')
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'trains', type: 'agent_message', text } })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  const table = page.locator('.markdown-table')
  await expect(table).toBeVisible()
  const input = await context.newCDPSession(page)
  const swipe = async (x: number) => {
    const y = 360
    expect(await table.evaluate((el, point) => el.contains(document.elementFromPoint(point.x, point.y)), { x, y })).toBe(true)
    await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] })
    for (let distance = 20; distance <= 160; distance += 20)
      await input.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x - distance, y }] })
    await input.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
  }

  const drawer = page.getByRole('dialog', { name: 'Conversation panel' })
  await swipe(365)
  await expect(drawer).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(drawer).toHaveCount(0)
  await expect(table).toHaveJSProperty('scrollLeft', 0)
  await swipe(250)
  await expect.poll(() => table.evaluate(el => el.scrollLeft)).toBeGreaterThan(0)
  await expect(drawer).toHaveCount(0)
})

test('a slow conversation opens on a loader, then returns to the previous reading position at once', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, first.id, 'Keep this conversation saved')
  await sendMessageAndWaitForSuccess(workspace, second.id, 'Slow target conversation')

  for (let index = 0; index < 30; index++) {
    const text = `Reading paragraph ${index}. Keep the reading position while the next conversation loads.`
    workspace.service.store.event(first.id, 'item.completed', text, { item: { id: `reading-${index}`, type: 'agent_message', text } })
  }

  await page.clock.install()
  await page.goto(workspacePath(`/chats/${first.slug}`))
  await authenticateWorkspace(page)
  await showWholeFil(page)
  const previous = page.locator('.activity-message').getByText('Keep this conversation saved', { exact: true }).first()
  await expect(previous).toBeAttached()
  const scroller = page.getByRole('region', { name: 'Activity output' })
  await scroller.locator('[data-item-id]').last().press('Home')
  // Advance the app's timers between native scroll frames, as on a busy runner.
  // Once following pauses, measuring deferred rows must not interrupt Home.
  await page.waitForFunction(() => document.querySelector('button[aria-label="Latest messages"]'))
  await page.clock.fastForward(250)
  await expect(scroller).toHaveJSProperty('scrollTop', 0)
  await expect(previous).toBeInViewport()
  // Home can reach zero a frame before scrollend. Check that the pause
  // has settled before starting the independent 300px reading gesture.
  await expect(scroller.locator('.activity-conversation:not(.defer-layout)')).toBeAttached()
  await scroller.evaluate(element => element.scrollTop = 300)
  await expect.poll(() => scroller.evaluate(element => element.scrollTop)).toBe(300)
  const paragraph = scroller.getByText('Reading paragraph 0.')
  await expect(paragraph).toBeInViewport()
  const paragraphTop = () => paragraph.evaluate(element => element.getBoundingClientRect().top)
  const savedTop = await paragraphTop()

  let release!: () => void
  const gate = new Promise<void>(resolve => release = resolve)
  await page.route(`**/api/chats/${second.slug}**`, async (route) => {
    await gate
    await route.continue()
  })
  try {
    await page.locator(`[data-fil-key="chat:${second.id}"]`).click()
    await expect(page).toHaveURL(workspacePath(`/chats/${second.slug}`))
    // The previous conversation leaves at once; a centred loader takes its place.
    await expect(previous).toHaveCount(0)
    await expect(page.locator('.activity-message')).toHaveCount(0)
    const loader = page.getByRole('status').filter({ hasText: 'Loading conversation' })
    await expect(loader).toBeVisible()
    await expect(loader).toHaveCSS('opacity', '1')
    await expect(page.locator('.chat-page h1:not(.sr-only)')).toHaveText(workspace.service.chats.detail(second.id).title)
    // The composer keeps the opening conversation's shape: no agent or project to choose.
    await expect(page.getByRole('button', { name: /^Agent: / })).toHaveCount(0)
    await expect(page.getByRole('button', { name: /^Project: / })).toHaveCount(0)
    await page.screenshot({ path: test.info().outputPath('slow-navigation-pending.png'), animations: 'disabled' })
    release()
    await expect(page.locator('.activity-message').getByText('Slow target conversation', { exact: true }).first()).toBeVisible()
    await expect(loader).toHaveCount(0)
    await page.screenshot({ path: test.info().outputPath('slow-navigation-ready.png'), animations: 'disabled' })
  }
  finally {
    release()
    await page.unrouteAll({ behavior: 'ignoreErrors' })
  }

  // Going back shows the saved conversation where the reader left it, without a loader.
  await page.locator(`[data-fil-key="chat:${first.id}"]`).click()
  await expect(previous).toBeAttached()
  await expect(scroller).toHaveJSProperty('scrollTop', 300)
  await expect.poll(paragraphTop).toBe(savedTop)
  await expect(page.getByRole('status').filter({ hasText: 'Loading conversation' })).toHaveCount(0)

  // Scroll back up in the frame that re-enables deferred layout. The resize
  // observer can run before the browser delivers this second scroll event.
  const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
  await latest.evaluate((button) => {
    const feed = document.querySelector('.activity-scroll')!
    button.addEventListener('click', () => {
      feed.addEventListener('scroll', () => {
        feed.scrollTop -= 160
      }, { once: true })
    }, { capture: true, once: true })
  })
  await latest.click()
  const readingPositionError = () => scroller.evaluate(el => Math.abs(el.scrollHeight - el.clientHeight - el.scrollTop - 160))
  await expect.poll(readingPositionError).toBeLessThan(2)
  await expect(latest).toBeVisible()

  // Leave in the same task as the scroll, before its event reaches the feed.
  await latest.click()
  await expect(latest).toHaveCount(0)
  await scroller.evaluate((element, id) => {
    element.scrollTop -= 160
    document.querySelector<HTMLElement>(`[data-fil-key="chat:${id}"] [data-fil-control="open"]`)!.click()
  }, second.id)
  await expect(previous).toHaveCount(0)
  await page.locator(`[data-fil-key="chat:${first.id}"]`).click()
  await expect(previous).toBeAttached()
  await expect.poll(readingPositionError).toBeLessThan(2)

  // The same ordering must also save a return to the bottom.
  await scroller.evaluate((element, id) => {
    element.scrollTop = element.scrollHeight
    document.querySelector<HTMLElement>(`[data-fil-key="chat:${id}"] [data-fil-control="open"]`)!.click()
  }, second.id)
  await expect(previous).toHaveCount(0)
  await page.locator(`[data-fil-key="chat:${first.id}"]`).click()
  await expect(previous).toBeAttached()
  await expect.poll(() => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(2)
  await expect(latest).toHaveCount(0)
})

for (const movement of ['already at the end', 'scrolling back down', 'scrolling down as the queue shrinks'] as const) {
  test(`a growing reply stays in view when ${movement}`, async ({ page, workspace }) => {
    // About 150 short steps: no single one is slow, but together they take over
    // 30 seconds in WebKit on a slow runner.
    test.setTimeout(60000)
    const chat = await workspace.api('/api/chats', 'POST', {})
    try {
      await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Follow this reply. fixture:chat-hang' })
      await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('running')

      // The execution can be running before the fixture records the user message,
      // introduction and command. The growing reply must follow all three.
      await expect.poll(() => workspace.service.store.events(chat.id)
        .filter(event => event.type === 'item.completed')
        .map(event => event.payload?.item))
        .toContainEqual(expect.objectContaining({ type: 'command_execution' }))

      const stream = (text: string) => workspace.service.store.event(chat.id, 'item.updated', text, {
        item: { id: 'stream', type: 'agent_message', text },
      })
      stream(['## Results', '', '```text', '+-----+-----+\n'.repeat(40), '```', '', ''].join('\n'))
      await page.goto(workspacePath(`/chats/${chat.slug}`))
      await authenticateWorkspace(page)
      const scroller = page.getByRole('region', { name: 'Activity output' })
      const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
      const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
      await expect(scroller.locator('pre')).toBeAttached()
      await expect.poll(gap).toBeLessThan(2)

      if (movement === 'scrolling back down') {
        // Native anchoring moves the viewport with a growing heading.
        // Replacing the fence below it should not count that as a scroll.
        await scroller.evaluate(el => el.scrollTop -= 120)
        await expect(latest).toHaveCSS('opacity', '1')
        await scroller.evaluate((el) => {
          const heading = el.querySelector('h2')!
          const code = el.querySelector('pre')!
          const replacement = code.cloneNode(true) as HTMLElement
          heading.style.height = `${heading.offsetHeight + 180}px`
          replacement.style.height = `${code.offsetHeight + 200}px`
          code.replaceWith(replacement)
        })
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
        expect(await gap()).toBeGreaterThan(300)
        await latest.click()
        await expect(latest).toHaveCount(0)

        // A temporary shrink must not erase a manual return before the
        // scroll event has had a chance to resume following.
        await scroller.evaluate(el => el.scrollTop -= 120)
        await expect(latest).toHaveCSS('opacity', '1')
        await scroller.evaluate((el) => {
          const code = el.querySelector('pre')!
          el.scrollTop = el.scrollHeight
          code.style.height = `${code.offsetHeight - 200}px`
          code.style.height = `${code.offsetHeight + 400}px`
        })
        await expect(latest).toHaveCount(0)
        await expect.poll(gap).toBeLessThan(2)

        // The surviving heading can move with an earlier image while
        // streaming replaces the entire fenced block.
        await scroller.evaluate((el) => {
          const image = document.createElement('img')
          image.style.cssText = 'display:block;width:200px;height:200px'
          el.querySelector('h2')!.before(image)
        })
        await expect.poll(gap).toBeLessThan(2)
        await scroller.evaluate(el => el.scrollTop -= 120)
        await expect(latest).toHaveCSS('opacity', '1')
        // With layout between the two changes native anchoring can carry
        // scrollTop past the old end, even during an upward gesture.
        await scroller.evaluate((el) => {
          const code = el.querySelector('pre')!
          const next = code.cloneNode(true) as HTMLElement
          el.scrollTop -= 30
          el.querySelector<HTMLImageElement>('.markdown img')!.style.height = '410px'
          next.style.height = `${code.offsetHeight + 200}px`
          code.replaceWith(next)
        })
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
        expect(await gap()).toBeGreaterThan(140)
        await latest.click()
        await expect(latest).toHaveCount(0)
        await scroller.evaluate(el => el.scrollTop -= 120)
        await expect(latest).toHaveCSS('opacity', '1')
        for (const returning of [false, true]) {
          await scroller.evaluate((el, returning) => {
            const code = el.querySelector('pre')!
            const next = code.cloneNode(true) as HTMLElement
            next.style.height = `${code.getBoundingClientRect().height + 200}px`
            el.scrollTop = returning ? el.scrollHeight : el.scrollTop - 50
            el.querySelector<HTMLImageElement>('.markdown img')!.style.height = returning ? '610px' : '240px'
            code.replaceWith(next)
          }, returning)
          await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
          if (returning) {
            await expect(latest).toHaveCount(0)
            await expect.poll(gap).toBeLessThan(2)
          }
          else {
            expect(await gap()).toBeGreaterThan(110)
            await expect(latest).toBeVisible()
          }
        }
      }

      await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Please check again')
      await page.getByRole('button', { name: 'Send after this turn', exact: true }).click()
      await expect(page.getByTestId('queued-message')).toBeVisible()
      await expect.poll(gap).toBeLessThan(2)
      const table = ['| Check | Result |', '| --- | --- |', '| A | ✅ |\n| B | 🟠 |\n| C | ❌ |\n'.repeat(5)].join('\n')
      const paragraphs = movement === 'already at the end' ? 'A paragraph of streaming output.\n\n'.repeat(26) : ''
      stream(paragraphs ? `${table}\n{"passed":true}\n\n${paragraphs}` : table)
      await expect(scroller.getByRole('table')).toBeAttached()
      // The old scroll range survives until ResizeObserver measures the shorter
      // table. Wait for the actual content to meet the viewport before scrolling.
      await expect.poll(() => scroller.evaluate((el) => {
        const content = el.querySelector<HTMLElement>('.activity-conversation')!
        return Math.abs(content.offsetHeight - el.clientHeight - el.scrollTop)
      })).toBeLessThan(2)
      await expect.poll(gap).toBeLessThan(2)

      if (movement === 'already at the end') {
        // Growth above the reader can move scrollTop past the old end.
        // Keep the first visible paragraph stable while the rest changes.
        const firstParagraph = scroller.locator('.markdown p').filter({ hasText: 'A paragraph of streaming output.' }).first()
        // Native anchoring can increase scrollTop even for an upward
        // gesture or a short step down that stops well before the end.
        for (const delta of [-150, 40]) {
          await scroller.evaluate(el => el.scrollTop -= 200)
          await expect(latest).toHaveCSS('opacity', '1')
          await firstParagraph.evaluate((paragraph, delta) => {
            const feed = paragraph.closest('.activity-scroll')!
            feed.scrollTop += delta
            paragraph.style.height = `${paragraph.getBoundingClientRect().height + 480}px`
          }, delta)
          await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
          expect(await gap()).toBeGreaterThan(190 - delta)
          await latest.click()
          await expect(latest).toHaveCount(0)
        }

        // A return can move the first paragraph up while the middle of
        // the viewport moves down as a later block grows.
        await scroller.evaluate(el => el.scrollTop -= 120)
        await expect(latest).toHaveCSS('opacity', '1')
        await firstParagraph.evaluate((paragraph) => {
          const feed = paragraph.closest('.activity-scroll')!
          const viewport = feed.getBoundingClientRect()
          const later = [...paragraph.parentElement!.querySelectorAll('p')].find(p => p.getBoundingClientRect().top > viewport.top + 140)!
          feed.scrollTop = feed.scrollHeight
          later.style.height = `${later.getBoundingClientRect().height + 250}px`
        })
        await expect(latest).toHaveCount(0)
        await expect.poll(gap).toBeLessThan(2)

        for (const replaceTail of [false, true]) {
          await scroller.evaluate(el => el.scrollTop -= 200)
          await expect(latest).toHaveCSS('opacity', '1')
          await firstParagraph.evaluate((paragraph, replaceTail) => {
            const paragraphs = [...paragraph.parentElement!.querySelectorAll('p')]
            const viewport = paragraph.closest('.activity-scroll')!.getBoundingClientRect()
            const belowTop = paragraphs.filter(p => p.getBoundingClientRect().top > viewport.top)

            if (replaceTail) {
              for (const tail of belowTop.slice(1))
                tail.replaceWith(tail.cloneNode(true))
              const last = paragraph.parentElement!.querySelector<HTMLParagraphElement>('p:last-of-type')!
              last.style.height = `${last.getBoundingClientRect().height + 100}px`
            }
            else {
              const second = belowTop[1]!
              second.style.height = `${second.getBoundingClientRect().height + 100}px`
            }

            paragraph.style.height = `${paragraph.getBoundingClientRect().height + 220}px`
          }, replaceTail)
          await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
          expect(await gap()).toBeGreaterThan(290)
          await latest.click()
          await expect.poll(gap).toBeLessThan(2)
          await expect(latest).toHaveCount(0)
        }

        // Reaching the end can decrease scrollTop if an earlier paragraph
        // shrinks by exactly the amount the tail grows. No resize fires.
        for (const change of [40, 160]) {
          await scroller.evaluate(el => el.scrollTop -= 120)
          await expect(latest).toHaveCSS('opacity', '1')
          await firstParagraph.evaluate((paragraph, change) => {
            const feed = paragraph.closest('.activity-scroll')!
            const last = paragraph.parentElement!.querySelector<HTMLParagraphElement>('p:last-of-type')!
            const startHeight = paragraph.getBoundingClientRect().height
            const endHeight = last.getBoundingClientRect().height
            feed.scrollTop = feed.scrollHeight
            paragraph.style.height = `${startHeight - change}px`
            last.style.height = `${endHeight + change}px`
          }, change)
          await expect(latest).toHaveCount(0)
          await expect.poll(gap).toBeLessThan(2)
        }
      }
      else {
        // With a narrow table the center of the viewport can fall outside
        // the cells. A row above the reader grows without a downward gesture.
        await scroller.evaluate(el => el.scrollTop -= 120)
        await expect(latest).toHaveCSS('opacity', '1')

        // The previous gesture's scrollend can observe the next movement
        // before its scroll event. A partial return must count only once.
        await scroller.evaluate((el) => {
          el.addEventListener('scroll', () => {
            el.scrollTop += 85
          }, { once: true })
          el.scrollTop -= 80
        })
        await expect.poll(async () => Math.abs(await gap() - 115)).toBeLessThan(2)
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
        await scroller.locator('tbody tr').first().evaluate((row) => {
          row.style.height = `${row.getBoundingClientRect().height + 160}px`
        })
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
        expect(await gap()).toBeGreaterThan(110)
        await latest.click()
        await expect.poll(gap).toBeLessThan(2)
        await expect(latest).toHaveCount(0)

        if (movement === 'scrolling back down') {
          await scroller.hover()
          await page.mouse.wheel(0, -250)
        }
        else {
          // A short return can move the text less than the change in row height.
          await scroller.evaluate(el => el.scrollTop -= 90)
        }

        await expect(latest).toBeVisible()
      }

      // Force two layouts before the scroll event. The end moves either
      // because another chunk arrived or because the composer shrank.
      await scroller.evaluate((el, movement) => {
        const table = el.querySelector('table')!
        if (movement === 'scrolling back down')
          table.style.height = `${table.offsetHeight + 100}px`
        else
          document.querySelector<HTMLElement>('[data-testid="queued-message"]')!.style.display = 'none'
        el.scrollTop = el.scrollHeight
        table.style.height = `${table.offsetHeight + 200}px`
      }, movement)
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
      await expect.poll(gap).toBeLessThan(2)
      await expect(latest).toHaveCount(0)
    }
    finally {
      await workspace.api(`/api/chats/${chat.id}`, 'DELETE', { confirm: true })
    }
  })
}

test('a rewrite of the whole Markdown answer keeps a pause and honors a return', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Revised reply')
  const text = ['```text', 'First line\n'.repeat(30), '```', '', 'Paragraph.\n\n'.repeat(30)].join('\n')
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'rewrite', type: 'agent_message', text } })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  const scroller = page.getByRole('region', { name: 'Activity output' })
  const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
  const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
  await expect(scroller.locator('.markdown pre')).toBeAttached()
  await expect.poll(gap).toBeLessThan(2)
  await scroller.evaluate(el => el.scrollTop -= 120)
  await expect(latest).toHaveCSS('opacity', '1')

  for (const returning of [false, true]) {
    // When both ends change Markdown replaces the intervening blocks too.
    await scroller.evaluate((el, returning) => {
      const markdown = el.querySelector('.markdown')!
      const start = markdown.querySelector('pre')!
      const end = markdown.querySelector<HTMLParagraphElement>('p:last-of-type')!
      const next = markdown.cloneNode(true) as HTMLElement
      next.querySelector('pre')!.style.height = `${start.offsetHeight + (returning ? 240 : -160)}px`
      next.querySelector<HTMLParagraphElement>('p:last-of-type')!.style.height = `${end.offsetHeight + 240}px`
      if (returning)
        el.scrollTop = el.scrollHeight
      markdown.replaceChildren(...next.childNodes)
    }, returning)
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
    if (returning) {
      await expect.poll(gap).toBeLessThan(2)
      await expect(latest).toHaveCount(0)
    }
    else {
      expect(await gap()).toBeGreaterThan(110)
      await expect(latest).toBeVisible()
    }
  }
})

test('an image loading within a long paragraph preserves the visible lines', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Image above the reader')
  const text = 'Detail line.  \n'.repeat(60)
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'media', type: 'agent_message', text } })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  const scroller = page.getByRole('region', { name: 'Activity output' })
  const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
  const paragraph = scroller.locator('.markdown p').last()
  await paragraph.evaluate((p) => {
    const image = document.createElement('img')
    image.style.cssText = 'display:block;width:200px;height:28px'
    p.prepend(image)
  })
  const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
  await expect.poll(gap).toBeLessThan(2)
  await scroller.evaluate(el => el.scrollTop -= 120)
  await expect(latest).toHaveCSS('opacity', '1')
  await paragraph.locator('img').evaluate(image => image.style.height = '240px')
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(await gap()).toBeGreaterThan(110)
  await expect(latest).toBeVisible()
})

test('a failed video preview does not move a reader to the streamed tail', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Video above the reader')
  const text = `${'Earlier paragraph.\n\n'.repeat(30)}Clip\n\nDetails.\n\nFinal paragraph.`
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'preview', type: 'agent_message', text } })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  const scroller = page.getByRole('region', { name: 'Activity output' })
  const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
  const paragraph = scroller.getByText('Clip', { exact: true })
  await paragraph.evaluate((p) => {
    const video = document.createElement('video')
    video.style.cssText = 'display:block;width:300px;height:150px'
    p.prepend(video)
    const feed = p.closest('.activity-scroll')!
    const last = p.parentElement!.querySelector<HTMLParagraphElement>('p:last-of-type')!
    const afterClip = feed.scrollHeight - (p.getBoundingClientRect().top - feed.getBoundingClientRect().top + feed.scrollTop)
    last.style.height = `${last.offsetHeight + feed.clientHeight + 240 - afterClip}px`
  })
  const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
  await expect.poll(gap).toBeLessThan(2)
  await scroller.evaluate(el => el.scrollTop -= 160)
  await expect(latest).toHaveCSS('opacity', '1')
  await paragraph.evaluate((p) => {
    const last = p.parentElement!.querySelector<HTMLParagraphElement>('p:last-of-type')!
    const height = last.offsetHeight
    p.closest('.activity-scroll')!.scrollTop -= 30
    p.querySelector('video')!.remove()
    last.style.height = `${height + 300}px`
  })
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(await gap()).toBeGreaterThan(150)
  await expect(latest).toBeVisible()
})

for (const motion of ['partial return', 'full return', 'short step down', 'step up'] as const) {
  test(`a resizing preview preserves a ${motion}`, async ({ page, workspace }) => {
    const returning = motion === 'full return'
    const inside = motion === 'short step down' || motion === 'step up'
    const chat = await workspace.api('/api/chats', 'POST', {})
    workspace.service.chatRun(chat.id, 'Scroll past a preview')
    const text = 'Detail paragraph.\n\n'.repeat(50)
    workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'preview', type: 'agent_message', text } })
    await page.goto(workspacePath(`/chats/${chat.slug}`))
    await authenticateWorkspace(page)
    const scroller = page.getByRole('region', { name: 'Activity output' })
    const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
    await expect(scroller.locator('.markdown p').last()).toBeAttached()
    await scroller.evaluate((el, { returning, inside }) => {
      const blocks = el.querySelectorAll<HTMLParagraphElement>('.markdown p')
      const image = document.createElement('img')
      image.style.cssText = `display:block;width:200px;height:${inside ? 300 : returning ? 120 : 40}px`
      if (inside)
        el.style.maxHeight = '500px'
      const preview = blocks[inside ? 37 : 35]!
      preview.replaceChildren(image)
      const last = blocks[49]!
      const afterImage = el.scrollHeight - (preview.getBoundingClientRect().top - el.getBoundingClientRect().top + el.scrollTop)
      // Start 205px inside the tall preview or 40px above the shorter one.
      const distance = inside ? 455 : 210
      last.style.height = `${last.offsetHeight + el.clientHeight + distance - afterImage}px`
    }, { returning, inside })
    const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
    await expect.poll(gap).toBeLessThan(2)
    await scroller.evaluate(el => el.scrollTop -= 250)
    await expect(latest).toHaveCSS('opacity', '1')
    await scroller.evaluate((el, { returning, inside, motion }) => {
      const last = el.querySelectorAll<HTMLParagraphElement>('.markdown p')[49]!
      const height = last.offsetHeight
      const image = el.querySelector<HTMLImageElement>('.markdown img')!
      if (inside) {
        // The text after the preview shifts much farther than the reader.
        el.scrollTop += motion === 'step up' ? -20 : 20
        if (motion === 'step up')
          last.style.height = `${height + 300}px`
        else
          el.style.maxHeight = `${el.clientHeight - 100}px`
        image.style.height = '80px'
        image.dispatchEvent(new Event('load'))
        return
      }

      el.scrollTop += returning ? 250 : 120
      image.style.height = returning ? '20px' : '260px'
      if (returning)
        last.style.height = `${height + 130}px`
    }, { returning, inside, motion })
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
    if (returning) {
      await expect.poll(gap).toBeLessThan(2)
      await expect(latest).toHaveCount(0)
    }
    else {
      expect(await gap()).toBeGreaterThan(inside ? 105 : 110)
      await expect(latest).toBeVisible()
    }
  })
}

for (const motion of [
  'up',
  'up before reflow',
  'up to the old limit',
  'up by wheel',
  'up by keyboard',
  'paused as the queue clears',
  'up as the queue clears',
  'to the end by wheel',
  'to the end by wheel in a delayed frame',
  'to the end as the preview shrinks',
  'paused during late metadata',
  'to the end',
  'to the end before failure',
] as const) {
  test(`a composer resize with a changing preview (${motion})`, async ({ page, workspace }) => {
    const chat = await workspace.api('/api/chats', 'POST', {})
    workspace.service.chatRun(chat.id, 'Video and composer')
    const text = 'Detail paragraph.\n\n'.repeat(40)
    workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'media', type: 'agent_message', text } })
    await page.goto(workspacePath(`/chats/${chat.slug}`))
    await authenticateWorkspace(page)
    const scroller = page.getByRole('region', { name: 'Activity output' })
    const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
    const clearing = motion === 'paused as the queue clears' || motion === 'up as the queue clears'
    if (clearing)
      await scroller.evaluate(el => el.style.maxHeight = '350px')
    await scroller.locator('.markdown p').first().evaluate((p) => {
      const video = document.createElement('video')
      video.style.cssText = 'display:block;width:200px;height:150px'
      p.prepend(video)
    })
    const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
    await expect.poll(gap).toBeLessThan(2)
    await scroller.evaluate(el => el.scrollTop -= 120)
    await expect(latest).toHaveCSS('opacity', '1')
    if (clearing) {
      await scroller.evaluate((el, up) => {
        if (up)
          el.scrollTop -= 30
        el.querySelector('video')!.style.height = '290px'
        // Native anchoring moves scrollTop down before the queue clears.
        void el.scrollTop
        el.style.maxHeight = '450px'
      }, motion === 'up as the queue clears')
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
      expect(await gap()).toBeGreaterThan(15)
      await expect(latest).toBeVisible()
      return
    }

    const delayedWheel = motion === 'to the end by wheel in a delayed frame'
    if (delayedWheel || motion === 'to the end by wheel' || motion === 'to the end as the preview shrinks') {
      await scroller.hover()
      await scroller.evaluate((el, shrink) => {
        const video = el.querySelector('video')!
        const height = el.clientHeight
        const gap = el.scrollHeight - height - el.scrollTop
        el.addEventListener('scroll', function atEnd() {
          if (el.scrollHeight - height - el.scrollTop >= 2)
            return
          el.removeEventListener('scroll', atEnd, true)
          video.style.height = shrink ? '60px' : `${video.offsetHeight + gap}px`
          if (shrink)
            void el.scrollTop
          el.style.maxHeight = `${height - 80}px`
          video.dispatchEvent(new Event('loadedmetadata'))
        }, { capture: true })
      }, motion === 'to the end as the preview shrinks')
      if (delayedWheel) {
        // A busy renderer can deliver the whole wheel movement in one frame,
        // after timers have already run but before the next animation frame.
        await page.clock.pauseAt(Date.now())
        await scroller.dispatchEvent('wheel', { deltaY: 350 })
        await page.clock.fastForward(250)
        await scroller.evaluate(el => el.scrollTop = el.scrollHeight)
      }
      else {
        await page.mouse.wheel(0, 350)
      }

      await expect.poll(() => scroller.evaluate(el => el.style.maxHeight)).not.toBe('')
      if (delayedWheel)
        await page.clock.resume()
      await expect.poll(gap).toBeLessThan(2)
      await expect(latest).toHaveCount(0)
      return
    }

    if (motion === 'up by wheel' || motion === 'up by keyboard') {
      // The preview may already have grown by the time metadata is delivered.
      await scroller.focus()
      await scroller.hover()
      await scroller.evaluate((el) => {
        el.addEventListener('scroll', () => {
          const video = el.querySelector('video')!
          const height = el.clientHeight
          const gap = el.scrollHeight - height - el.scrollTop
          video.style.height = `${video.offsetHeight + gap}px`
          void el.scrollTop
          el.style.maxHeight = `${height - 110}px`
          video.dispatchEvent(new Event('loadedmetadata'))
        }, { capture: true, once: true })
      })
      if (motion === 'up by keyboard')
        await page.keyboard.press('ArrowUp')
      else
        await page.mouse.wheel(0, -30)
      await expect.poll(gap).toBeGreaterThan(220)
      await expect(latest).toHaveCSS('opacity', '1')
      expect(await gap()).toBeGreaterThan(220)
      return
    }

    await scroller.evaluate(async (el, motion) => {
      const video = el.querySelector('video')!
      const height = el.clientHeight
      if (motion === 'to the end before failure') {
        // The real error event reaches the reader before the failed preview
        // is removed. Simulate a return whose scroll event is still pending.
        await new Promise<void>((resolve) => {
          window.addEventListener('error', () => el.scrollTop = el.scrollHeight, { capture: true, once: true })
          video.addEventListener('error', () => {
            video.remove()
            void el.scrollTop
            el.style.maxHeight = `${height - 200}px`
            resolve()
          }, { once: true })
          video.src = 'data:video/mp4,invalid'
        })
        return
      }

      if (motion === 'paused during late metadata') {
        video.style.height = '270px'
        void el.scrollTop
        el.style.maxHeight = `${height - 110}px`
        video.dispatchEvent(new Event('loadedmetadata'))
        return
      }

      el.scrollTop = motion === 'to the end' ? el.scrollHeight : el.scrollTop - 30
      if (motion === 'up')
        video.remove()
      else
        video.style.height = motion === 'up to the old limit' ? '300px' : '360px'
      // The browser can anchor to text after the preview before the composer resizes.
      if (motion === 'up before reflow' || motion === 'up to the old limit') {
        video.dispatchEvent(new Event('loadedmetadata'))
        void el.scrollTop
      }

      el.style.maxHeight = `${height - 200}px`
    }, motion)
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
    if (motion.startsWith('to the end')) {
      await expect.poll(gap).toBeLessThan(2)
      await expect(latest).toHaveCount(0)
    }
    else {
      expect(await gap()).toBeGreaterThan(150)
      await expect(latest).toBeVisible()
    }
  })
}

test('a width change keeps a reader paused even if text above reflows', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Responsive reply')
  const text = 'Review the complete layout and include desktop and phone examples.\n\n'.repeat(7) + 'More details.\n\n'.repeat(24)
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'responsive', type: 'agent_message', text } })
  await page.setViewportSize({ width: 1500, height: 720 })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  const scroller = page.getByRole('region', { name: 'Activity output' })
  const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
  await expect(scroller.locator('.markdown p').last()).toBeAttached()
  const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
  await expect.poll(gap).toBeLessThan(2)
  await scroller.evaluate(el => el.scrollTop -= 120)
  await expect(latest).toHaveCSS('opacity', '1')
  await scroller.evaluate(el => el.style.width = '430px')
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(await gap()).toBeGreaterThan(60)
  await expect(latest).toBeVisible()

  await latest.click()
  await expect(latest).toHaveCount(0)
  await page.setViewportSize({ width: 1500, height: 720 })
  await scroller.evaluate((el) => {
    el.style.width = '500px'
    const last = el.querySelector<HTMLParagraphElement>('.markdown p:last-of-type')!
    last.style.aspectRatio = '2'
  })
  await expect.poll(gap).toBeLessThan(2)
  await scroller.evaluate(el => el.scrollTop -= 120)
  await expect(latest).toHaveCSS('opacity', '1')
  await scroller.evaluate((el) => {
    el.scrollTop -= 70
    el.style.width = '820px'
  })
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(await gap()).toBeGreaterThan(60)
  await expect(latest).toBeVisible()
})

test('a return just before an older page renders keeps following new output', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Return during pagination')
  workspace.service.store.seedEvents(chat.id, Array.from({ length: 310 }, (_, index) => {
    const text = `Pagination example ${index}.`
    return { type: 'item.completed', text, payload: { item: { id: `line-${index}`, type: 'agent_message', text } } }
  }))
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  const scroller = page.getByRole('region', { name: 'Activity output' })
  await expect(scroller.getByText('Pagination example 309.', { exact: true })).toBeAttached()
  await expect(scroller.getByText('Pagination example 0.', { exact: true })).toHaveCount(0)

  // Return in the response task so Vue prepends the page before the scroll event.
  await scroller.evaluate((el) => {
    const text = Response.prototype.text
    Response.prototype.text = async function () {
      const body = await text.call(this)
      if (this.url.includes('/history?')) {
        Response.prototype.text = text
        el.scrollTop = el.scrollHeight
      }

      return body
    }

    el.scrollTop = 100
  })
  await expect(scroller.getByText('Pagination example 0.', { exact: true })).toBeAttached()
  const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
  await expect.poll(gap).toBeLessThan(2)
  await scroller.locator('.activity-message').last().evaluate((last) => {
    last.style.height = `${last.getBoundingClientRect().height + 240}px`
  })
  await expect.poll(gap).toBeLessThan(2)
  await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toHaveCount(0)
})

for (const withOutcome of [false, true]) {
  test(`a folded plan preserves reading with ${withOutcome ? 'a new outcome' : 'a longer reply'}`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const chat = await workspace.api('/api/chats', 'POST', {})
    workspace.service.chatRun(chat.id, 'Plan and outcome')
    const items = Array.from({ length: 10 }, (_, index) => ({ text: `Plan step ${index}`, status: 'pending' }))
    workspace.service.store.event(chat.id, 'item.updated', '', { item: { id: 'plan', type: 'todo_list', items } })
    const text = 'Detail paragraph.\n\n'.repeat(withOutcome ? 40 : 16)
    workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'tail', type: 'agent_message', text } })

    // Deliver the plan completion and the reply change in one live update.
    await page.addInitScript((withOutcome) => {
      // A pageshow can reopen the stream with a cursor and no plan replay.
      // Keep the original batch but send the change to the active connection.
      let deliver: (event: MessageEvent) => boolean
      window.EventSource = class extends EventSource {
        constructor(url: string | URL, options?: EventSourceInit) {
          super(url, options)
          if (!/\/chats\/[^/]+\/stream\?/.test(this.url))
            return
          deliver = this.dispatchEvent.bind(this)
          this.addEventListener('batch', (event) => {
            const batch = JSON.parse(event.data)
            const plan = batch.events.find((entry: any) => entry.payload?.item?.type === 'todo_list')
            if (!plan || !batch.state?.execution)
              return
            window.addEventListener('finish-plan', () => {
              const id = Number(event.lastEventId) + 1
              plan.id = id
              for (const step of plan.payload.item.items)
                step.status = 'completed'
              batch.events = [plan]
              batch.reset = false
              if (withOutcome) {
                batch.entries = []
                batch.state.execution.outcome = {
                  status: 'blocked',
                  reason: 'Waiting for approval.\n\n'.repeat(10),
                  evidence: [],
                  reportedAt: Date.now(),
                  messageId: 'message',
                }
              }
              else {
                const reply = batch.entries.find((change: any) => change.entry?.content.kind === 'agentMessage')
                reply.entry.revision++
                reply.entry.content.text += '\n\nMore output.\n\n'.repeat(12)
                batch.entries = [reply]
              }

              deliver(new MessageEvent('batch', { lastEventId: String(id), data: JSON.stringify(batch) }))
            }, { once: true })
          }, { once: true })
        }
      }
    }, withOutcome)
    await page.goto(workspacePath(`/chats/${chat.slug}`))
    await authenticateWorkspace(page)
    const scroller = page.getByRole('region', { name: 'Activity output' })
    const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
    await expect(scroller.getByTestId('agent-plan')).toBeAttached()
    await expect(scroller.locator('.markdown p').last()).toBeAttached()
    const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
    await expect.poll(gap).toBeLessThan(2)
    await scroller.evaluate((el, withOutcome) => {
      const first = el.querySelector('.markdown p')!
      if (withOutcome) {
        el.scrollTop -= 120
      }
      else {
        // Put the first paragraph 20px above the readable edge, under the floating controls.
        const readableTop = el.getBoundingClientRect().top + Number.parseFloat(getComputedStyle(el).scrollPaddingTop)
        el.scrollTop += first.getBoundingClientRect().top - readableTop + 20
      }
    }, withOutcome)
    await expect(latest).toHaveCSS('opacity', '1')
    await scroller.evaluate((el) => {
      el.scrollTop -= 120
      window.dispatchEvent(new Event('finish-plan'))
    })
    if (withOutcome)
      await expect(scroller.getByRole('region', { name: 'Task outcome' })).toBeVisible()
    else
      await expect(scroller.getByText('More output.', { exact: true }).first()).toBeAttached()
    await expect(scroller.getByTestId('agent-plan')).toContainText('Plan complete')
    await expect(latest).toHaveCSS('opacity', '1')
    expect(await gap()).toBeGreaterThan(110)
  })
}

test('a changing plan preserves a paused reader and follows through a temporary shrink', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Follow this plan' })
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
  const items = Array.from({ length: 60 }, (_, index) => ({ text: `Plan step ${index}`, status: 'pending' }))
  workspace.service.store.event(chat.id, 'item.updated', '', {
    item: {
      id: 'plan',
      type: 'todo_list',
      explanation: 'Work in order.',
      items,
    },
  })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  const scroller = page.getByRole('region', { name: 'Activity output' })
  const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
  const plan = scroller.getByTestId('agent-plan')
  const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
  await expect(plan.getByTestId('plan-step')).toHaveCount(60)
  await expect.poll(gap).toBeLessThan(2)

  await scroller.evaluate(el => el.scrollTop -= 150)
  await expect(latest).toHaveCSS('opacity', '1')
  await plan.locator('p').evaluate((explanation) => {
    explanation.style.height = `${explanation.getBoundingClientRect().height + 200}px`
  })
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(await gap()).toBeGreaterThan(140)
  await latest.click()
  await expect(latest).toHaveCount(0)

  // A plan can shrink and force layout before the next chunk arrives.
  await plan.evaluate((card) => {
    card.querySelector('p')!.style.height = ''
    const step = card.querySelector('li:last-child') as HTMLElement
    step.style.height = `${step.offsetHeight + 300}px`
  })
  await expect.poll(gap).toBeLessThan(2)
  await expect(latest).toHaveCount(0)

  // A taller composer and shorter block can cancel out. A real scroll
  // up still moves away from the end even as the content gets shorter.
  await scroller.evaluate((el) => {
    const step = el.querySelector<HTMLElement>('[data-testid="agent-plan"] li:last-child')!
    const height = step.offsetHeight
    el.scrollTop -= 100
    el.style.maxHeight = `${el.clientHeight - 140}px`
    step.style.height = `${height - 140}px`
  })
  await expect(latest).toHaveCSS('opacity', '1')
  expect(await gap()).toBeGreaterThan(95)

  // The composer still takes 140px here. A 40px downward movement
  // reaches the actual end as the viewport regains those 140px.
  await latest.click()
  await expect(latest).toHaveCount(0)
  await scroller.evaluate(el => el.scrollTop -= 180)
  await expect(latest).toHaveCSS('opacity', '1')
  await scroller.evaluate((el) => {
    el.scrollTop += 40
    el.style.maxHeight = ''
  })
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  await expect.poll(gap).toBeLessThan(2)
  await scroller.evaluate((el) => {
    const step = el.querySelector<HTMLElement>('[data-testid="agent-plan"] li:last-child')!
    step.style.height = `${step.offsetHeight + 240}px`
  })
  await expect.poll(gap).toBeLessThan(2)
  await expect(latest).toHaveCount(0)

  // Pause across the boundary between the plan and the next reply.
  // When the steps fold, movement of that reply isn't reader progress.
  await scroller.evaluate((el) => {
    const reply = document.createElement('article')
    reply.style.height = `${el.clientHeight}px`
    el.querySelector('[data-testid="agent-plan"]')!.after(reply)
  })
  await expect.poll(gap).toBeLessThan(2)
  // The conversation ends above the floating composer, so the boundary sits higher.
  await scroller.evaluate(el => el.scrollTop -= 150 + (Number.parseFloat(getComputedStyle(el).getPropertyValue('--dock-overlap')) || 0))
  await expect(latest).toHaveCSS('opacity', '1')
  await plan.evaluate((card) => {
    const steps = card.querySelector(':scope > div') as HTMLElement
    const reply = card.nextElementSibling as HTMLElement
    const expanded = steps.offsetHeight
    const feed = card.closest('.activity-scroll')!
    feed.scrollTop -= 50
    steps.remove()
    reply.style.height = `${reply.offsetHeight + expanded + 100}px`
  })
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(await gap()).toBeGreaterThan(95)
  await expect(latest).toBeVisible()
})

test('following stays at the end when an older message shrinks as a reply arrives', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Follow this reply' })
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  const scroller = page.getByRole('region', { name: 'Activity output' })
  const messages = scroller.locator('.activity-message')
  await expect(messages.nth(1)).toBeAttached()
  // The composer docks once the conversation loads, but the feed keeps the
  // undocked composer's taller overlap until the dock's next resize report.
  // That report comes before paint, so readers never see it; a test can.
  // The docked composer can also still be settling into its compact size.
  await expect.poll(() => scroller.evaluate((el) => {
    const dock = document.querySelector<HTMLElement>('.chat-dock')
    return !!dock && !dock.getAnimations({ subtree: true }).some(animation => animation instanceof CSSTransition)
      && Number.parseFloat(getComputedStyle(el).getPropertyValue('--dock-overlap')) === dock.offsetHeight
  })).toBe(true)

  // The old reply briefly fits when the composer shrinks. Force that layout
  // before more text arrives, without waiting for the clamped scroll event.
  const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)
  await scroller.evaluate((el) => {
    const conversation = el.querySelector<HTMLElement>('.activity-conversation')!
    el.style.maxHeight = `${conversation.offsetHeight - 20}px`
  })
  await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeGreaterThan(10)
  await scroller.evaluate((el) => {
    el.style.maxHeight = ''
    const reply = el.querySelectorAll<HTMLElement>('.activity-message')[1]!
    reply.style.height = `${el.clientHeight + 200}px`
  })
  await expect.poll(gap).toBeLessThan(2)

  // Give the browser a visible reply to anchor below an off-screen message.
  await messages.evaluateAll((rows) => {
    rows[0]!.style.height = '1000px'
    rows[1]!.style.height = '500px'
  })
  await expect.poll(gap).toBeLessThan(2)
  // Let the browser select its scroll anchor before changing both ends at once.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))

  await messages.evaluateAll((rows) => {
    rows[0]!.style.height = '850px'
    const next = document.createElement('article')
    next.style.height = '200px'
    rows[1]!.after(next)
  })
  await expect.poll(gap).toBeLessThan(2)
})

test('an outdated saved conversation shows at once and says it is updating', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  for (const [chat, text] of [[first, 'Outdated conversation question'], [second, 'Another conversation']] as const) {
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text })
    await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
  }

  await page.goto(workspacePath(`/chats/${first.slug}`))
  await authenticateWorkspace(page)
  await showWholeFil(page)
  await expect(page.locator('.activity-message').getByText('Outdated conversation question', { exact: true }).first()).toBeVisible()
  await page.locator(`[data-fil-key="chat:${second.id}"]`).click()
  await expect(page.locator('.activity-message').getByText('Another conversation', { exact: true }).first()).toBeVisible()

  // The first conversation finishes another turn while the reader is elsewhere.
  await workspace.api(`/api/chats/${first.id}/messages`, 'POST', { id: randomUUID(), text: 'A later question' })
  await expect.poll(() => workspace.service.chats.detail(first.id).messages.some(message => message.text === 'A later question' && message.status === 'delivered')).toBe(true)
  await expect.poll(() => workspace.service.chats.detail(first.id).execution?.status).toBe('succeeded')
  // The Fil's list stream reports the finished turn the reader has not opened yet.
  const row = page.locator(`[data-fil-key="chat:${first.id}"][data-unread]`)
  await expect(row).toBeAttached()

  let release!: () => void
  const gate = new Promise<void>(resolve => release = resolve)
  const streams: string[] = []
  await page.route(`**/api/chats/${first.slug}/stream**`, async (route) => {
    streams.push(route.request().url())
    await gate
    await route.continue()
  })
  try {
    await row.click()
    // The Fil already shows the later turn: the saved copy shows at once, says it is
    // updating and resumes the stream from its cursor.
    await expect(page.locator('.activity-message').getByText('Outdated conversation question', { exact: true }).first()).toBeVisible()
    const updating = page.getByRole('status').filter({ hasText: 'Updating…' })
    await expect(updating).toBeVisible()
    await expect(page.getByRole('status').filter({ hasText: 'Loading conversation' })).toHaveCount(0)
    await expect(page.locator('.activity-message').getByText('A later question', { exact: true })).toHaveCount(0)
    await expect.poll(() => streams.length).toBeGreaterThan(0)
    expect(Number(new URL(streams[0]!).searchParams.get('after'))).toBeGreaterThan(0)
    expect(new URL(streams[0]!).searchParams.has('compact')).toBe(false)
    release()
    await expect(page.locator('.activity-message').getByText('A later question', { exact: true }).first()).toBeVisible()
    await expect(updating).toHaveCount(0)
  }
  finally {
    release()
    await page.unrouteAll({ behavior: 'ignoreErrors' })
  }
})

test('opening a failed conversation from another conversation keeps the Fil mounted and visible', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  const failed = await workspace.api('/api/chats', 'POST', {})
  workspace.service.store.put('chats', { id: failed.id, title: 'Navigation failure' })
  workspace.service.chatRun(failed.id, 'Navigation failure')
  workspace.service.store.updateRun(failed.id, { status: 'failed', error: 'Navigation fixture' })
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Navigation shell proof' })
  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await authenticateWorkspace(page)
  await showWholeFil(page)
  await expect(page.locator('.activity-message').getByText('Navigation shell proof', { exact: true }).first()).toBeVisible()
  const fil = page.locator('.fil')
  await fil.evaluate(element => element.setAttribute('data-navigation-probe', 'mounted'))
  await fil.getByRole('button', { name: 'Filter the Fil', exact: true }).click()
  await fil.getByRole('textbox', { name: 'Filter conversations' }).fill('Navigation')
  const width = (await fil.boundingBox())!.width
  await page.locator(`[data-fil-key="chat:${failed.id}"]`).getByRole('button', { name: /^Open/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${failed.slug}`))
  await expect(fil).toHaveAttribute('data-navigation-probe', 'mounted')
  await expect(fil.getByRole('textbox', { name: 'Filter conversations' })).toHaveValue('Navigation')
  expect((await fil.boundingBox())!.width).toBe(width)
  expect(await fil.evaluate((element) => {
    let opacity = 1
    for (let parent: Element | null = element; parent; parent = parent.parentElement)
      opacity *= Number(getComputedStyle(parent).opacity)
    return opacity
  })).toBe(1)
  await page.screenshot({ path: test.info().outputPath('mission-navigation-ready.png'), animations: 'disabled' })
  // The turn can finish while we are away, moving the row from Running to Unread.
  const conversation = page.locator(`[data-fil-key="chat:${chat.id}"]`)
  await expect(conversation).toHaveCount(1)
  const open = conversation.getByRole('button', { name: /^Open/ })
  await expect(open).toHaveAccessibleDescription(/\bFinished\b/)
  await open.click()
  await expect(page).toHaveURL(workspacePath(`/chats/${chat.slug}`))
  await expect(page.locator('.activity-message').getByText('Navigation shell proof', { exact: true }).first()).toBeVisible()
  await expect(fil).toHaveAttribute('data-navigation-probe', 'mounted')
  await expect(fil.getByRole('textbox', { name: 'Filter conversations' })).toHaveValue('Navigation')
})
