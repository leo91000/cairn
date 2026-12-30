import type { Locator, Page, TestInfo } from '@playwright/test'
import type { Workspace } from './fixtures'
import { randomUUID } from 'node:crypto'
import { renderedOutlineContrast } from '../fixtures/text-contrast'
import {
  signIn as authenticateWorkspace,
  expect,
  expectFollowing,
  expectSingleScroll,
  isolatedWorkspaceTest,
  test,
  unreadOf,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { filList, showWholeFil } from './navigation'
import { startConversation } from './schedule-fixture'

// An unopened successful turn and a failed conversation beside another result.
async function seed(workspace: Workspace) {
  await workspace.api('/api/chats')
  const agent = workspace.service.agent({ name: 'Writer' })
  const { chat: notes } = await startConversation(workspace, 'Weekly release notes', 'Summarize what shipped this week.', agent.id)
  const { chat: failedChat } = await startConversation(workspace, 'Nightly security audit', 'Audit dependencies. fixture:fail', agent.id)
  await expect.poll(() => workspace.service.chats.detail(notes.id).execution?.status, { timeout: 30000 }).toBe('succeeded')
  await expect.poll(() => workspace.service.chats.detail(failedChat.id).execution?.status, { timeout: 30000 }).toBe('failed')

  const chat = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Draft the changelog for 0.53.' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).status, { timeout: 30000 }).toBe('succeeded')
  return {
    chat,
    failedChat,
    notes,
  }
}

async function holdConversationStream(page: Page, slug: string) {
  const stream = `**/api/chats/${slug}/stream*`
  const started = Promise.withResolvers<void>()
  const held = Promise.withResolvers<void>()
  await page.route(stream, async (route) => {
    started.resolve()
    await held.promise
    await route.continue()
  })
  return { stream, started: started.promise, release: held.resolve }
}

async function capture(page: Page, testInfo: TestInfo, name: string) {
  await page.evaluate(() => document.fonts.ready)
  // Let cards finish entering before the capture.
  await page.waitForTimeout(600)
  await page.screenshot({ path: testInfo.outputPath(`${name}.png`) })
}

isolatedWorkspaceTest('Mark as read has a visible keyboard outline on an unread highlighted row', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 844 })
  const { notes } = await seed(workspace)
  await expect.poll(() => unreadOf(workspace, notes.id)).toBe(true)
  await useRelayForHttpMocks(page)
  await authenticateWorkspace(page, '/')

  const row = filList(page).locator(`[data-fil-key="chat:${notes.id}"]`)
  await expect(row).toHaveAttribute('data-unread', '')
  await row.getByRole('button', { name: 'Open “Weekly release notes”', exact: true }).press('Tab')
  await expect(row).toHaveClass(/\bbg-surface\b(?!\/)/)
  const read = row.getByRole('button', { name: 'Mark “Weekly release notes” as read', exact: true })
  await expect(read.and(page.locator(':focus-visible'))).toBeFocused()
  await expect(read).toHaveCSS('outline-style', 'solid')
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    await expect.poll(() => renderedOutlineContrast(read), { message: `Mark as read outline in ${colorScheme} mode` }).toBeGreaterThanOrEqual(3.5)
  }
})

isolatedWorkspaceTest('E on the Rules link never acknowledges a previously focused Fil row', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 800 })
  const { chat } = await seed(workspace)
  await useRelayForHttpMocks(page)
  await authenticateWorkspace(page, '/')
  const row = filList(page).locator(`[data-fil-key="chat:${chat.id}"]`)
  await expect(row).toHaveAttribute('data-unread', '')
  await row.getByRole('button', { name: /^Open “/ }).focus()

  const requests: string[] = []
  page.on('request', (request) => {
    if (request.method() === 'POST' && new URL(request.url()).pathname.endsWith('/api/reads'))
      requests.push(request.url())
  })
  const rules = page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Rules', exact: true })
  await rules.click()
  await expect(rules).toBeFocused()
  await expect(page.getByRole('heading', { name: 'Rules', exact: true })).toBeVisible()
  await page.keyboard.press('e')
  // The Fil left with its page: coming back shows whether the key reached it.
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Fil', exact: true }).click()
  await expect(row).toHaveAttribute('data-unread', '')
  expect(await unreadOf(workspace, chat.id)).toBe(true)
  expect(requests).toHaveLength(0)

  await row.getByRole('button', { name: /^More actions for “/ }).press('ArrowDown')
  await expect(page.getByRole('menuitem', { name: 'Mark as read', exact: true })).toBeFocused()
  await page.keyboard.press('e')
  await expect.poll(() => unreadOf(workspace, chat.id)).toBe(false)
  expect(requests).toHaveLength(1)
})

isolatedWorkspaceTest('E on workspace Search or blank sidebar space leaves an opening conversation unread', async ({ page, workspace }) => {
  await workspace.api('/api/chats')
  const { chat } = await startConversation(workspace, 'Unread while opening', 'Draft the release notes.')
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status, { timeout: 30000 }).toBe('succeeded')
  await page.setViewportSize({ width: 1440, height: 800 })
  await useRelayForHttpMocks(page)
  await authenticateWorkspace(page, '/')

  const { started, release } = await holdConversationStream(page, chat.slug)
  const readRequests: string[] = []
  page.on('request', (request) => {
    if (request.method() === 'POST' && new URL(request.url()).pathname.endsWith('/api/reads'))
      readRequests.push(request.url())
  })

  try {
    const row = filList(page).locator(`[data-fil-key="chat:${chat.id}"]`)
    await expect(row).toHaveAttribute('data-unread', '')
    await row.getByRole('button', { name: /^Open “/ }).click()
    await expect(page).toHaveURL(workspacePath(`/chats/${chat.slug}`))
    await started

    const search = page.getByRole('button', { name: 'Search workspace', exact: true })
    await search.focus()
    await expect(search).toBeFocused()
    await page.keyboard.press('e')
    await expect(row).toHaveAttribute('data-unread', '')
    expect(await unreadOf(workspace, chat.id)).toBe(true)
    expect(readRequests).toHaveLength(0)

    // The blank area between the sidebar's controls and its border focuses the body.
    await page.getByRole('complementary', { name: 'Sidebar', exact: true }).click({ position: { x: 268, y: 620 } })
    await expect(page.locator('body')).toBeFocused()
    await page.keyboard.press('e')
    await expect(row).toHaveAttribute('data-unread', '')
    expect(await unreadOf(workspace, chat.id)).toBe(true)
    expect(readRequests).toHaveLength(0)

    await page.getByRole('main').click({ position: { x: 20, y: 410 } })
    await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur())
    await expect(page.locator('body')).toBeFocused()
    await page.keyboard.press('e')
    await expect.poll(() => unreadOf(workspace, chat.id)).toBe(false)
    expect(readRequests).toHaveLength(1)
  }
  finally {
    release()
  }
})

isolatedWorkspaceTest('a live update keeps the focused Unread row visible in a short Fil', async ({ page, workspace }) => {
  test.setTimeout(90000)
  await workspace.api('/api/chats')
  const agent = workspace.service.agent({ name: 'Fil focus fixture' })
  const { chat } = await startConversation(workspace, 'Keep this result in view', 'Draft the release notes.', agent.id)
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status, { timeout: 30000 }).toBe('succeeded')
  await page.setViewportSize({ width: 720, height: 320 })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await authenticateWorkspace(page, '/')

  const unread = filList(page).getByRole('region', { name: 'Unread', exact: true })
  await expect(unread.locator('[data-fil-key]')).toHaveCount(1)
  const open = unread.locator(`[data-fil-key="chat:${chat.id}"]`).getByRole('button', { name: /^Open “/ })
  await open.focus()
  await expect(open).toBeFocused()
  await expect(open).toBeInViewport({ ratio: 1 })

  const attention: string[] = []
  for (let index = 1; index <= 8; index++) {
    const result = await startConversation(workspace, `Attention ${index}`, 'Check the release. fixture:fail', agent.id)
    attention.push(result.chat.id)
  }

  await expect.poll(() => attention.every(id => workspace.service.chats.detail(id).execution?.status === 'failed'), { timeout: 30000 }).toBe(true)
  await expect(filList(page).getByRole('region', { name: 'Needs you', exact: true }).locator('[data-fil-key]')).toHaveCount(8)
  await expect(open).toBeFocused()
  await expect.poll(() => open.evaluate((button) => {
    const row = button.getBoundingClientRect()
    const scroller = button.closest('[data-fil-scroller]')!
    const bounds = scroller.getBoundingClientRect()
    return row.top >= bounds.top && row.bottom <= bounds.bottom
  })).toBe(true)
})

test('Fil sections acknowledge results and errors on desktop and phone', async ({ page, workspace }, testInfo) => {
  test.setTimeout(150000)
  const { chat, notes } = await seed(workspace)
  await useRelayForHttpMocks(page)
  await page.emulateMedia({ colorScheme: 'dark' })
  await authenticateWorkspace(page, '/')
  const inbox = filList(page)
  const conversation = inbox.getByRole('region', { name: 'Unread', exact: true }).locator(`[data-fil-key="chat:${chat.id}"]`)
  await expect(conversation).toHaveAttribute('data-unread', '')
  await expect(conversation.getByRole('img', { name: 'Unread' })).toBeVisible()
  await expect(page.getByRole('tooltip')).toHaveCount(0)
  await expect(inbox.getByText('Nightly security audit', { exact: true })).toBeVisible()
  await expect(inbox.locator('[data-unread]')).toHaveCount(3)
  await expectSingleScroll(page)
  await capture(page, testInfo, 'compact-fil-desktop-dark')
  await page.emulateMedia({ colorScheme: 'light' })
  await capture(page, testInfo, 'compact-fil-desktop-light')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.getByRole('navigation', { name: 'Quick navigation' }).getByRole('link', { name: 'Fil', exact: true })).toHaveAttribute('aria-description', '1 needs you · 2 to read')
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
  await capture(page, testInfo, 'compact-fil-mobile')
  await page.setViewportSize({ width: 1440, height: 900 })

  const { stream, started, release } = await holdConversationStream(page, chat.slug)
  try {
    await conversation.getByRole('button', { name: /^Open “/ }).click()
    await started
    expect(await unreadOf(workspace, chat.id)).toBe(true)
    release()
    await expect.poll(() => unreadOf(workspace, chat.id)).toBe(false)
  }
  finally {
    release()
    await page.unroute(stream)
  }

  // Read, it leaves Unread for Recent, still listed while it is open.
  await expect(inbox.getByRole('region', { name: 'Recent', exact: true }).locator(`[data-fil-key="chat:${chat.id}"]`)).toHaveCount(1)
  await showWholeFil(page)
  const all = filList(page)
  await expect(all.locator(`[data-fil-key="chat:${chat.id}"]`)).not.toHaveAttribute('data-unread')
  await expect(all.locator(`[data-fil-key="chat:${chat.id}"]`)).toContainText('Finished')

  // A failed conversation is acknowledged on opening, without retrying or changing its status.
  const failed = all.locator('[data-fil-kind="failed"]').filter({ hasText: 'Nightly security audit' })
  await failed.getByRole('button', { name: /^Open “/ }).click()
  await expect(failed).not.toHaveAttribute('data-unread')
  await expect(failed).toHaveAttribute('data-fil-kind', 'failed')
  await page.getByRole('button', { name: 'Mark all as read', exact: true }).click()
  await expect.poll(() => unreadOf(workspace, notes.id)).toBe(false)
  await expect(all.locator(`[data-fil-key="chat:${notes.id}"]`)).toBeVisible()
  await expect(inbox.getByRole('region', { name: 'Unread', exact: true })).toHaveCount(0)
  await expect(inbox.locator('[data-unread]')).toHaveCount(0)
  await capture(page, testInfo, 'compact-fil-all-read')
})

for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
  test(`conversation read checks act directly at ${viewport.width}px`, async ({ page, workspace }) => {
    test.setTimeout(150000)
    const { chat } = await seed(workspace)
    await page.setViewportSize(viewport)
    await authenticateWorkspace(page, '/')
    const row = page.locator(`[data-fil-key="chat:${chat.id}"]`)
    await expect(row).toHaveAttribute('data-unread', '')
    const check = row.getByRole('button', { name: /^Mark “.*” as read$/ })
    await check.focus()
    await expect(check).toBeVisible()
    const location = page.url()
    await check.click()
    await expect.poll(() => unreadOf(workspace, chat.id)).toBe(false)
    await expect(row).toHaveCount(0)
    expect(page.url()).toBe(location)
    await expect(page.getByRole('menu')).toHaveCount(0)

    await showWholeFil(page)
    await expect(row).toBeVisible()
    await expect(row).not.toHaveAttribute('data-unread')
    await expect(row.getByRole('button', { name: /^Open “/ })).toBeVisible()
  })
}

test.describe('native touch search selection', () => {
  test.use({ hasTouch: true, isMobile: true })

  test('a touched search action survives live regrouping and touch cancellation', async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    await workspace.api('/api/chats')
    const finished = await workspace.api('/api/chats', 'POST', {})
    await workspace.api(`/api/chats/${finished.id}/messages`, 'POST', { id: randomUUID(), text: 'Native touch finished result' })
    await expect.poll(() => workspace.service.chats.detail(finished.id).execution?.status).toBe('succeeded')
    await authenticateWorkspace(page, '/chats')
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    await composer.fill('Keep the touch draft until selection')
    await showWholeFil(page)
    await page.getByRole('button', { name: 'Search workspace', exact: true }).click()
    const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
    await palette.getByRole('combobox', { name: 'Search', exact: true }).fill('Native touch')
    await page.setViewportSize({ width: 390, height: 844 })
    // This Chromium project can hold a real touch across the live update. A tap
    // also delivers compatibility mouse/click events after its pointerup.
    const touch = await page.context().newCDPSession(page)
    for (const cancel of [true, false]) {
      const title = `Native touch decoy ${cancel ? 'cancel' : 'choose'}`
      const decoy = await workspace.api('/api/chats', 'POST', {})
      await workspace.api(`/api/chats/${decoy.id}`, 'PUT', { title, revision: decoy.revision })
      const decoyOption = palette.getByRole('option', { name: new RegExp(`^${title}`) })
      await expect(decoyOption).toBeVisible()
      const filDecoy = page.getByRole('button', { name: `Open “${title}”`, exact: true, includeHidden: true })
      await expect(filDecoy).toHaveCount(1)
      const start = palette.getByRole('option', { name: /^Give “/ })
      const bounds = await start.boundingBox()
      expect(bounds).not.toBeNull()
      const point = { x: bounds!.x + bounds!.width / 2, y: bounds!.y + bounds!.height / 2 }
      await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [point] })
      await workspace.api(`/api/chats/${decoy.id}`, 'DELETE', {})
      await expect(filDecoy).toHaveCount(0)
      await touch.send('Input.dispatchTouchEvent', { type: cancel ? 'touchCancel' : 'touchEnd', touchPoints: [] })
      if (cancel) {
        await expect(palette).toBeVisible()
        await expect(composer).toHaveValue('Keep the touch draft until selection')
        await expect(decoyOption).toHaveCount(0)
      }
    }

    await expect(palette).toBeHidden()
    await expect(composer).toHaveValue('Native touch')
    await touch.detach()
  })
})

isolatedWorkspaceTest('filtered Mark read acknowledges only visible matching unread conversations', async ({ page, workspace }) => {
  test.setTimeout(120000)
  const { chat, notes } = await seed(workspace)
  await authenticateWorkspace(page, '/')
  const inbox = filList(page)
  const unreadSection = inbox.getByRole('region', { name: 'Unread', exact: true })
  await expect(unreadSection.locator(`[data-fil-key="chat:${chat.id}"]`)).toBeVisible()
  await expect(unreadSection.locator(`[data-fil-key="chat:${notes.id}"]`)).toBeVisible()

  await page.getByRole('button', { name: 'Filter the Fil', exact: true }).click()
  await page.getByLabel('Filter conversations', { exact: true }).fill('Weekly release notes')
  await expect(unreadSection.getByRole('button', { name: 'Unread 1', exact: true })).toBeVisible()
  await expect(unreadSection.locator(`[data-fil-key="chat:${chat.id}"]`)).toHaveCount(0)
  await unreadSection.getByRole('button', { name: 'Mark read', exact: true }).click()

  await expect.poll(() => unreadOf(workspace, notes.id)).toBe(false)
  expect(await unreadOf(workspace, chat.id)).toBe(true)
  await page.getByRole('button', { name: 'Close the filter', exact: true }).click()
  await expect(unreadSection.locator(`[data-fil-key="chat:${chat.id}"]`)).toBeVisible()

  // Activating Mark read from the keyboard when Unread empties moves focus to a surviving section toggle.
  const markRead = unreadSection.getByRole('button', { name: 'Mark read', exact: true })
  await markRead.focus()
  await expect(markRead).toBeFocused()
  await page.keyboard.press('Enter')
  await expect.poll(() => unreadOf(workspace, chat.id)).toBe(false)
  await expect(unreadSection).toHaveCount(0)
  await expect(inbox.locator('[data-fil-section] button[aria-expanded]:focus')).toHaveCount(1)

  // Deleting the only remaining expanded row with Recent collapsed moves focus to Recent's toggle instead of document.body.
  const needsRow = inbox.getByRole('region', { name: 'Needs you', exact: true }).locator('[data-fil-key]').first()
  const needsKey = await needsRow.getAttribute('data-fil-key')
  const needsChatId = needsKey!.replace(/^chat:/, '')
  const needsOpen = needsRow.getByRole('button', { name: /^Open “/ })
  await needsOpen.focus()
  await expect(needsOpen).toBeFocused()
  await workspace.api(`/api/chats/${needsChatId}`, 'DELETE', { confirm: true })
  await expect(inbox.getByRole('region', { name: 'Needs you', exact: true })).toHaveCount(0)
  await expect(inbox.getByRole('region', { name: 'Recent', exact: true }).getByRole('button', { name: /^Recent / })).toBeFocused()
})

isolatedWorkspaceTest('Fil section and header actions keep focus at the 640 px breakpoint', async ({ page, workspace }) => {
  await workspace.api('/api/chats')
  const agent = workspace.service.agent({ name: 'Fil action fixture' })
  const { chat: unreadChat } = await startConversation(workspace, 'Unread focus fixture', 'Summarize the release.', agent.id)
  await expect.poll(() => workspace.service.chats.detail(unreadChat.id).execution?.status, { timeout: 30000 }).toBe('succeeded')
  const { chat: working } = await startConversation(workspace, 'Working focus fixture', 'Follow the build. fixture:chat-hang', agent.id)
  await expect.poll(() => workspace.service.chats.detail(working.id).execution?.status, { timeout: 30000 }).toBe('running')
  await page.setViewportSize({ width: 641, height: 844 })
  await authenticateWorkspace(page, '/')

  const unread = filList(page).getByRole('region', { name: 'Unread', exact: true })
  const filter = page.getByRole('button', { name: 'Filter the Fil', exact: true })

  async function crossBreakpoint(control: Locator) {
    await expect(control).toBeVisible()
    await control.focus()
    await expect(control).toBeFocused()
    await page.setViewportSize({ width: 640, height: 844 })
    await expect(control).toBeFocused()
    await page.setViewportSize({ width: 641, height: 844 })
    await expect(control).toBeFocused()
  }

  await crossBreakpoint(unread.getByRole('button', { name: 'Mark read', exact: true }))
  await crossBreakpoint(unread.getByRole('button', { name: /^Unread / }))
  await crossBreakpoint(page.getByRole('button', { name: 'Mark all as read', exact: true }))
  await crossBreakpoint(page.getByTestId('fil-at-work'))
  await crossBreakpoint(filter)
  await filter.press('Enter')
  await crossBreakpoint(page.getByRole('textbox', { name: 'Filter conversations', exact: true }))
  await crossBreakpoint(page.getByRole('button', { name: 'Close the filter', exact: true }))
})

isolatedWorkspaceTest('E acknowledges the focused Fil row after Tab and stays disabled while reading on phones', async ({ page, workspace }) => {
  test.setTimeout(120000)
  const { chat, failedChat, notes } = await seed(workspace)
  for (let index = 0; index < 10; index++) {
    const extra = await workspace.api('/api/chats', 'POST', {})
    await workspace.api(`/api/chats/${extra.id}`, 'PUT', { title: `Extra recent ${index + 1}`, revision: extra.revision })
  }

  await authenticateWorkspace(page, '/')
  const inbox = filList(page)
  const unreadSection = inbox.getByRole('region', { name: 'Unread', exact: true })
  const firstRow = unreadSection.locator(`[data-fil-key="chat:${chat.id}"]`)
  const firstOpen = firstRow.getByRole('button', { name: /^Open “/ })
  const firstMore = firstRow.getByRole('button', { name: /^More actions for “/ })
  const secondOpen = unreadSection.locator(`[data-fil-key="chat:${notes.id}"]`).getByRole('button', { name: /^Open “/ })
  await expect(firstOpen).toBeVisible()
  await expect(secondOpen).toBeVisible()

  // Put the cursor on the second unread row, then Shift+Tab to the first row's More actions button
  // (which does not move the cursor) so E must resolve the focused row rather than the stale cursor.
  await secondOpen.focus()
  await expect(secondOpen).toBeFocused()
  await page.keyboard.press('Shift+Tab')
  await expect(firstMore).toBeFocused()
  await page.keyboard.press('e')
  await expect.poll(() => unreadOf(workspace, chat.id)).toBe(false)
  expect(await unreadOf(workspace, notes.id)).toBe(true)
  // Moving the focused row into collapsed Recent moves focus to Recent's toggle instead of document.body.
  await expect(inbox.getByRole('region', { name: 'Recent', exact: true }).getByRole('button', { name: /^Recent / })).toBeFocused()

  // Live updates that move a row between sections keep keyboard focus on its corresponding control.
  const notesUnreadMore = unreadSection.locator(`[data-fil-key="chat:${notes.id}"]`).getByRole('button', { name: /^More actions for “/ })
  await notesUnreadMore.focus()
  await expect(notesUnreadMore).toBeFocused()
  const notesWaitingMore = inbox.getByRole('region', { name: 'Waiting', exact: true }).locator(`[data-fil-key="chat:${notes.id}"]`).getByRole('button', { name: /^More actions for “/ })

  async function snoozeAndRestoreNotes() {
    // Each restore advances the reminder's readAt, even on an otherwise unchanged conversation.
    const observedNotes = (await workspace.api('/api/chats')).find((entry: { id: string }) => entry.id === notes.id)
    const until = Date.now() + 60000
    const snoozed = await workspace.api('/api/snoozes', 'POST', {
      chatId: notes.id,
      action: { kind: 'snooze', finishedAt: observedNotes.readAt ?? observedNotes.updatedAt, until },
    })
    expect(snoozed.snoozedUntil).toBe(until)
    await expect(notesWaitingMore).toBeFocused()
    await workspace.api('/api/snoozes', 'POST', { chatId: notes.id, action: { kind: 'restore' } })
    await expect(notesUnreadMore).toBeFocused()
  }

  await snoozeAndRestoreNotes()

  // Opening a row's More actions menu and letting another tab regroup that row keeps keyboard focus inside the Fil.
  await notesUnreadMore.click()
  await expect(page.getByRole('menuitem', { name: 'Mark as read', exact: true })).toBeFocused()
  await snoozeAndRestoreNotes()

  // Resizing across 640 px in either direction preserves focus on a Fil conversation row.
  const desktopNotesOpen = page.locator(`aside[aria-label="Sidebar"] [data-fil-key="chat:${notes.id}"]`).getByRole('button', { name: /^Open “/ })
  const phoneNotesOpen = page.locator(`aside[aria-label="Fil"] [data-fil-key="chat:${notes.id}"]`).getByRole('button', { name: /^Open “/ })
  await page.setViewportSize({ width: 680, height: 800 })
  await desktopNotesOpen.focus()
  await expect(desktopNotesOpen).toBeFocused()
  await page.setViewportSize({ width: 390, height: 800 })
  await expect(phoneNotesOpen).toBeFocused()
  await page.setViewportSize({ width: 680, height: 800 })
  await expect(desktopNotesOpen).toBeFocused()
  await page.setViewportSize({ width: 1280, height: 800 })

  // Crossing 640 px in either direction preserves focus and text selection so typing replaces the selection instead of triggering shortcuts.
  await page.getByRole('button', { name: 'Filter the Fil', exact: true }).click()
  const desktopFilter = page.getByRole('textbox', { name: 'Filter conversations', exact: true })
  await desktopFilter.fill('Weekly')
  await desktopFilter.evaluate((el: HTMLInputElement) => el.setSelectionRange(0, 4, 'backward'))
  await expect(desktopFilter).toBeFocused()
  await page.setViewportSize({ width: 390, height: 844 })
  const phoneFilter = page.getByRole('textbox', { name: 'Filter conversations', exact: true })
  await expect(phoneFilter).toBeFocused()
  expect(await phoneFilter.evaluate((el: HTMLInputElement) => ({
    start: el.selectionStart,
    end: el.selectionEnd,
    direction: el.selectionDirection,
  }))).toEqual({ start: 0, end: 4, direction: 'backward' })
  await page.keyboard.press('c')
  await expect(phoneFilter).toHaveValue('cly')
  await expect(page).toHaveURL(workspacePath('/'))
  await phoneFilter.evaluate((el: HTMLInputElement) => el.setSelectionRange(1, 3, 'forward'))
  await page.setViewportSize({ width: 1280, height: 800 })
  await expect(desktopFilter).toBeFocused()
  await page.keyboard.press('x')
  await expect(desktopFilter).toHaveValue('cx')
  await expect(page).toHaveURL(workspacePath('/'))
  await page.getByRole('button', { name: 'Close the filter', exact: true }).click()

  // Resizing from desktop to phone while reading a conversation restores the desktop Fil scroll position once returning to the Fil.
  await page.setViewportSize({ width: 920, height: 800 })
  await showWholeFil(page)
  const desktopScroller = page.locator('aside[aria-label="Sidebar"] .fil > div.overflow-y-auto')
  await expect.poll(() => desktopScroller.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true)
  await desktopScroller.evaluate((el) => {
    el.scrollTop = 180
    el.dispatchEvent(new Event('scroll'))
  })
  const scrolled = await desktopScroller.evaluate(el => el.scrollTop)
  expect(scrolled).toBeGreaterThanOrEqual(100)

  // Resizing across the 650 px height breakpoint switches scroll containers without resetting the Fil position.
  await page.setViewportSize({ width: 920, height: 600 })
  const landscapeScroller = page.locator('aside[aria-label="Sidebar"] [data-fil-scroller]')
  await expect.poll(() => landscapeScroller.evaluate(el => el.scrollTop)).toBeGreaterThanOrEqual(100)
  await page.setViewportSize({ width: 920, height: 800 })
  await expect.poll(() => desktopScroller.evaluate(el => el.scrollTop)).toBeGreaterThanOrEqual(100)

  // Open a conversation in-app on desktop, then cross the 640 px breakpoint while reading so the phone Fil mounts hidden.
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: /^New conversation/ }).click()
  await expect(page.getByRole('heading', { name: 'What are we building?' })).toBeVisible()
  await page.setViewportSize({ width: 390, height: 680 })

  // On phones, opening /chats hides the Fil and disables its keyboard shortcuts across every seeded unread row.
  await expect(page.locator(`aside[aria-label="Fil"] [data-fil-key="chat:${failedChat.id}"]`)).toHaveCount(1)
  await expect(page.locator(`aside[aria-label="Fil"] [data-fil-key="chat:${notes.id}"]`)).toHaveCount(1)
  expect(await unreadOf(workspace, failedChat.id)).toBe(true)
  expect(await unreadOf(workspace, notes.id)).toBe(true)
  await page.getByRole('heading', { name: 'What are we building?' }).click()
  await page.keyboard.press('j')
  await page.keyboard.press('e')
  await page.waitForTimeout(300)
  expect(await unreadOf(workspace, failedChat.id)).toBe(true)
  expect(await unreadOf(workspace, notes.id)).toBe(true)

  // Returning to the Fil on phone restores the scroll position saved before the resize.
  await page.getByRole('button', { name: 'Conversations', exact: true }).click()
  await page.getByRole('link', { name: 'Back to the Fil' }).click()
  const phoneScroller = page.locator('aside[aria-label="Fil"] .fil > div.overflow-y-auto')
  await expect(phoneScroller).toBeVisible()
  await expect.poll(() => phoneScroller.evaluate(el => el.scrollTop)).toBeGreaterThanOrEqual(40)

  // Resizing from desktop to phone closes an open desktop account menu so phone Fil shortcuts stay active.
  await page.setViewportSize({ width: 920, height: 800 })
  await page.getByRole('button', { name: /^Account: / }).click()
  await expect(page.getByRole('menu', { name: 'Account', exact: true })).toBeVisible()
  await page.setViewportSize({ width: 390, height: 680 })
  await expect(page.getByRole('heading', { name: 'Fil', exact: true, level: 1 })).toBeVisible()
  await expect(page.locator('[role="menu"][aria-label="Account"]:popover-open')).toHaveCount(0)
  await page.keyboard.press('/')
  await expect(page.getByRole('textbox', { name: 'Filter conversations', exact: true })).toBeFocused()
  await page.getByRole('button', { name: 'Close the filter', exact: true }).click()

  // Resizing across 640 px keeps an open Snooze conversation dialog and its custom deadline draft intact.
  await page.locator(`aside[aria-label="Fil"] [data-fil-key="chat:${notes.id}"]`).getByRole('button', { name: /^More actions for “/ }).click()
  await page.getByRole('menuitem', { name: 'Snooze until…', exact: true }).click()
  const snoozeDialog = page.getByRole('dialog', { name: 'Snooze conversation', exact: true })
  const snoozeInput = snoozeDialog.getByLabel('Until', { exact: true })
  await snoozeInput.fill('2099-05-01T10:30')
  await page.setViewportSize({ width: 680, height: 800 })
  await expect(snoozeDialog).toBeVisible()
  await expect(snoozeInput).toHaveValue('2099-05-01T10:30')
  await page.keyboard.press('Escape')
  await expect(snoozeDialog).toHaveCount(0)
  await expect(page.locator(`aside[aria-label="Sidebar"] [data-fil-key="chat:${notes.id}"]`).getByRole('button', { name: /^More actions for “/ })).toBeFocused()

  // The bottom conversation must scroll clear of the dock when its focus is restored on a short phone.
  const desktopBottomRow = page.locator('aside[aria-label="Sidebar"] [data-fil-key]').last()
  const bottomKey = await desktopBottomRow.getAttribute('data-fil-key')
  const desktopBottomOpen = desktopBottomRow.getByRole('button', { name: /^Open “/ })
  await desktopBottomOpen.focus()
  await expect(desktopBottomOpen).toBeFocused()
  await page.setViewportSize({ width: 320, height: 550 })
  await expect(phoneScroller).toBeVisible()
  const phoneBottomRow = page.locator(`aside[aria-label="Fil"] [data-fil-key="${bottomKey}"]`)
  await expect(phoneBottomRow.getByRole('button', { name: /^Open “/ })).toBeFocused()
  const dock = page.getByRole('navigation', { name: 'Quick navigation', exact: true })
  const dockBox = await dock.boundingBox()
  await expect.poll(async () => {
    const box = await phoneBottomRow.boundingBox()
    return box ? box.y + box.height : Infinity
  }).toBeLessThanOrEqual(dockBox!.y)
  const dockFootprint = 550 - dockBox!.y
  const scrollPaddingBottom = await phoneScroller.evaluate(el => Number.parseFloat(getComputedStyle(el).scrollPaddingBottom))
  expect(scrollPaddingBottom).toBeGreaterThanOrEqual(dockFootprint)
  await page.setViewportSize({ width: 680, height: 800 })

  // Widening back to desktop while another input (Find a rule) holds focus does not steal focus to an old Fil filter.
  await page.getByRole('button', { name: 'Filter the Fil', exact: true }).click()
  const sidebarFilter = page.getByRole('textbox', { name: 'Filter conversations', exact: true })
  await sidebarFilter.fill('Weekly')
  await expect(sidebarFilter).toBeFocused()
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Rules', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })).toBeAttached()
  await page.setViewportSize({ width: 390, height: 800 })
  const rulesSearch = page.getByRole('searchbox', { name: 'Find a rule', exact: true })
  await rulesSearch.focus()
  await page.keyboard.type('a')
  await page.setViewportSize({ width: 680, height: 800 })
  await page.keyboard.type('b')
  await expect(rulesSearch).toBeFocused()
  await expect(rulesSearch).toHaveValue('ab')
  await page.getByRole('link', { name: 'Fil', exact: true }).click()
  await expect(sidebarFilter).toHaveValue('Weekly')
  await page.getByRole('button', { name: 'Close the filter', exact: true }).click()

  await desktopBottomOpen.focus()
  await expect(desktopBottomOpen).toBeFocused()
  await page.setViewportSize({ width: 720, height: 320 })
  await expect(desktopBottomOpen).toBeFocused()
  await expect.poll(async () => {
    const box = await desktopBottomRow.boundingBox()
    return Boolean(box && box.y >= 0 && box.y + box.height <= 320)
  }).toBe(true)

  // In short landscape windows (720 x 320), scrolling the unified sidebar restores the Fil position after rotating back to phone.
  await expect.poll(() => landscapeScroller.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true)
  await landscapeScroller.evaluate((el) => {
    el.scrollTop = Math.min(420, el.scrollHeight - el.clientHeight)
    el.dispatchEvent(new Event('scroll'))
  })
  await page.setViewportSize({ width: 390, height: 680 })
  await expect(phoneScroller).toBeVisible()
  await expect.poll(() => phoneScroller.evaluate(el => el.scrollTop)).toBeGreaterThanOrEqual(40)

  // In short landscape windows (720 x 320), filtered Fil results remain reachable and clickable.
  await page.setViewportSize({ width: 720, height: 320 })
  await page.getByRole('button', { name: 'Filter the Fil', exact: true }).click()
  await page.getByRole('textbox', { name: 'Filter conversations', exact: true }).fill('Weekly')
  const filteredResult = page.locator(`aside[aria-label="Sidebar"] [data-fil-key="chat:${notes.id}"]`).getByRole('button', { name: /^Open “/ })
  await filteredResult.click()
  await expect(page.getByRole('heading', { name: 'Weekly release notes' })).toBeVisible()
})

isolatedWorkspaceTest('search opens an exact old passage without paging or marking new work read', async ({ page, workspace }, testInfo) => {
  test.setTimeout(90000)
  await workspace.api('/api/chats')
  const chat = await workspace.api('/api/chats', 'POST', {})
  const title = 'Migration notes'
  workspace.service.store.put('chats', { id: chat.id, title })
  workspace.service.chatRun(chat.id, title)
  const events = Array.from({ length: 420 }, (_, index) => {
    const text = index === 0
      ? 'First **migration** sans interruption. Then: Migration sans interruption.'
      : `Later item ${index}`
    return { type: 'item.completed', text, payload: { item: { id: `reply-${index}`, type: 'agent_message', text } } }
  })
  workspace.service.store.seedEvents(chat.id, events)
  await expect.poll(() => unreadOf(workspace, chat.id)).toBe(true)
  await useRelayForHttpMocks(page)
  await authenticateWorkspace(page, '/')
  const requests: string[] = []
  page.on('request', (request) => {
    if (/\/(?:history\?|reads$)/.test(request.url()))
      requests.push(request.url())
  })
  await page.getByRole('button', { name: 'Search and organize conversations', exact: true }).click()
  const organizer = page.getByRole('dialog', { name: 'Search and organize', exact: true })
  await organizer.getByRole('searchbox').fill('"migration sans interruption"')
  await organizer.getByLabel('Search in', { exact: true }).selectOption('agent')
  const hits = organizer.getByTestId('search-hit')
  await expect(hits).toHaveCount(2, { timeout: 20000 })
  await hits.nth(1).click()
  const reader = page.getByRole('dialog', { name: 'Read passage', exact: true })
  const mark = reader.getByTestId('search-passage').locator('mark')
  await expect(mark).toHaveText('Migration sans interruption')
  await expect(mark).toBeInViewport()
  await page.screenshot({ path: testInfo.outputPath('search-old-passage.png'), animations: 'disabled' })
  await reader.getByRole('button', { name: 'Previous match' }).click()
  await expect(mark).toHaveText('migration sans interruption')
  await reader.getByRole('button', { name: 'Back to results' }).click()
  await expect(hits).toHaveCount(2)
  expect(await unreadOf(workspace, chat.id)).toBe(true)
  expect(requests).toEqual([])
  await hits.first().click()
  await reader.getByRole('button', { name: 'Join latest' }).click()
  await expect(page.locator('.activity-message').filter({ hasText: 'Later item 419' })).toBeVisible()
  await expect.poll(() => unreadOf(workspace, chat.id)).toBe(false)

  // Join again with this conversation already open and paused in the middle.
  // No route change will remount the activity feed in this case.
  const scroller = page.getByRole('region', { name: 'Activity output' })
  await scroller.evaluate(el => el.scrollTop = Math.round(el.scrollHeight / 2))
  const latest = page.getByRole('button', { name: 'Latest messages', exact: true })
  await expect(latest).toBeVisible()
  await page.getByRole('button', { name: 'Search and organize conversations', exact: true }).click()
  await organizer.getByRole('searchbox').fill('"migration sans interruption"')
  await hits.first().click()
  await reader.getByRole('button', { name: 'Join latest' }).click()
  await expect(organizer).toHaveCount(0)
  await expect(latest).toHaveCount(0)
  await expectFollowing(page)
})

isolatedWorkspaceTest('personal groups filter the queue and bulk actions respect the selected conversations', async ({ page, workspace }, testInfo) => {
  test.setTimeout(90000)
  const { notes, failedChat, chat } = await seed(workspace)
  await useRelayForHttpMocks(page)
  await page.setViewportSize({ width: 390, height: 844 })
  await authenticateWorkspace(page, '/')
  await page.getByRole('button', { name: 'Search and organize conversations', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Search and organize', exact: true })
  await dialog.getByRole('button', { name: 'New group' }).click()
  await dialog.getByLabel('Group name').fill('Release')
  await dialog.getByRole('button', { name: 'Create group' }).click()
  const group = dialog.getByLabel('Filter by group', { exact: true })
  await expect(group.locator('option')).toHaveCount(2)
  await dialog.getByRole('checkbox', { name: /Weekly release notes/ }).check()
  await dialog.getByRole('checkbox', { name: /Nightly security audit/ }).check()
  const action = dialog.getByLabel('Selected action', { exact: true })
  await action.selectOption('add')
  await dialog.getByRole('button', { name: 'Apply to 2' }).click()
  await expect(dialog.getByText('Updated 2 conversations.')).toBeVisible()
  await group.selectOption({ label: 'Release' })
  await dialog.getByLabel('Queue', { exact: true }).selectOption('unread')
  await dialog.getByLabel('Sort conversations', { exact: true }).selectOption('title')
  await expect(dialog.getByRole('checkbox')).toHaveCount(2)
  await dialog.getByRole('button', { name: 'Select shown' }).click()
  await action.selectOption('attention')
  await page.screenshot({ path: testInfo.outputPath('search-queue-phone.png'), animations: 'disabled' })

  // Ordinary dismissal must not abandon the second reminder during a slow first write.
  const resume = Promise.withResolvers<void>()
  await page.route('**/api/snoozes', async (route) => {
    await resume.promise
    await route.continue()
  }, { times: 1 })
  try {
    const started = page.waitForRequest('**/api/snoozes')
    await dialog.getByRole('button', { name: 'Apply to 2' }).click()
    await started
    await page.keyboard.press('Control+k')
    await expect(page.getByRole('dialog', { name: 'Search and commands', exact: true })).toBeHidden()
    await page.keyboard.press('Escape')
    await expect(dialog).toBeVisible()
    await dialog.getByRole('button', { name: 'Close dialog' }).click()
    await expect(dialog).toBeVisible()
  }
  finally {
    resume.resolve()
  }

  await expect(dialog.getByText('Updated 2 conversations.')).toBeVisible()
  await dialog.getByLabel('Queue', { exact: true }).selectOption('snoozed')
  await expect(dialog.getByRole('checkbox')).toHaveCount(2)
  expect(await unreadOf(workspace, chat.id)).toBe(true)
  for (const id of [notes.id, failedChat.id])
    expect(await unreadOf(workspace, id)).toBe(false)
  await dialog.getByRole('button', { name: 'Select first' }).click()
  await action.selectOption('restore')
  const restoring = page.waitForRequest('**/api/snoozes')
  await dialog.getByRole('button', { name: 'Apply and advance' }).click()
  expect((await restoring).postDataJSON().action).toEqual({
    kind: 'restore',
    finishedAt: expect.any(Number),
    until: expect.any(Number),
    trigger: 'attention',
  })
  await expect(dialog.getByRole('checkbox', { name: /Weekly release notes/ })).toBeChecked()
  await expect(dialog.getByRole('checkbox')).toHaveCount(1)
  await expect.poll(() => unreadOf(workspace, failedChat.id)).toBe(true)
})

isolatedWorkspaceTest('creating and renaming a group count Unicode code points without splitting an emoji', async ({ page, workspace }) => {
  await seed(workspace)
  await authenticateWorkspace(page, '/')
  await page.getByRole('button', { name: 'Search and organize conversations', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Search and organize', exact: true })
  const filter = dialog.getByLabel('Filter by group', { exact: true })
  const input = dialog.getByLabel('Group name')
  for (const [action, submit, prefix] of [['New group', 'Create group', 'A'], ['Rename group', 'Save name', 'B']] as const) {
    await dialog.getByRole('button', { name: action }).click()
    const save = dialog.getByRole('button', { name: submit })
    const name = `${prefix.repeat(79)}🚀`
    await input.fill(`${name}X`)
    await expect(input).toHaveValue(`${name}X`)
    await expect(save).toBeDisabled()
    await input.fill(name)
    await save.click()
    await expect(filter.locator('option')).toHaveText(['All groups', name])
    await filter.selectOption({ label: name })
  }
})

isolatedWorkspaceTest('a new group draft survives membership changes and removal of the filtered group elsewhere', async ({ page, workspace }) => {
  await seed(workspace)
  const path = '/api/chats/organize'
  const { groups: [group] } = await workspace.api(path, 'POST', { action: { kind: 'create', name: 'Release' } })
  await authenticateWorkspace(page, '/')
  await page.getByRole('button', { name: 'Search and organize conversations', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Search and organize', exact: true })
  const filter = dialog.getByLabel('Filter by group', { exact: true })
  await expect(filter.locator('option')).toHaveCount(2)
  await dialog.getByRole('button', { name: 'New group' }).click()
  const draft = dialog.getByLabel('Group name')
  await draft.fill('Next launch')
  await dialog.getByRole('checkbox', { name: /Weekly release notes/ }).check()
  await dialog.getByLabel('Selected action', { exact: true }).selectOption('add')
  await dialog.getByRole('button', { name: 'Apply', exact: true }).click()
  await expect(dialog.getByText('Updated 1 conversation.')).toBeVisible()
  await expect(draft).toHaveValue('Next launch')
  await filter.selectOption({ label: 'Release' })
  await workspace.api(path, 'POST', { action: { kind: 'delete', groupId: group.id } })
  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  await expect(dialog.getByText(/This group no longer exists/)).toBeVisible()
  await expect(draft).toHaveValue('Next launch')
  await filter.selectOption('')
  await dialog.getByRole('button', { name: 'Create group' }).click()
  await expect(draft).toBeHidden()
  await expect(filter.locator('option')).toHaveText(['All groups', 'Next launch'])
})

isolatedWorkspaceTest('a withdrawn group stops pending reminders and releases the queue', async ({ page, workspace }) => {
  const { notes, failedChat } = await seed(workspace)
  const path = '/api/chats/organize'
  const { groups: [group] } = await workspace.api(path, 'POST', { action: { kind: 'create', name: 'Release' } })
  await workspace.api(path, 'POST', { action: { kind: 'add', groupId: group.id, chatIds: [notes.id, failedChat.id] } })
  await useRelayForHttpMocks(page)
  await authenticateWorkspace(page, '/')
  await page.getByRole('button', { name: 'Search and organize conversations', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Search and organize', exact: true })
  const filter = dialog.getByLabel('Filter by group', { exact: true })
  await filter.selectOption({ label: 'Release' })
  await expect(dialog.getByRole('checkbox')).toHaveCount(2)
  await dialog.getByRole('button', { name: 'Select shown' }).click()
  await dialog.getByLabel('Selected action', { exact: true }).selectOption('attention')

  const refresh = Promise.withResolvers<void>()
  const resume = Promise.withResolvers<void>()
  await page.route('**/api/chats/organize', async (route) => {
    await refresh.promise
    await route.continue()
  }, { times: 1 })
  await page.route('**/api/snoozes', async (route) => {
    await resume.promise
    await route.continue()
  }, { times: 1 })
  try {
    const listing = page.waitForRequest('**/api/chats/organize')
    await page.evaluate(() => window.dispatchEvent(new Event('focus')))
    await listing
    const started = page.waitForRequest('**/api/snoozes')
    await dialog.getByRole('button', { name: 'Apply to 2' }).click()
    await started
    await workspace.api(path, 'POST', { action: { kind: 'delete', groupId: group.id } })
    refresh.resolve()
    await expect(dialog.getByText(/This group no longer exists/)).toBeVisible()
    await expect(filter).toBeDisabled()
  }
  finally {
    refresh.resolve()
    resume.resolve()
  }

  await expect(dialog.getByText(/Updated 1 of 2/)).toBeVisible()
  await expect(filter).toBeEnabled()
  await expect(dialog.getByRole('checkbox')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
})
