import type { Page, TestInfo } from '@playwright/test'
import type { Workspace } from './fixtures'
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { join } from 'node:path'
import { renderedOutlineContrast, renderedTextContrast } from '../fixtures/text-contrast'
import {
  signIn as authenticateWorkspace,
  expect,
  expectSingleScroll,
  expectUncovered,
  headerStatus,
  isolatedWorkspaceTest,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { filList, showWholeFil, sidebar } from './navigation'
import { startConversation } from './schedule-fixture'

test('fixture reads a run while another process holds the SQLite writer', async ({ workspace }) => {
  const existing = workspace.service.store.runs()[0]
  expect(existing).toBeDefined()
  const script = `import sqlite3, sys
connection = sqlite3.connect(sys.argv[1], timeout=5)
connection.execute('BEGIN IMMEDIATE')
print('ready', flush=True)
sys.stdin.read()
connection.rollback()
`
  const holder = spawn('python3', ['-u', '-c', script, join(workspace.service.config.dataDir, 'manager.db')], { stdio: ['pipe', 'pipe', 'pipe'] })
  const closed = once(holder, 'close')
  try {
    const [ready] = await once(holder.stdout, 'data')
    expect(ready.toString()).toContain('ready')
    expect(workspace.service.store.run(existing.id)).toMatchObject({ id: existing.id })
  }
  finally {
    holder.stdin.end()
    await closed
  }
})

test('wide Run history column headers meet AA contrast in both themes', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/runs'))
  await authenticateWorkspace(page)
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const name of ['Task', 'Outcome', 'Started', 'Duration']) {
      const header = page.getByRole('columnheader', { name, exact: true })
      await expect(header).toBeVisible()
      await expect.poll(() => renderedTextContrast(header), { message: `${name} column in ${colorScheme} mode` }).toBeGreaterThanOrEqual(4.5)
    }
  }
})

test('Run history fits beside the sidebar at narrow desktop widths', async ({ page, workspace }) => {
  const runs = await workspace.api('/api/runs')
  const run = runs.find((value: { status: string }) => value.status === 'succeeded')
  expect(run).toBeDefined()

  for (const viewport of [{ width: 920, height: 900 }, { width: 720, height: 320 }]) {
    await page.setViewportSize(viewport)
    await page.goto(workspacePath('/runs'))
    await authenticateWorkspace(page)

    const details = page.getByRole('link', { name: `View ${run.taskName}`, exact: true })
      .and(page.locator(`a[href="${workspacePath(`/runs/${run.id}`)}"]`))
    await expect(details).toBeVisible()
    const row = page.getByRole('row').filter({ has: details })
    await expect(row.locator('[data-label="Outcome"]')).toBeVisible()

    await expect.poll(() => details.evaluate((link) => {
      const main = link.closest('main')!
      const tableWrap = link.closest('.table-wrap')!
      return {
        documentFits: document.documentElement.scrollWidth <= innerWidth + 1,
        mainFits: main.scrollWidth <= main.clientWidth + 1,
        tableFits: tableWrap.scrollWidth <= tableWrap.clientWidth + 1,
        detailsFit: link.getBoundingClientRect().right <= innerWidth,
      }
    })).toEqual({
      documentFits: true,
      mainFits: true,
      tableFits: true,
      detailsFit: true,
    })
  }
})

// A failed conversation needs the user while another conversation is working.
async function seed(workspace: Workspace) {
  await workspace.api('/api/chats')
  const agent = workspace.service.agent({ name: 'Ops' })
  const { chat: audit, run } = await startConversation(workspace, 'Nightly security audit', 'Audit dependencies. fixture:fail', agent.id)
  await expect.poll(() => workspace.service.store.run(run.id)?.status, { timeout: 30000 }).toBe('failed')
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Keep watching the build. fixture:chat-hang' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).run?.status, { timeout: 30000 }).toBe('running')
  return { chat, audit }
}

async function signIn(page: Page, unfold = true) {
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: 'Fil', exact: true }).first()).toBeVisible({ timeout: 30000 })
  if (unfold)
    await showWholeFil(page)
}

async function capture(page: Page, testInfo: TestInfo, name: string) {
  await page.evaluate(() => document.fonts.ready)
  await page.screenshot({ path: testInfo.outputPath(`${name}.png`) })
}

test('workspace keyboard navigation bypasses a long Fil', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.setViewportSize({ width: 1440, height: 900 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  const chats = Array.from({ length: 31 }, (_, index) => ({
    ...chat,
    id: randomUUID(),
    slug: null,
    title: `Running conversation ${index + 1}`,
    status: 'running',
    runId: randomUUID(),
  }))
  await page.route('**/api/chats/stream?**', route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
      events: [],
      state: {
        run: null,
        chat: null,
        chats,
        artifacts: [],
      },
      reset: true,
      more: false,
    })}\n\n`,
  }))
  await signIn(page)
  await expect(filList(page).getByRole('region', { name: 'Running', exact: true }).locator('[data-fil-key]')).toHaveCount(31)

  const skip = page.getByRole('link', { name: 'Skip to main content', exact: true })
  await page.keyboard.press('Tab')
  await expect(skip).toBeFocused()
  await expect(skip).toBeInViewport()
  await expectUncovered(skip)

  const navigation = page.getByRole('navigation', { name: 'Workspace navigation' })
  await navigation.getByRole('link', { name: 'Rules', exact: true }).press('Enter')
  const heading = page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })
  await expect(heading).toBeFocused()
  await expect(page.getByRole('button', { name: 'Schedule an agent', exact: true })).toBeEnabled()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Schedule an agent', exact: true })).toBeFocused()

  for (const key of ['j', 'k']) {
    await page.keyboard.press(key)
    await expect(page.getByRole('button', { name: 'Schedule an agent', exact: true })).toBeFocused()
  }

  await skip.press('Enter')
  await expect(page.getByRole('main')).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Schedule an agent', exact: true })).toBeFocused()

  await navigation.getByRole('link', { name: 'Runs', exact: true }).press('Enter')
  await expect(page.getByRole('heading', { name: 'Run history', exact: true, level: 1 })).toBeFocused()
  const create = navigation.getByRole('link', { name: 'New conversation', exact: true })
  const composer = page.locator('.chat-composer textarea')
  await create.press('Enter')
  await expect(composer).toBeFocused()
  await create.press('Enter')
  await expect(composer).toBeFocused()
})

test('the Fil search toggle closes an empty focused search', async ({ page }) => {
  await signIn(page, false)
  const toggle = page.getByRole('button', { name: 'Filter the Fil', exact: true })
  const input = page.getByRole('textbox', { name: 'Filter conversations' })
  await toggle.click()
  await expect(input).toBeFocused()
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  await toggle.click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await expect(input).not.toBeFocused()
})

isolatedWorkspaceTest('a focused desktop Fil row hands off to the conversation and back at the phone breakpoint', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  const title = 'Running conversation opened at the desktop breakpoint'
  const { run } = await startConversation(workspace, title, 'Wait. fixture:chat-hang')
  await expect.poll(() => workspace.service.store.run(run.id)?.status).toBe('running')
  await signIn(page)
  const name = `Open “${title}”`
  const row = sidebar(page).getByRole('button', { name, exact: true })
  await row.press('Enter')
  await expect(row).toHaveAttribute('aria-current', 'page')
  await expect(row).toBeFocused()
  const conversationUrl = page.url()

  await page.setViewportSize({ width: 640, height: 844 })
  await expect(page.getByRole('link', { name: 'Back to the Fil' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(workspacePath('/'))
  const phoneRow = page.getByRole('complementary', { name: 'Fil', exact: true })
    .getByRole('button', { name, exact: true })
  await expect(phoneRow).toBeFocused()
  await expect(phoneRow).toBeInViewport({ ratio: 1 })

  await page.setViewportSize({ width: 641, height: 844 })
  await row.press('Enter')
  await expect(page).toHaveURL(conversationUrl)
  await page.setViewportSize({ width: 640, height: 844 })
  await expect(page.getByRole('link', { name: 'Back to the Fil' })).toBeFocused()
  await page.goBack()
  await expect(phoneRow).toBeFocused()

  await page.goto(conversationUrl)
  await page.getByRole('link', { name: 'Back to the Fil' }).press('Enter')
  await expect(phoneRow).toBeFocused()
})

isolatedWorkspaceTest('phone Fil hands keyboard focus to a running conversation and restores it on return', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const title = 'Running conversation opened from the phone Fil'
  const { run } = await startConversation(workspace, title, 'Wait. fixture:chat-hang')
  await expect.poll(() => workspace.service.store.run(run.id)?.status).toBe('running')
  await signIn(page)

  const running = filList(page).getByRole('region', { name: 'Running', exact: true })
  const row = running.getByRole('button', { name: `Open “${title}”`, exact: true })
  const back = page.getByRole('link', { name: 'Back to the Fil', exact: true })
  await row.press('Enter')
  await expect(back).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(workspacePath('/'))
  await expect(row).toBeFocused()
  await expect(row).toBeInViewport({ ratio: 1 })

  await page.keyboard.press('Space')
  await expect(back).toBeFocused()
  await page.goBack()
  await expect(page).toHaveURL(workspacePath('/'))
  await expect(row).toBeFocused()
  await expect(row).toBeInViewport({ ratio: 1 })
})

isolatedWorkspaceTest('phone Fil returns keyboard focus to the collapsed section a conversation moved into', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const title = 'Running conversation that moves to Recent'
  const { run } = await startConversation(workspace, title, 'Wait. fixture:chat-hang')
  await expect.poll(() => workspace.service.store.run(run.id)?.status).toBe('running')
  await signIn(page, false)

  const running = filList(page).getByRole('region', { name: 'Running', exact: true })
  await expect(running.getByRole('button', { name: 'Running 1', exact: true })).toBeVisible()
  await running.getByRole('button', { name: `Open “${title}”`, exact: true }).press('Enter')
  const back = page.getByRole('link', { name: 'Back to the Fil', exact: true })
  await expect(back).toBeFocused()

  const stop = page.getByRole('button', { name: 'Stop response', exact: true })
  await stop.press('Enter')
  await expect(stop).toBeHidden()
  await back.press('Enter')

  await expect(page).toHaveURL(workspacePath('/'))
  await expect(running).toBeHidden()
  const recent = filList(page).getByRole('button', { name: /^Recent \d+$/ })
  await expect(recent).toHaveAttribute('aria-expanded', 'false')
  await expect(recent).toBeFocused()
  await expect(recent).toBeInViewport({ ratio: 1 })
})

test('Back to the Fil hands focus to the open desktop row when widening from 640px to 641px', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 844 })
  await signIn(page)
  const row = filList(page).getByRole('button', { name: 'Open “fixture:hang”', exact: true })
  await row.click()
  const back = page.getByRole('link', { name: 'Back to the Fil', exact: true })
  await back.focus()
  await expect(back).toBeFocused()

  await page.setViewportSize({ width: 641, height: 844 })
  const desktopRow = sidebar(page).getByRole('button', { name: 'Open “fixture:hang”', exact: true })
  await expect(desktopRow).toHaveAttribute('aria-current', 'page')
  await expect(desktopRow).toBeFocused()
  await expect(desktopRow).toBeInViewport({ ratio: 1 })
})

test('closing Search restores the focused Fil control across the phone breakpoint', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await signIn(page)
  const palette = page.getByRole('dialog', { name: 'Search and commands' })
  const row = filList(page).getByRole('button', { name: /^Open “/ }).first()
  const section = filList(page).locator('button[aria-expanded]').first()
  const filter = page.getByRole('textbox', { name: 'Filter conversations' })

  for (const control of [row, section, filter]) {
    if (control === filter)
      await page.getByRole('button', { name: 'Filter the Fil', exact: true }).click()
    await control.focus()
    await page.keyboard.press('Control+k')
    await expect(palette).toBeVisible()
    await page.setViewportSize({ width: 640, height: 844 })
    await expect(page.getByRole('heading', { name: 'Fil', exact: true })).toBeVisible()
    await page.keyboard.press('Escape')
    await expect(palette).toBeHidden()
    await expect(control).toBeFocused()
    await page.setViewportSize({ width: 641, height: 844 })
    await expect(control).toBeFocused()
  }
})

test('Enter in the sidebar footer leaves Rules open after a Fil keyboard selection', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 844 })
  await signIn(page)
  await page.keyboard.press('j')
  await expect(filList(page).locator('[data-fil-control="open"]:focus')).toHaveCount(1)

  await sidebar(page).getByRole('link', { name: 'Rules', exact: true }).click()
  await expect(page).toHaveURL(/\/rules$/)
  await sidebar(page).locator('footer').click({ position: { x: 2, y: 2 } })
  await expect(page.locator('body')).toBeFocused()

  const consumed = await page.evaluateHandle(() => {
    const result = { defaultPrevented: null as boolean | null }
    window.addEventListener('keydown', event => result.defaultPrevented = event.defaultPrevented, { once: true })
    return result
  })
  await page.keyboard.press('Enter')
  expect(await consumed.jsonValue()).toEqual({ defaultPrevented: false })
  await expect(page).toHaveURL(/\/rules$/)
})

test('an open Account menu returns focus to the visible Account trigger across the phone breakpoint', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await signIn(page)
  const desktop = sidebar(page).getByRole('button', { name: /^Account:/ })
  const phone = page.getByRole('button', { name: 'Account', exact: true })
  const settings = page.getByRole('menuitem', { name: 'Account settings', exact: true })

  await desktop.press('Enter')
  await expect(settings).toBeFocused()
  await page.setViewportSize({ width: 640, height: 844 })
  await expect(settings).toBeHidden()
  await expect(phone).toBeFocused()

  await phone.press('Enter')
  await expect(settings).toBeFocused()
  await page.setViewportSize({ width: 641, height: 844 })
  await expect(settings).toBeHidden()
  await expect(desktop).toBeFocused()
})

test('desktop Account menu items have an inset keyboard focus ring with 3:1 contrast in both themes', async ({ page }) => {
  await page.setViewportSize({ width: 1100, height: 844 })
  await signIn(page, false)
  const account = sidebar(page).getByRole('button', { name: /^Account(?::|$)/ })
  const menu = page.getByRole('menu', { name: 'Account', exact: true })
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    await account.focus()
    for (const name of ['Account settings', 'Keyboard shortcuts', 'Sign out']) {
      await page.keyboard.press('ArrowDown')
      const item = menu.getByRole('menuitem', { name, exact: true })
      await expect(item).toBeFocused()
      await expect(item).toHaveCSS('outline-style', 'solid')
      await expect(item).toHaveCSS('outline-width', '2px')
      await expect(item).toHaveCSS('outline-offset', '-2px')
      await expect.poll(() => renderedOutlineContrast(item), { message: `${name} focus ring in ${colorScheme} mode` }).toBeGreaterThanOrEqual(3)
    }

    await page.keyboard.press('Escape')
    await expect(menu).toBeHidden()
  }
})

test('dismissing workspace search opened from Account settings returns focus to Account', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await signIn(page)
  const account = sidebar(page).getByRole('button', { name: /^Account:/ })
  const settings = page.getByRole('menuitem', { name: 'Account settings', exact: true })
  const search = page.getByRole('dialog', { name: 'Search and commands' })

  await account.press('Enter')
  await expect(settings).toBeFocused()
  await page.keyboard.press('Control+k')
  await expect(search.getByRole('combobox')).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(search).toBeHidden()
  await expect(settings).toBeHidden()
  await expect(account).toBeFocused()

  await account.press('Enter')
  await expect(settings).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('heading', { name: 'Account', exact: true })).toBeFocused()
  await expect(page).toHaveURL(/\/settings\/account$/)
})

test('dismissing workspace search opened from a Fil menu returns focus to its trigger', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await signIn(page)
  const trigger = filList(page).getByRole('button', { name: /^More actions for/ }).first()
  await trigger.press('Enter')
  const item = page.getByRole('menuitem').first()
  await expect(item).toBeFocused()

  await page.keyboard.press('Control+k')
  const search = page.getByRole('dialog', { name: 'Search and commands' })
  await expect(search.getByRole('combobox')).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(search).toBeHidden()
  await expect(item).toBeHidden()
  await expect(trigger).toBeFocused()
})

test.describe('hover previews', () => {
  test.use({ hasTouch: false })

  async function seedUnreadPreviews(page: Page, workspace: Workspace, withPreview: (index: number) => boolean, viewport = { width: 320, height: 600 }) {
    await page.setViewportSize(viewport)
    await page.emulateMedia({ reducedMotion: 'reduce' })
    await useRelayForHttpMocks(page)
    const seed = await workspace.api('/api/chats', 'POST', {})
    const now = Date.now()
    const chats = Array.from({ length: 14 }, (_, index) => ({
      ...seed,
      id: randomUUID(),
      title: `Preview result ${index}`,
      status: 'succeeded',
      unread: true,
      finishedAt: now - index * 1000,
      updatedAt: now - index * 1000,
      preview: withPreview(index) ? Array.from({ length: 12 }, (_, line) => `Result ${index}, line ${line + 1}`).join('\n') : null,
    }))
    await page.route('**/api/chats/stream?**', route => route.fulfill({
      contentType: 'text/event-stream',
      body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats,
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    }))
    await signIn(page)
    await page.evaluate(() => document.fonts.ready)
  }

  test('a keyboard result preview opens after J first scrolls the Unread list', async ({ page, workspace }) => {
    await seedUnreadPreviews(page, workspace, () => true)
    const list = filList(page)
    const rows = list.getByRole('button', { name: /^Open “Preview result/ })
    const preview = page.getByRole('tooltip')
    await rows.first().focus()
    await expect(preview).toContainText('Result 0, line 1')
    const initialScroll = await list.evaluate(element => element.scrollTop)

    for (let index = 1; index < await rows.count(); index++) {
      await page.keyboard.press('j')
      await expect(rows.nth(index)).toBeFocused()
      if (await list.evaluate(element => element.scrollTop) > initialScroll) {
        await expect(preview).toContainText(`Result ${index}, line 1`)
        return
      }
    }

    throw new Error('Keyboard navigation did not scroll the Unread list')
  })

  test('a hovered result preview leaves the preceding keyboard-focused row uncovered', async ({ page, workspace }) => {
    await seedUnreadPreviews(page, workspace, index => index === 8)
    const list = filList(page)
    const button = list.getByRole('button', { name: 'Open “Preview result 8”', exact: true })
    await button.evaluate((element) => {
      const scroller = element.closest('[aria-label="Conversations"]')!
      scroller.scrollTop += element.getBoundingClientRect().top - 393
    })
    const focused = list.getByRole('button', { name: 'Open “Preview result 7”', exact: true })
    await list.getByRole('button', { name: 'More actions for “Preview result 6”', exact: true }).focus()
    await page.keyboard.press('Tab')
    await expect(focused).toBeFocused()
    await button.hover()
    await expect(focused).toBeFocused()
    const preview = page.getByRole('tooltip')
    await expect(preview).toBeVisible()

    const row = (await focused.locator('xpath=..').boundingBox())!
    const tip = (await preview.boundingBox())!
    expect(tip.y + tip.height <= row.y || tip.y >= row.y + row.height).toBe(true)
  })

  test('a hovered Fil result leaves the focused Rules filter uncovered', async ({ page, workspace }) => {
    await seedUnreadPreviews(page, workspace, index => index === 8, { width: 720, height: 320 })
    await sidebar(page).getByRole('link', { name: 'Rules', exact: true }).click()
    const filter = page.getByRole('group', { name: 'Filter rules' }).getByRole('button', { name: /^All/ })
    await filter.focus()
    const trigger = filList(page).getByRole('button', { name: 'Open “Preview result 8”', exact: true })
    await trigger.evaluate((button) => {
      const scroller = button.closest('[data-fil-scroller]')!
      scroller.scrollTop += button.closest('[data-fil-key]')!.getBoundingClientRect().top - 220
    })
    const row = trigger.locator('xpath=..')
    await expect.poll(async () => Math.abs((await row.boundingBox())!.y - 220)).toBeLessThan(3)
    await trigger.hover()
    await expect(filter).toBeFocused()
    const preview = page.getByRole('tooltip')
    await expect(preview).toContainText('Result 8, line 1')
    const tip = (await preview.boundingBox())!
    for (const control of [filter, row]) {
      const bounds = (await control.boundingBox())!
      expect(tip.x + tip.width <= bounds.x || tip.x >= bounds.x + bounds.width
        || tip.y + tip.height <= bounds.y || tip.y >= bounds.y + bounds.height).toBe(true)
    }
  })

  test('ArrowUp in Run history keeps the focused task link clear of a hovered Fil preview', async ({ page, workspace }) => {
    await seedUnreadPreviews(page, workspace, index => index === 1, { width: 1100, height: 844 })
    const [run] = await workspace.api('/api/runs')
    const runs = Array.from({ length: 30 }, (_, index) => ({ ...run, id: randomUUID(), taskName: `History task ${index}` }))
    await page.route('**/api/runs?**', route => route.fulfill({ json: runs }))
    await sidebar(page).getByRole('link', { name: 'Runs', exact: true }).click()

    const trigger = filList(page).getByRole('button', { name: 'Open “Preview result 1”', exact: true })
    const row = trigger.locator('xpath=..')
    const rowBounds = (await row.boundingBox())!
    const link = page.getByRole('link', { name: 'History task 14', exact: true })
    const scrollport = page.getByRole('main').locator('.page')
    await link.evaluate((element, rowBottom) => {
      const bounds = element.getBoundingClientRect()
      const taskLink = element as HTMLAnchorElement
      element.closest('.page')!.scrollTop += bounds.bottom - rowBottom + 6
      taskLink.focus({ preventScroll: true })
    }, rowBounds.y + rowBounds.height)
    await trigger.hover()
    const preview = page.getByRole('tooltip')
    await expect(preview).toContainText('Result 1, line 1')
    const initialPreview = (await preview.boundingBox())!
    const initialLink = (await link.boundingBox())!
    expect(initialLink.y + initialLink.height).toBeLessThan(initialPreview.y)
    const initialScroll = await scrollport.evaluate(element => element.scrollTop)

    await page.keyboard.press('ArrowUp')
    await expect.poll(async () => {
      const bounds = (await link.boundingBox())!
      return bounds.y >= initialPreview.y && bounds.y + bounds.height <= initialPreview.y + initialPreview.height
        && bounds.x >= initialPreview.x && bounds.x + bounds.width <= initialPreview.x + initialPreview.width
    }).toBe(true)
    expect(await scrollport.evaluate(element => element.scrollTop)).toBeLessThan(initialScroll)
    await expect(link).toBeFocused()
    await expect(link).toBeInViewport({ ratio: 1 })
    await expect.poll(async () => {
      const tip = await preview.boundingBox()
      if (!tip)
        return true
      const focused = (await link.boundingBox())!
      return [focused, rowBounds].every(bounds => tip.x + tip.width <= bounds.x || tip.x >= bounds.x + bounds.width
        || tip.y + tip.height <= bounds.y || tip.y >= bounds.y + bounds.height)
    }).toBe(true)
  })

  test('ArrowDown repositions a preview while its Fil result remains focused and visible', async ({ page, workspace }) => {
    await seedUnreadPreviews(page, workspace, index => index === 4)
    const list = filList(page)
    const trigger = list.getByRole('button', { name: 'Open “Preview result 4”', exact: true })
    await trigger.focus()
    const preview = page.getByRole('tooltip')
    await expect(preview).toContainText('Result 4, line 1')
    const initialScroll = await list.evaluate(element => element.scrollTop)
    const initialTip = (await preview.boundingBox())!

    await page.keyboard.press('ArrowDown')
    await expect.poll(() => list.evaluate(element => element.scrollTop)).toBeGreaterThan(initialScroll)
    await expect(trigger).toBeFocused()
    await expect(trigger).toBeInViewport({ ratio: 1 })
    await expect(preview).toBeVisible()
    await expect.poll(() => trigger.evaluate((button, initialTop) => {
      // Measure both boxes in the same frame while native keyboard scrolling settles.
      const tip = document.querySelector('[role="tooltip"]')?.getBoundingClientRect()
      const row = button.closest('[data-fil-key]')!.getBoundingClientRect()
      return tip && tip.top !== initialTop && (tip.bottom <= row.top || tip.top >= row.bottom)
    }, initialTip.y)).toBe(true)

    await list.evaluate(element => element.scrollTop = element.scrollHeight)
    await expect(preview).toBeHidden()
    await expect(trigger).toBeFocused()
  })

  test('a narrow Fil preview leaves the focused row clear of pointer hits', async ({ page, workspace }) => {
    await page.setViewportSize({ width: 320, height: 600 })
    await page.emulateMedia({ reducedMotion: 'reduce' })
    await useRelayForHttpMocks(page)
    const seed = await workspace.api('/api/chats', 'POST', {})
    const now = Date.now()
    const title = 'Narrow Fil preview'
    const chats = Array.from({ length: 14 }, (_, index) => ({
      ...seed,
      id: randomUUID(),
      title: index === 8 ? title : `Unread result ${index}`,
      status: 'succeeded',
      unread: true,
      finishedAt: now - index * 1000,
      updatedAt: now - index * 1000,
      preview: index === 8 ? Array.from({ length: 6 }, (_, line) => `Line ${line + 1} of the result`).join('\n') : null,
    }))
    await page.route('**/api/chats/stream?**', route => route.fulfill({
      contentType: 'text/event-stream',
      body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats,
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    }))
    await signIn(page)
    const trigger = filList(page).getByRole('button', { name: `Open “${title}”`, exact: true })
    await expect(trigger).toBeVisible()
    await page.evaluate(() => document.fonts.ready)
    await trigger.evaluate((button) => {
      const list = button.closest('[aria-label="Conversations"]')!
      list.scrollTop += button.getBoundingClientRect().top - 393
    })
    await expect.poll(async () => Math.abs((await trigger.boundingBox())!.y - 393)).toBeLessThan(3)
    await trigger.focus()
    await expect(trigger).toBeFocused()

    await page.waitForTimeout(425)
    const preview = page.getByRole('tooltip')
    await expect(preview).toBeVisible()
    const bounds = (await trigger.boundingBox())!
    const tip = (await preview.boundingBox())!
    expect(tip.y + tip.height <= bounds.y || tip.y >= bounds.y + bounds.height).toBe(true)
    await expectUncovered(trigger)
  })

  test('a result preview stays hovered and Escape dismisses visible and pending previews', async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const chat = await workspace.api('/api/chats', 'POST', {})
    const now = Date.now()
    const chats = [{
      ...chat,
      title: 'Unread result preview',
      status: 'succeeded',
      unread: true,
      finishedAt: now,
      updatedAt: now,
      preview: 'The build passed and the result is ready to read.',
    }, {
      ...chat,
      id: randomUUID(),
      title: 'Read result without a preview',
      status: 'succeeded',
      unread: false,
      finishedAt: now - 1000,
      updatedAt: now - 1000,
      preview: null,
    }]
    await page.route('**/api/chats/stream?**', route => route.fulfill({
      contentType: 'text/event-stream',
      body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats,
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    }))
    await signIn(page)
    const row = page.locator(`[data-fil-key="chat:${chat.id}"]`)
    const trigger = row.getByRole('button', { name: 'Open “Unread result preview”', exact: true })
    const tooltip = page.getByRole('tooltip')
    await trigger.hover()
    await expect(tooltip).toBeVisible()
    await expect(trigger).toHaveAccessibleDescription('Unread Finished The build passed and the result is ready to read.')
    // The preview stays readable under the pointer while hits pass through it.
    const tip = (await tooltip.boundingBox())!
    await page.mouse.move(tip.x + tip.width / 2, tip.y + tip.height / 2)
    await expect(tooltip).toBeVisible()
    await expect(row).toHaveAttribute('data-unread', '')
    await page.keyboard.press('Escape')
    await expect(tooltip).toBeHidden()
    await expect(trigger).toHaveAccessibleDescription('Unread Finished')

    await trigger.focus()
    await expect(tooltip).toBeVisible()
    await page.getByRole('button', { name: 'Open “Read result without a preview”', exact: true }).hover()
    await expect(trigger).toBeFocused()
    await expect(tooltip).toBeVisible()
    await expect(tooltip).toContainText('The build passed and the result is ready to read.')
    await page.keyboard.press('Escape')
    await expect(tooltip).toBeHidden()
    await expect(trigger).toBeFocused()

    await page.getByRole('button', { name: 'Mark all as read', exact: true }).focus()
    await trigger.focus()
    await page.keyboard.press('Escape')
    // Cover cancellation of the 350 ms opening timer, not only the rendered tooltip.
    await page.waitForTimeout(450)
    await expect(tooltip).toBeHidden()
    await expect(row).toHaveAttribute('data-unread', '')

    // Folding Unread from another tab removes the row and dismisses its floating preview immediately.
    await trigger.hover()
    await expect(tooltip).toBeVisible()
    await page.evaluate(() => {
      localStorage.setItem('cairn.fil.collapsed.unread', '1')
      window.dispatchEvent(new StorageEvent('storage', { key: 'cairn.fil.collapsed.unread', newValue: '1' }))
    })
    await expect(row).toHaveCount(0)
    await expect(tooltip).toBeHidden()
  })

  test('Tab dismisses a hovered Fil preview when focus moves to the Running row', async ({ page, workspace }) => {
    await page.setViewportSize({ width: 320, height: 844 })
    await page.emulateMedia({ reducedMotion: 'reduce' })
    await useRelayForHttpMocks(page)
    const chat = await workspace.api('/api/chats', 'POST', {})
    const now = Date.now()
    const chats = [{
      ...chat,
      title: 'Long unread result',
      status: 'succeeded',
      unread: true,
      finishedAt: now,
      updatedAt: now,
      preview: Array.from({ length: 10 }, (_, line) => `Line ${line + 1} of the result`).join('\n'),
    }, {
      ...chat,
      id: randomUUID(),
      title: 'Running after unread',
      status: 'running',
      unread: false,
      updatedAt: now,
    }]
    await page.route('**/api/chats/stream?**', route => route.fulfill({
      contentType: 'text/event-stream',
      body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats,
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    }))
    await signIn(page)
    const unread = filList(page).getByRole('button', { name: 'Open “Long unread result”', exact: true })
    const running = filList(page).getByRole('button', { name: 'Open “Running after unread”', exact: true })
    await unread.focus()
    await unread.hover()
    const tooltip = page.getByRole('tooltip')
    await expect(tooltip).toBeVisible()
    await expect(tooltip).toHaveCSS('pointer-events', 'none')
    const bounds = (await running.boundingBox())!
    const tip = (await tooltip.boundingBox())!
    expect(tip.y).toBeLessThan(bounds.y)
    expect(tip.y + tip.height).toBeGreaterThan(bounds.y + bounds.height)

    for (let tab = 0; tab < 8 && !await running.evaluate(button => button === document.activeElement); tab++)
      await page.keyboard.press('Tab')

    await expect(running).toBeFocused()
    await expect(tooltip).toBeHidden()
    await expectUncovered(running)
  })
})

test('delegated conversations keep their requester in attention cards and live rows', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const parent = await workspace.api('/api/chats', 'POST', {})
  const now = Date.now()
  const tasks = [
    {
      id: randomUUID(),
      title: 'Child with a question',
      status: 'succeeded',
      pendingQuestions: 1,
    },
    { id: randomUUID(), title: 'Failed child', status: 'failed' },
    { id: randomUUID(), title: 'Interrupted child', status: 'interrupted' },
    {
      id: randomUUID(),
      title: 'Unread child report',
      status: 'succeeded',
      unread: true,
    },
    { id: randomUUID(), title: 'Working child', status: 'running' },
  ]
  const chats = tasks.map(task => ({
    ...parent,
    agentName: 'Reviewer',
    lifecycle: 'active',
    paused: false,
    pendingQuestions: 0,
    unread: false,
    updatedAt: now,
    finishedAt: task.status === 'running' ? null : now,
    runId: randomUUID(),
    provider: 'claude',
    requester: { chatId: parent.id, title: 'Review the send queue' },
    ...task,
  }))
  await page.route('**/api/chats/stream?**', route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
      events: [],
      state: {
        run: null,
        chat: null,
        chats: [{
          ...chats.find(chat => chat.title === 'Working child')!,
          id: parent.id,
          title: 'Review the send queue',
          requester: undefined,
        }, ...chats],
        artifacts: [],
      },
      reset: true,
      more: false,
    })}\n\n`,
  }))
  await signIn(page)
  const fil = filList(page)
  const expectedSection = (task: typeof tasks[number]) =>
    task.status === 'running' ? 'Running' : task.title === 'Unread child report' ? 'Unread' : 'Needs you'
  for (const task of tasks) {
    const section = fil.getByRole('region', { name: expectedSection(task), exact: true })
    const row = section.locator(`[data-fil-key="chat:${task.id}"]`)
    const open = row.getByRole('button', { name: `Open “${task.title}”`, exact: true })
    if (task.title === 'Working child') {
      await expect(row).toHaveAttribute('data-fil-nested', '')
      await expect(open).toHaveAccessibleDescription('Working Delegated by Review the send queue')
      continue
    }

    await expect(row.getByTestId('fil-requester')).toHaveText('Delegated by Review the send queue')
    await expect(row.getByRole('img', { name: 'Latest harness: Claude Code', exact: true })).toBeVisible()
    if (task.title === 'Unread child report')
      await expect(open).toHaveAccessibleDescription('Unread Finished Delegated by Review the send queue')
  }
})

isolatedWorkspaceTest('Fil actions keep keyboard focus when a filter closes or a header action disappears', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await workspace.api('/api/chats')
  const agent = workspace.service.agent({ name: 'Fil focus agent' })
  const { run } = await startConversation(workspace, 'Finished focus report', 'Summarize the result.', agent.id)
  await expect.poll(() => workspace.service.store.run(run.id)?.status, { timeout: 20000 }).toBe('succeeded')
  const { chat } = await startConversation(workspace, 'Running focus report', 'Wait. fixture:chat-hang', agent.id)
  await signIn(page, false)
  const filter = page.getByRole('button', { name: 'Filter the Fil', exact: true })
  const filterInput = page.getByRole('textbox', { name: 'Filter conversations' })
  const closeFilter = page.getByRole('button', { name: 'Close the filter' })
  const markAll = page.getByRole('button', { name: 'Mark all as read' })
  const atWork = page.getByTestId('fil-at-work')

  for (const control of [atWork, markAll]) {
    await expect(control).toBeVisible()
    await control.focus()
    await expect(control).toBeFocused()
    await page.setViewportSize({ width: 640, height: 844 })
    await expect(control).toBeFocused()
    await page.setViewportSize({ width: 641, height: 844 })
    await expect(control).toBeFocused()
  }

  await filter.press('Enter')
  await expect(filterInput).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(closeFilter).toBeFocused()
  await page.setViewportSize({ width: 640, height: 844 })
  await expect(closeFilter).toBeFocused()
  await page.setViewportSize({ width: 641, height: 844 })
  await expect(closeFilter).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(filter).toBeFocused()
  await expect(filter).toHaveAttribute('aria-expanded', 'false')

  await filter.press('Enter')
  await expect(filterInput).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(filter).toBeFocused()

  await filter.press('Enter')
  await filterInput.fill('Finished')
  await page.keyboard.press('Tab')
  await expect(closeFilter).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(filter).toHaveAttribute('aria-expanded', 'false')
  await expect(filter).toBeFocused()

  await markAll.press('Enter')
  await expect(markAll).toBeHidden()
  await expect(filter).toBeFocused()

  await atWork.focus()
  await expect(atWork).toBeFocused()
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  await expect(atWork).toBeHidden()
  await expect(filter).toBeFocused()
})

test('At work reveals and focuses the Running section in a short landscape window', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const now = Date.now()
  const failed = Array.from({ length: 8 }, (_, index) => ({
    ...chat,
    id: randomUUID(),
    title: `Failed conversation ${index + 1}`,
    status: 'failed',
    runId: randomUUID(),
    updatedAt: now,
    finishedAt: now,
  }))
  const running = {
    ...chat,
    title: 'Working conversation',
    status: 'running',
    runId: randomUUID(),
    updatedAt: now,
  }
  await page.route('**/api/chats/stream?**', route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
      events: [],
      state: {
        run: null,
        chat: null,
        chats: [...failed, running],
        artifacts: [],
      },
      reset: true,
      more: false,
    })}\n\n`,
  }))
  await page.addInitScript(() => localStorage.setItem('cairn.fil.collapsed.running', '1'))
  await signIn(page, false)

  const toggle = filList(page).locator('[data-fil-section="running"] button[aria-expanded]').first()
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await expect.poll(() => toggle.evaluate(el => el.getBoundingClientRect().top)).toBeGreaterThanOrEqual(320)

  const atWork = page.getByTestId('fil-at-work')
  await atWork.focus()
  await page.keyboard.press('Enter')
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  await expect(toggle).toBeFocused()
  await expect(toggle).toBeInViewport({ ratio: 1 })
})

isolatedWorkspaceTest('a live Needs you update keeps the focused collapsed Recent toggle in the Fil viewport', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const now = Date.now()
  const recent = {
    ...chat,
    title: 'Read conversation',
    status: 'succeeded',
    unread: false,
    finishedAt: now,
    updatedAt: now,
  }
  const failed = Array.from({ length: 8 }, (_, index) => ({
    ...recent,
    id: randomUUID(),
    title: `Live failure ${index + 1}`,
    status: 'failed',
    runId: randomUUID(),
  }))
  const deliverUpdate = Promise.withResolvers<void>()
  await page.route('**/api/chats/stream?**', async (route) => {
    const after = new URL(route.request().url()).searchParams.get('after')
      ?? route.request().headers()['last-event-id']
    const sendUpdate = after === '1' || after === '2'
    if (sendUpdate)
      await deliverUpdate.promise
    await route.fulfill({
      contentType: 'text/event-stream',
      body: `id: ${sendUpdate ? 2 : 1}\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats: sendUpdate ? [...failed, recent] : [recent],
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    })
  })

  try {
    await signIn(page, false)
    const toggle = filList(page).getByRole('button', { name: 'Recent 1', exact: true })
    await expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await toggle.focus()
    await expect(toggle).toBeFocused()
    await expect(toggle).toBeInViewport({ ratio: 1 })

    deliverUpdate.resolve()
    await expect(filList(page).locator('[data-fil-section="needs"] [data-fil-key]')).toHaveCount(8)
    await expect(toggle).toBeFocused()
    await expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await expect.poll(() => toggle.evaluate((element) => {
      const viewport = element.closest('[data-fil-scroller]')!.getBoundingClientRect()
      const bounds = element.getBoundingClientRect()
      return bounds.top >= viewport.top && bounds.bottom <= viewport.bottom
    })).toBe(true)
  }
  finally {
    deliverUpdate.resolve()
  }
})

isolatedWorkspaceTest('a scrolled-away Fil row menu returns keyboard focus inside the visible scrollport', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  for (let index = 0; index < 18; index++) {
    const chat = await workspace.api('/api/chats', 'POST', {})
    workspace.service.store.put('chats', { id: chat.id, title: `Conversation ${index + 1}` })
  }

  await signIn(page)

  const trigger = filList(page).getByRole('button', { name: /^More actions for/ }).first()
  await trigger.scrollIntoViewIfNeeded()
  await trigger.press('Enter')
  const menu = page.getByRole('menu', { name: /^More actions for/ })
  await expect(menu.getByRole('menuitem').first()).toBeFocused()

  const scrollport = page.locator('[data-fil-scroller]')
  const bounds = (await scrollport.boundingBox())!
  const menuBounds = (await menu.boundingBox())!
  const wheelY = menuBounds.y + menuBounds.height + 16 < bounds.y + bounds.height
    ? bounds.y + bounds.height - 14
    : bounds.y + 14
  await page.mouse.move(bounds.x + 14, wheelY)
  await page.mouse.wheel(0, 500)
  await expect(menu).toBeHidden()
  await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(400)
  await expect(sidebar(page).getByRole('button', { name: 'Filter the Fil', exact: true })).not.toBeInViewport()
  await expect.poll(() => scrollport.evaluate((element) => {
    const active = element.ownerDocument.activeElement
    const viewport = element.getBoundingClientRect()
    const focus = active?.getBoundingClientRect()
    return !!focus && element.querySelector('[aria-label="Conversations"]')?.contains(active)
      && focus.top >= viewport.top && focus.bottom <= viewport.bottom
      && focus.left >= viewport.left && focus.right <= viewport.right
  })).toBe(true)
})

async function delayFilMenuAnchorExit(page: Page, menuLabel: string) {
  // Let the real wheel and live update run before delivering the browser's anchor-exit notification.
  await page.addInitScript((label) => {
    let pending: (() => void) | undefined
    Object.assign(window, {
      filMenuAnchorExited: () => Boolean(pending),
      deliverFilMenuAnchorExit: () => {
        const notify = pending
        pending = undefined
        notify?.()
      },
    })

    const NativeIntersectionObserver = window.IntersectionObserver
    window.IntersectionObserver = class extends NativeIntersectionObserver {
      constructor(callback: IntersectionObserverCallback, options?: IntersectionObserverInit) {
        super((entries, observer) => {
          if (entries.some(entry => !entry.isIntersecting && entry.target.getAttribute('aria-label') === label))
            pending = () => callback(entries, observer)
          else
            callback(entries, observer)
        }, options)
      }
    }
  }, menuLabel)
}

isolatedWorkspaceTest('a live Fil update preserves the wheel scroll while a row menu dismisses', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  const originalTitle = 'Conversation 18'
  const updatedTitle = 'Renamed during wheel scrolling'
  const menuLabel = `More actions for “${originalTitle}”`
  const chatIds: string[] = []
  for (let index = 0; index < 18; index++) {
    const chat = await workspace.api('/api/chats', 'POST', {})
    chatIds.push(chat.id)
    workspace.service.store.put('chats', { id: chat.id, title: `Conversation ${index + 1}` })
  }

  const originalId = chatIds.at(-1)!
  const { revision } = await workspace.api(`/api/chats/${originalId}`)

  await delayFilMenuAnchorExit(page, menuLabel)

  await signIn(page)
  const trigger = filList(page).getByRole('button', { name: menuLabel, exact: true })
  await trigger.scrollIntoViewIfNeeded()
  await trigger.press('Enter')
  const menu = page.getByRole('menu', { name: /^More actions for/ })
  await expect(menu.getByRole('menuitem').first()).toBeFocused()

  const scrollport = page.locator('[data-fil-scroller]')
  const filter = sidebar(page).getByRole('button', { name: 'Filter the Fil', exact: true })
  const bounds = (await scrollport.boundingBox())!
  await expect(filter).toBeInViewport()
  await page.mouse.move(bounds.x + 14, bounds.y + bounds.height - 14)
  await page.mouse.wheel(0, 500)
  await page.waitForFunction(() => (window as unknown as { filMenuAnchorExited: () => boolean }).filMenuAnchorExited())
  await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(400)

  await workspace.api(`/api/chats/${originalId}`, 'PUT', { title: updatedTitle, revision })
  const originalRowAfterUpdate = filList(page).getByRole('button', { name: `Open “${updatedTitle}”`, exact: true })
  await expect(originalRowAfterUpdate).toBeAttached()
  await expect(menu.getByRole('menuitem').first()).toBeFocused()
  await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(400)

  await page.evaluate(() => (window as unknown as { deliverFilMenuAnchorExit: () => void }).deliverFilMenuAnchorExit())
  await expect(menu).toBeHidden()
  await expect(originalRowAfterUpdate).not.toBeInViewport()
  await expect(filter).not.toBeInViewport()
  await expect.poll(() => scrollport.evaluate((element) => {
    const active = element.ownerDocument.activeElement
    if (!active?.matches('button[data-fil-control="open"]') || !element.contains(active))
      return false

    const viewport = element.getBoundingClientRect()
    const focus = active.getBoundingClientRect()
    return focus.top >= viewport.top && focus.bottom <= viewport.bottom
      && focus.left >= viewport.left && focus.right <= viewport.right
  })).toBe(true)
})

isolatedWorkspaceTest('regrouping a scrolled-away Fil menu row preserves the wheel position', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const now = Date.now()
  const firstTitle = 'Recent conversation 1'
  const menuLabel = `More actions for “${firstTitle}”`
  const recent = Array.from({ length: 18 }, (_, index) => ({
    ...chat,
    id: index === 0 ? chat.id : randomUUID(),
    title: `Recent conversation ${index + 1}`,
    status: 'succeeded',
    unread: false,
    updatedAt: now - index * 1000,
    finishedAt: now - index * 1000,
  }))
  const regrouped = { ...recent[0], status: 'failed', runId: randomUUID() }
  const deliverUpdate = Promise.withResolvers<void>()
  await page.route('**/api/chats/stream?**', async (route) => {
    const after = new URL(route.request().url()).searchParams.get('after')
      ?? route.request().headers()['last-event-id']
    const updated = after === '1' || after === '2'
    if (updated)
      await deliverUpdate.promise
    await route.fulfill({
      contentType: 'text/event-stream',
      body: `id: ${updated ? 2 : 1}\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats: updated ? [regrouped, ...recent.slice(1)] : recent,
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    })
  })

  try {
    await delayFilMenuAnchorExit(page, menuLabel)
    await signIn(page)
    const trigger = filList(page).getByRole('button', { name: menuLabel, exact: true })
    await trigger.scrollIntoViewIfNeeded()
    await trigger.press('Enter')
    const menu = page.getByRole('menu', { name: /^More actions for/ })
    await expect(menu.getByRole('menuitem').first()).toBeFocused()

    const scrollport = page.locator('[data-fil-scroller]')
    const bounds = (await scrollport.boundingBox())!
    await page.mouse.move(bounds.x + 14, bounds.y + bounds.height - 14)
    await page.mouse.wheel(0, 500)
    await page.waitForFunction(() => (window as unknown as { filMenuAnchorExited: () => boolean }).filMenuAnchorExited())
    await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(400)

    deliverUpdate.resolve()
    const original = filList(page).locator('[data-fil-section="needs"]').getByRole('button', { name: `Open “${firstTitle}”`, exact: true })
    await expect(original).toBeAttached()
    await expect(menu).toBeHidden()
    await expect(original).not.toBeInViewport()
    await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(400)
    await expect.poll(() => scrollport.evaluate((element) => {
      const active = element.ownerDocument.activeElement
      if (!active?.matches('button[data-fil-control="open"]') || !element.contains(active))
        return false

      const viewport = element.getBoundingClientRect()
      const focus = active.getBoundingClientRect()
      return focus.top >= viewport.top && focus.bottom <= viewport.bottom
        && focus.left >= viewport.left && focus.right <= viewport.right
    })).toBe(true)
  }
  finally {
    deliverUpdate.resolve()
  }
})

isolatedWorkspaceTest('a live Fil insertion keeps an open menu anchored to a previously visible row', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const now = Date.now()
  const recent = {
    ...chat,
    title: 'Recent conversation with a menu',
    status: 'succeeded',
    unread: false,
    updatedAt: now,
    finishedAt: now,
  }
  const failedRows = (name: string, count: number, at: number) => Array.from({ length: count }, (_, index) => ({
    ...recent,
    id: randomUUID(),
    runId: randomUUID(),
    title: `${name} ${index + 1}`,
    status: 'failed',
    updatedAt: at - index,
    finishedAt: at - index,
  }))
  const initialAttention = failedRows('Initial attention', 18, now + 100)
  const newerAttention = failedRows('Newer attention', 8, now + 200)
  const olderAttention = failedRows('Older attention', 8, now)
  const deliverUpdate = Promise.withResolvers<void>()
  const deliverMore = Promise.withResolvers<void>()
  await page.route('**/api/chats/stream?**', async (route) => {
    const after = new URL(route.request().url()).searchParams.get('after')
      ?? route.request().headers()['last-event-id']
    const id = after === '2' || after === '3' ? 3 : after === '1' ? 2 : 1
    if (id === 3)
      await deliverMore.promise
    else if (id === 2)
      await deliverUpdate.promise
    const chats = [...(id >= 2 ? newerAttention : []), ...initialAttention, ...(id === 3 ? olderAttention : []), recent]
    await route.fulfill({
      contentType: 'text/event-stream',
      body: `id: ${id}\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats,
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    })
  })

  try {
    await signIn(page)
    const trigger = filList(page).getByRole('button', { name: 'More actions for “Recent conversation with a menu”', exact: true })
    await trigger.scrollIntoViewIfNeeded()
    await expect(trigger).toBeInViewport()
    await trigger.press('Enter')
    const menu = page.getByRole('menu', { name: /^More actions for/ })
    await expect(menu.getByRole('menuitem').first()).toBeFocused()
    await expect(trigger).toBeInViewport()

    deliverUpdate.resolve()
    await expect(filList(page).locator('[data-fil-section="needs"] [data-fil-key]')).toHaveCount(26)
    await expect(trigger).toBeInViewport()
    await expect(menu.getByRole('menuitem').first()).toBeFocused()

    deliverMore.resolve()
    await expect(filList(page).locator('[data-fil-section="needs"] [data-fil-key]')).toHaveCount(34)
    await expect(trigger).toBeInViewport()
    await expect(menu.getByRole('menuitem').first()).toBeFocused()
  }
  finally {
    deliverUpdate.resolve()
    deliverMore.resolve()
  }
})

isolatedWorkspaceTest('a later live update still reveals a settled scrolled-away Fil menu fallback', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await useRelayForHttpMocks(page)
  const baseChat = await workspace.api('/api/chats', 'POST', {})
  const now = Date.now()
  const recentChats = Array.from({ length: 18 }, (_, index) => ({
    ...baseChat,
    id: index === 0 ? baseChat.id : randomUUID(),
    title: `Settled conversation ${18 - index}`,
    status: 'succeeded',
    unread: false,
    updatedAt: now - index * 1000,
    finishedAt: now - index * 1000,
  }))
  const liveAttention = Array.from({ length: 6 }, (_, index) => ({
    ...baseChat,
    id: randomUUID(),
    title: `Live attention ${index + 1}`,
    status: 'failed',
    unread: true,
    runId: randomUUID(),
    updatedAt: now + (index + 1) * 1000,
    finishedAt: now + (index + 1) * 1000,
  }))
  const deliverUpdate = Promise.withResolvers<void>()
  await page.route('**/api/chats/stream?**', async (route) => {
    const after = new URL(route.request().url()).searchParams.get('after')
      ?? route.request().headers()['last-event-id']
    const sendUpdate = after === '1' || after === '2'
    if (sendUpdate)
      await deliverUpdate.promise
    await route.fulfill({
      contentType: 'text/event-stream',
      body: `id: ${sendUpdate ? 2 : 1}\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats: sendUpdate ? [...liveAttention, ...recentChats] : recentChats,
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    })
  })

  try {
    await signIn(page)
    const trigger = filList(page).getByRole('button', { name: /^More actions for/ }).first()
    await trigger.scrollIntoViewIfNeeded()
    await trigger.press('Enter')
    const menu = page.getByRole('menu', { name: /^More actions for/ })
    await expect(menu.getByRole('menuitem').first()).toBeFocused()

    const scrollport = page.locator('[data-fil-scroller]')
    const bounds = (await scrollport.boundingBox())!
    const menuBounds = (await menu.boundingBox())!
    const wheelY = menuBounds.y + menuBounds.height + 16 < bounds.y + bounds.height
      ? bounds.y + bounds.height - 14
      : bounds.y + 14
    await page.mouse.move(bounds.x + 14, wheelY)
    await page.mouse.wheel(0, 500)
    await expect(menu).toBeHidden()
    await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(400)
    await expect.poll(() => scrollport.evaluate((element) => {
      const active = element.ownerDocument.activeElement
      const viewport = element.getBoundingClientRect()
      const focus = active?.getBoundingClientRect()
      return !!focus && element.querySelector('[aria-label="Conversations"]')?.contains(active)
        && focus.top >= viewport.top && focus.bottom <= viewport.bottom
    })).toBe(true)

    // Allow the post-scroll menu-return settlement timer to complete cleanly.
    await page.waitForTimeout(350)
    const settledLabel = await page.evaluate(() => document.activeElement?.getAttribute('aria-label') ?? '')
    expect(settledLabel).toMatch(/^Open “Settled conversation/)

    deliverUpdate.resolve()
    await expect(filList(page).getByRole('region', { name: 'Needs you', exact: true }).locator('[data-fil-key]')).toHaveCount(6)
    await expect(filList(page).getByRole('button', { name: settledLabel, exact: true })).toBeFocused()
    await expect.poll(() => scrollport.evaluate((element) => {
      const active = element.ownerDocument.activeElement
      const viewport = element.getBoundingClientRect()
      const focus = active?.getBoundingClientRect()
      return !!focus && focus.top >= viewport.top && focus.bottom <= viewport.bottom
    })).toBe(true)
  }
  finally {
    deliverUpdate.resolve()
  }
})

isolatedWorkspaceTest('a live Needs you update moves the open Unread actions menu with its trigger', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1100, height: 844 })
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const now = Date.now()
  const unread = {
    ...chat,
    title: 'Unread menu result',
    status: 'succeeded',
    unread: true,
    finishedAt: now,
    updatedAt: now,
  }
  const failed = {
    ...unread,
    id: randomUUID(),
    title: 'Live failure above the menu',
    status: 'failed',
    runId: randomUUID(),
  }
  const deliverUpdate = Promise.withResolvers<void>()
  await page.route('**/api/chats/stream?**', async (route) => {
    const after = new URL(route.request().url()).searchParams.get('after')
      ?? route.request().headers()['last-event-id']
    const sendUpdate = after === '1' || after === '2'
    if (sendUpdate)
      await deliverUpdate.promise
    await route.fulfill({
      contentType: 'text/event-stream',
      body: `id: ${sendUpdate ? 2 : 1}\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state: {
          run: null,
          chat: null,
          chats: sendUpdate ? [failed, unread] : [unread],
          artifacts: [],
        },
        reset: true,
        more: false,
      })}\n\n`,
    })
  })

  try {
    await signIn(page, false)
    const label = 'More actions for “Unread menu result”'
    const trigger = filList(page).getByRole('button', { name: label, exact: true })
    const menu = page.getByRole('menu', { name: label, exact: true })
    await trigger.press('Enter')
    const action = menu.getByRole('menuitem', { name: 'Mark as read', exact: true })
    await expect(action).toBeFocused()
    const initialTrigger = (await trigger.boundingBox())!
    const initialMenu = (await menu.boundingBox())!

    deliverUpdate.resolve()
    await expect(filList(page).getByRole('region', { name: 'Needs you', exact: true })
      .getByRole('button', { name: 'Open “Live failure above the menu”', exact: true })).toBeVisible()
    await expect.poll(async () => (await trigger.boundingBox())!.y - initialTrigger.y).toBeGreaterThan(30)
    await expect.poll(async () => {
      const triggerShift = (await trigger.boundingBox())!.y - initialTrigger.y
      const menuShift = (await menu.boundingBox())!.y - initialMenu.y
      return Math.abs(menuShift - triggerShift)
    }).toBeLessThan(1)
    await expect(action).toBeFocused()
    await page.keyboard.press('Escape')
    await expect(menu).toBeHidden()
    await expect(trigger).toBeFocused()
  }
  finally {
    deliverUpdate.resolve()
  }
})

isolatedWorkspaceTest('keyboard palette navigation moves focus to the chosen destination', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  const title = 'Check the destination focus'
  workspace.service.store.put('chats', { id: chat.id, title })
  await signIn(page, false)

  const search = page.getByRole('button', { name: 'Search workspace', exact: true })
  const palette = page.getByRole('dialog', { name: 'Search and commands' })

  async function choose(query: string, label: string) {
    await page.keyboard.press('Control+k')
    await palette.getByRole('combobox', { name: 'Search', exact: true }).fill(query)
    await expect(palette.getByRole('option', { selected: true })).toContainText(label)
    await page.keyboard.press('Enter')
    await expect(palette).toHaveCount(0)
  }

  await search.focus()
  await page.keyboard.press('Control+k')
  await expect(palette.getByRole('combobox', { name: 'Search', exact: true })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(search).toBeFocused()
  await search.evaluate((element) => {
    element.addEventListener('focus', () => document.documentElement.setAttribute('data-palette-restored-search', ''), { once: true })
  })
  await choose('settings', 'Go to Settings')
  await expect(page).toHaveURL(/\/settings$/)
  await expect(page.getByRole('link', { name: 'Back to Cairn', exact: true })).toBeFocused()
  await expect(page.locator('html')).not.toHaveAttribute('data-palette-restored-search', '')
  await choose('plugins', 'Plugins')
  await expect(page.getByRole('navigation', { name: 'Integrations' }).getByRole('link', { name: 'Plugins', exact: true })).toBeFocused()
  await choose('rules', 'Go to Rules')
  await expect(page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })).toBeFocused()
  await choose('run journal', 'Open the run journal')
  await expect(page.getByRole('heading', { name: 'Run history', exact: true, level: 1 })).toBeFocused()
  await choose('new conversation', 'New conversation')
  await expect(page.locator('.chat-composer textarea')).toBeFocused()
  await choose(title, title)
  await expect(page.getByRole('heading', { name: title, exact: true, level: 1 })).toBeFocused()
})

isolatedWorkspaceTest('Enter on Close search preserves an unsent phone draft', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await signIn(page)
  await page.getByRole('link', { name: 'New conversation', exact: true }).click()
  const composer = page.locator('.chat-composer textarea')
  const draft = 'Keep this unsent draft when closing search'
  await composer.fill(draft)
  await page.keyboard.press('Control+k')

  const palette = page.getByRole('dialog', { name: 'Search and commands' })
  await expect(palette.getByRole('combobox', { name: 'Search', exact: true })).toBeFocused()
  await expect(palette.getByRole('option', { selected: true })).toContainText('New conversation')
  await page.keyboard.press('Tab')
  await expect(palette.getByRole('button', { name: 'Close search', exact: true })).toBeFocused()
  await page.keyboard.press('Enter')

  await expect(palette).toHaveCount(0)
  await expect(composer).toHaveValue(draft)
  await expect(composer).toBeFocused()
})

isolatedWorkspaceTest('Enter runs the tab-focused Settings option in the palette', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 780 })
  await signIn(page)
  await page.getByRole('button', { name: 'Search workspace', exact: true }).press('Control+k')

  const palette = page.getByRole('dialog', { name: 'Search and commands' })
  await expect(palette.getByRole('combobox', { name: 'Search', exact: true })).toBeFocused()
  const settings = palette.getByRole('option', { name: /Go to Settings/ })
  for (let tab = 0; tab < 10 && !await settings.evaluate(button => button === document.activeElement); tab++)
    await page.keyboard.press('Tab')
  await expect(settings).toBeFocused()
  await expect(palette.getByRole('option', { selected: true })).toContainText('New conversation')

  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/settings$/)
  await expect(page.getByRole('link', { name: 'Back to Cairn', exact: true })).toBeFocused()
})

isolatedWorkspaceTest('Escape restores the palette opener across the phone breakpoint', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await signIn(page)
  const desktop = page.getByRole('complementary', { name: 'Sidebar', exact: true }).getByRole('button', { name: 'Search workspace', exact: true })
  const phone = page.getByRole('complementary', { name: 'Fil', exact: true }).getByRole('button', { name: 'Search workspace', exact: true })
  const input = page.getByRole('dialog', { name: 'Search and commands' }).getByRole('combobox', { name: 'Search', exact: true })

  await desktop.press('Control+k')
  await expect(input).toBeFocused()
  await page.setViewportSize({ width: 640, height: 844 })
  await page.keyboard.press('Escape')
  await expect(phone).toBeFocused()

  await page.keyboard.press('Control+k')
  await expect(input).toBeFocused()
  await page.setViewportSize({ width: 641, height: 844 })
  await page.keyboard.press('Escape')
  await expect(desktop).toBeFocused()
})

isolatedWorkspaceTest('a height-only shrink keeps a focused row in the short Fil scrollport', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 520 })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  const title = 'Focused Fil row at the lower edge'
  for (let index = 0; index < 14; index++) {
    const recent = await workspace.api('/api/chats', 'POST', {})
    workspace.service.store.put('chats', { id: recent.id, title: index === 8 ? title : `Recent row ${index}` })
  }

  await signIn(page)
  const row = filList(page).getByRole('button', { name: `Open “${title}”`, exact: true })
  await expect(row).toBeVisible()
  await page.evaluate(() => document.fonts.ready)
  await row.evaluate((button) => {
    const scroller = button.closest('[data-fil-scroller]')!
    scroller.scrollTop += button.getBoundingClientRect().top - 330
    button.focus({ preventScroll: true })
  })
  await expect(row).toBeFocused()
  expect((await row.boundingBox())!.y).toBeGreaterThan(300)
  await expect(row).toBeInViewport({ ratio: 1 })

  await page.setViewportSize({ width: 720, height: 320 })
  await expect(row).toBeFocused()
  await expect.poll(() => row.evaluate((button) => {
    const scroller = button.closest('[data-fil-scroller]')!.getBoundingClientRect()
    const target = button.getBoundingClientRect()
    return Math.max(scroller.top - target.top, target.bottom - scroller.bottom)
  })).toBeLessThanOrEqual(1)
  await expectUncovered(row)
})

isolatedWorkspaceTest('Back to Cairn reveals keyboard focus and preserves pointer scroll in a short window', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  for (let index = 1; index <= 14; index++) {
    const recent = await workspace.api('/api/chats', 'POST', {})
    workspace.service.store.put('chats', { id: recent.id, title: `Recent conversation ${index}` })
  }

  const chat = await workspace.api('/api/chats', 'POST', {})
  const title = 'Conversation near the top'
  workspace.service.store.put('chats', { id: chat.id, title })
  await signIn(page)
  const row = filList(page).getByRole('button', { name: `Open “${title}”`, exact: true })
  await row.click()
  await expect(row).toHaveAttribute('aria-current', 'page')

  const scroller = page.locator('[data-fil-scroller]')
  const settings = page.getByRole('link', { name: 'Settings', exact: true })
  const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
  // Live Fil updates keep the focused row in view. Move focus before simulating a pointer scroll away from it.
  await settings.focus()
  const savedScroll = await scroller.evaluate(async (element) => {
    const scrolled = new Promise(resolve => element.addEventListener('scroll', resolve, { once: true }))
    element.scrollTop = element.scrollHeight
    await scrolled
    return element.scrollTop
  })
  expect(savedScroll).toBeGreaterThan(0)
  await expect(row).not.toBeInViewport()

  await settings.click()
  await back.click()
  await expect(row).toHaveAttribute('aria-current', 'page')
  await expect.poll(() => scroller.evaluate(element => element.scrollTop)).toBe(savedScroll)

  await settings.press('Enter')
  await expect(back).toBeFocused()
  await expect(back).toBeEnabled()
  await page.keyboard.press('Enter')
  await expect(row).toBeFocused()
  await expect(row).toBeInViewport({ ratio: 1 })
  await expect.poll(() => row.evaluate((element) => {
    const viewport = element.closest('[data-fil-scroller]')!.getBoundingClientRect()
    const bounds = element.closest('article')!.getBoundingClientRect()
    return bounds.top >= viewport.top && bounds.bottom <= viewport.bottom
  })).toBe(true)
})

for (const height of [320, 844]) {
  isolatedWorkspaceTest(`pointer return from Settings preserves a partially visible Fil heading at 720×${height}`, async ({ page, workspace }) => {
    await page.setViewportSize({ width: 720, height })
    for (let index = 0; index < 24; index++) {
      const recent = await workspace.api('/api/chats', 'POST', {})
      workspace.service.store.put('chats', { id: recent.id, title: `Recent conversation ${index}` })
    }

    await signIn(page)
    const list = filList(page)
    const scroller = height === 320 ? page.locator('[data-fil-scroller]') : list
    const heading = list.locator('[data-fil-section="recent"] [data-fil-section-control="toggle"]')
    await expect(heading).toBeVisible()
    const settings = sidebar(page).getByRole('link', { name: 'Settings', exact: true })
    await settings.focus()
    const savedScroll = await heading.evaluate(async (button, short) => {
      const list = button.closest('[role="region"]')!
      const viewport = short ? list.closest('[data-fil-scroller]')! : list
      const row = button.getBoundingClientRect()
      const scrollTop = viewport.scrollTop + row.top + row.height / 2 - viewport.getBoundingClientRect().top
      const scrolled = new Promise(resolve => viewport.addEventListener('scroll', resolve, { once: true }))
      viewport.scrollTop = scrollTop
      await scrolled
      return viewport.scrollTop
    }, height === 320)
    expect(savedScroll).toBeGreaterThan(0)

    await settings.click()
    await sidebar(page).getByRole('link', { name: 'Back to Cairn', exact: true }).click()
    await expect(page).toHaveURL(workspacePath('/'))
    await expect.poll(async () => Math.abs(await scroller.evaluate(element => element.scrollTop) - savedScroll)).toBeLessThanOrEqual(1)
  })
}

test('the reading pane New conversation link moves keyboard focus to the composer', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await signIn(page, false)
  const readingPane = page.getByRole('region', { name: 'Reading pane', exact: true })
  await readingPane.getByRole('link', { name: 'New conversation', exact: true }).press('Enter')
  await expect(page).toHaveURL(workspacePath('/chats'))
  await expect(page.getByLabel('Message', { exact: true })).toBeFocused()
})

isolatedWorkspaceTest('pointer return from Settings keeps the short sidebar scrolled above the Fil list', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 720, height: 320 })
  for (let index = 0; index < 8; index++) {
    const recent = await workspace.api('/api/chats', 'POST', {})
    workspace.service.store.put('chats', { id: recent.id, title: `Recent conversation ${index}` })
  }

  await signIn(page)

  const scroller = page.locator('[data-fil-scroller]')
  await scroller.evaluate(async (element) => {
    const scrolled = new Promise(resolve => element.addEventListener('scroll', resolve, { once: true }))
    element.scrollTop = 120
    await scrolled
  })
  await expect.poll(() => scroller.evaluate(element => element.scrollTop)).toBe(120)
  expect(await filList(page).evaluate(list => list.getBoundingClientRect().top - list.closest('[data-fil-scroller]')!.getBoundingClientRect().top)).toBeGreaterThan(0)

  await sidebar(page).getByRole('link', { name: 'Settings', exact: true }).click()
  await sidebar(page).getByRole('link', { name: 'Back to Cairn', exact: true }).click()
  await expect(page).toHaveURL(workspacePath('/'))
  await expect.poll(() => scroller.evaluate(element => element.scrollTop)).toBe(120)
})

isolatedWorkspaceTest('the Fil open button describes the provider account needed', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await page.route('**/api/chats/stream?**', route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
      events: [],
      state: {
        run: null,
        chat: null,
        chats: [{
          ...chat,
          title: 'Working conversation',
          status: 'queued',
          accountRequired: 'codex',
        }],
        artifacts: [],
      },
      reset: true,
      more: false,
    })}\n\n`,
  }))
  await signIn(page)
  const needsYou = filList(page).getByRole('region', { name: 'Needs you', exact: true })
  const open = needsYou.getByRole('button', { name: 'Open “Working conversation”', exact: true })
  await expect(open.getByText('Codex account needed', { exact: true })).toBeVisible()
  await expect(open).toHaveAccessibleDescription('Codex account needed')
})

test('automatic quota waits appear with scheduled resumptions without a deadline', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const quota = {
    ...chat,
    title: 'Waiting on Codex quota',
    status: 'running',
    accountWaitReason: 'Usage exhausted. Waiting for an available Codex account to resume.',
    accountRequired: null,
    agentName: 'Ops',
    pendingQuestions: 0,
  }
  await page.route('**/api/chats/stream?**', route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: 0\nevent: batch\ndata: ${JSON.stringify({
      events: [],
      state: {
        run: null,
        chat: null,
        chats: [quota],
        artifacts: [],
      },
      reset: true,
      more: false,
    })}\n\n`,
  }))
  await signIn(page)
  const waiting = filList(page)
  const row = waiting.locator(`[data-fil-key="chat:${chat.id}"]`)
  await expect(row.getByText('Waiting for quota', { exact: true })).toBeVisible()
  await expect(row).toHaveAttribute('data-fil-kind', 'waiting')
  await expect(page.locator('[data-fil-kind=running]')).toHaveCount(0)
})

test('exclusive suspension stays live and suppresses working indicators until release', async ({ page, workspace }) => {
  test.setTimeout(90000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Keep watching the build. fixture:chat-hang' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).run?.status, { timeout: 30000 }).toBe('running')
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  const runId = detail.run.id
  workspace.service.store.updateRun(runId, {
    suspendedByExclusive: {
      id: randomUUID(),
      nodeId: randomUUID(),
      ownerRunId: randomUUID(),
      reason: 'Compile the emulator image',
      state: 'acquired',
      createdAt: Date.now(),
      expiresAt: Date.now() + 60000,
      waitUntil: Date.now() + 60000,
      pausedRunIds: [runId],
      minimumAvailableMemoryMiB: 0,
    },
  })
  try {
    await signIn(page)
    const live = filList(page)
    await expect(live.getByText('Suspended for exclusive work', { exact: true })).toBeVisible()
    await expect(live.getByText('Working', { exact: true })).toHaveCount(0)
    await expect(live.locator('.avatar-orbit')).toHaveCount(0)
    await live.locator(`[data-fil-key="chat:${chat.id}"]`).click()
    await expect(page.getByRole('region', { name: 'Activity output' }).getByText('Suspended for exclusive work.')).toBeVisible()
    await expect(page.locator('.agent-working')).toHaveCount(0)
    // The header names the suspension and stops the avatar's ring.
    await expect(headerStatus(page, 'Suspended for exclusive work')).toBeVisible()
    await expect(page.locator('.chat-header .avatar-orbit').filter({ visible: true })).toHaveCount(0)
    workspace.service.store.updateRun(runId, { suspendedByExclusive: null })
    expect(workspace.service.store.run(runId)?.suspendedByExclusive ?? null).toBeNull()
    // This fixture writes from a separate process. The stream's fallback refresh is 15 seconds.
    await expect(live.getByText('Working', { exact: true })).toBeVisible({ timeout: 20000 })
    await expect(page.locator('.agent-working')).toHaveCount(1)
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
    await workspace.api(`/api/chats/${chat.id}`, 'DELETE', { confirm: true })
  }
})

test('the Fil, sidebar and shortcuts lead through the workspace', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  const { chat, audit } = await seed(workspace)
  await signIn(page)

  const forYou = filList(page)
  await expect(forYou.getByText('Nightly security audit', { exact: true })).toBeVisible()
  await expect(forYou.getByText('Failed', { exact: true })).toBeVisible()
  await forYou.getByRole('button', { name: 'More actions for “Nightly security audit”' }).click()
  await expect(page.getByRole('menuitem', { name: 'Snooze until…', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  const live = filList(page)
  await expect(live.getByText('Working', { exact: true })).toBeVisible()
  await expect(live.locator('[data-fil-kind=running]')).toHaveCount(1)
  const fil = page.getByRole('link', { name: 'Fil', exact: true })
  await expect(fil).toHaveAttribute('aria-current', 'page')
  await expect(page.getByRole('heading', { level: 1 })).toHaveCount(1)
  await expectSingleScroll(page)
  await capture(page, testInfo, 'signal-fil-desktop')

  // Clicking "at work" clears an active filter so the Running section is revealed.
  await page.getByRole('button', { name: 'Filter the Fil', exact: true }).click()
  await page.getByLabel('Filter conversations', { exact: true }).fill('Nightly security audit')
  await expect(live.locator('[data-fil-section="running"]')).toHaveCount(0)
  await page.getByTestId('fil-at-work').click()
  await expect(live.locator('[data-fil-section="running"]')).toBeVisible()

  // J focuses the first item's open button and Enter opens its conversation beside the Fil.
  await page.keyboard.press('j')
  await expect(forYou.getByRole('button', { name: 'Open “Nightly security audit”', exact: true })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(workspacePath(`/chats/${audit.slug}`))
  await showWholeFil(page)
  await expect(forYou.locator('[aria-current="page"]')).toContainText('Nightly security audit')
  await expect(page.getByRole('heading', { name: 'Nightly security audit' })).toBeVisible()
  await expectSingleScroll(page)

  // G chords move between the Fil, Rules and Settings.
  await page.keyboard.press('g')
  await page.keyboard.press('r')
  await expect(page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })).toBeVisible()
  await page.keyboard.press('g')
  await page.keyboard.press('s')
  await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 1 })).toBeVisible()
  const sections = page.getByRole('navigation', { name: 'Settings sections' })
  await expect(sections.getByRole('link', { name: 'Account', exact: true })).toHaveAttribute('aria-current', 'page')
  await expect(sections.getByRole('link', { name: 'Agents', exact: true })).toBeVisible()
  await expect(page.getByRole('navigation', { name: 'Workspace navigation' })).toHaveCount(0)
  await capture(page, testInfo, 'signal-settings-desktop')
  await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })).toBeVisible()
  // Legacy G A chord still opens Settings, and narrow desktops switch Rules to a full-width list + sheet.
  const desktopViewport = page.viewportSize()!
  await page.setViewportSize({ width: 920, height: 900 })
  await expect(page.getByRole('region', { name: 'Selected rule', exact: true })).toHaveCount(0)
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
  await page.setViewportSize(desktopViewport)
  await page.keyboard.press('g')
  await page.keyboard.press('a')
  await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 1 })).toBeVisible()
  await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })).toBeVisible()

  await page.keyboard.press('Shift+Slash')
  const shortcuts = page.getByRole('dialog', { name: 'Keyboard shortcuts' })
  await expect(shortcuts.getByText('Search and run commands', { exact: true })).toBeVisible()
  await capture(page, testInfo, 'signal-shortcuts-desktop')
  await page.keyboard.press('Escape')
  await expect(shortcuts).toHaveCount(0)

  // The palette finds conversations and commands (with one Settings entry) and acts on them directly.
  await page.keyboard.press('Control+k')
  const palette = page.getByRole('dialog', { name: 'Search and commands' })
  await expect(palette).toBeVisible()
  await page.keyboard.type('settings')
  await expect(palette.getByRole('option', { name: /\bSettings\b/ })).toHaveCount(1)
  await palette.getByRole('combobox', { name: 'Search', exact: true }).fill('nightly')
  // What needs the user ranks first; the matching conversation can be opened here.
  await expect(palette.getByRole('option').first()).toContainText('Nightly security audit')
  await capture(page, testInfo, 'signal-palette-desktop')
  await palette.getByRole('option').first().click()
  await expect(palette).toHaveCount(0)
  await expect(page).toHaveURL(workspacePath(`/chats/${audit.slug}`))

  // The conversation keeps the Fil beside it and names the agent's live step.
  await page.keyboard.press('g')
  await page.keyboard.press('f')
  await live.getByRole('button', { name: /^Open “Keep watching the build/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${chat.slug}`))
  await expect(filList(page).locator('[aria-current="page"]')).toBeVisible()
  const working = page.locator('.agent-working')
  await expect(working).toBeVisible({ timeout: 20000 })
  await expect(working).toHaveAttribute('aria-live', 'polite')
  await expect(page.locator('.chat-page .avatar-orbit').filter({ visible: true })).toHaveCount(1)
  await expectSingleScroll(page)
  await capture(page, testInfo, 'signal-conversation-desktop')

  // R focuses the reply field, Escape leaves it and C starts a new conversation.
  await page.keyboard.press('r')
  await expect(page.getByRole('textbox', { name: 'Message' })).toBeFocused()
  await page.keyboard.press('Escape')
  await page.keyboard.press('c')
  await expect(page).toHaveURL(workspacePath('/chats'))
  await expect(page.getByRole('heading', { name: 'What are we building?' })).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Message' })).toBeFocused()
  // Free the runner for the next journey in this worker.
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
})

test('phones use the floating dock and read conversations full screen', async ({ page, workspace }, testInfo) => {
  test.setTimeout(120000)
  const { chat, audit } = await seed(workspace)
  await page.setViewportSize({ width: 390, height: 844 })
  await signIn(page)
  const dock = page.getByRole('navigation', { name: 'Quick navigation' })
  await expect(dock).toBeVisible()
  await expect(page.getByRole('navigation', { name: 'Workspace navigation' })).toBeHidden()
  await expect(filList(page).getByText('Nightly security audit', { exact: true }).first()).toBeVisible()
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
  await expectSingleScroll(page)
  await capture(page, testInfo, 'signal-fil-mobile')

  await dock.getByRole('link', { name: 'Rules' }).click()
  await expect(page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })).toBeVisible()
  await dock.getByRole('link', { name: 'Settings' }).click()
  await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 1 })).toBeVisible()
  await expect(page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Runs' })).toBeVisible()
  await capture(page, testInfo, 'signal-settings-mobile')
  await dock.getByRole('link', { name: 'Fil' }).click()

  await page.locator(`[data-fil-key="chat:${chat.id}"]`).getByRole('button', { name: /^Open “/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${chat.slug}`))
  await expect(dock).toHaveCount(0)
  await expect(page.locator('.agent-working')).toBeVisible()
  await capture(page, testInfo, 'signal-conversation-mobile')
  await page.getByRole('link', { name: 'Back to the Fil' }).click()
  await expect(page).toHaveURL(workspacePath('/'))
  await expect(dock).toBeVisible()

  // A failed conversation opens full screen from the Fil and returns to it.
  // Earlier journeys in this worker seeded the same mission name; open this journey's own card.
  await page.locator(`[data-fil-key="chat:${audit.id}"]`).getByRole('button', { name: 'Open “Nightly security audit”' }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${audit.slug}`))
  await expect(dock).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Nightly security audit' })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Fil', exact: true })).toBeHidden()
  await capture(page, testInfo, 'signal-fil-mission-mobile')
  await page.getByRole('link', { name: 'Back to the Fil' }).click()
  await expect(page).toHaveURL(workspacePath('/'))
  await expect(dock).toBeVisible()
  // Free the runner for the next journey in this worker.
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
})

isolatedWorkspaceTest('snoozing a blocked conversation clears attention until it is restored', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.store.put('chats', { id: chat.id, title: 'Review is blocked' })
  const run = workspace.service.chatRun(chat.id, 'Review is blocked')
  workspace.service.store.updateRun(run.id, {
    outcome: {
      status: 'blocked',
      waitingOn: 'external',
      reason: 'Waiting for CI',
      evidence: [],
      reportedAt: Date.now(),
    },
  })
  await expect.poll(async () => workspace.api(`/api/chats/${chat.id}`), { timeout: 20000 }).toMatchObject({
    status: 'succeeded',
    title: 'Review is blocked',
    outcome: { status: 'blocked' },
  })
  await signIn(page)
  const row = page.locator(`[data-fil-key="chat:${chat.id}"]`)
  await expect(row).toContainText('Blocked')
  await row.getByRole('button', { name: /^More actions/ }).click()
  await page.getByRole('menuitem', { name: 'Snooze until…' }).click()
  await page.getByRole('button', { name: 'Snooze', exact: true }).click()
  await expect(row).toHaveAttribute('data-fil-kind', 'snoozed')
  await expect.poll(async () => (await workspace.api('/api/chats')).find((entry: any) => entry.id === chat.id).snoozedUntil).toBeGreaterThan(Date.now())
  await row.getByRole('button', { name: /^More actions/ }).click()
  await page.getByRole('menuitem', { name: 'Restore' }).click()
  await expect(row).toHaveAttribute('data-fil-kind', 'review')

  await row.getByRole('button', { name: /^Mark .* as read$/ }).click()
  await expect.poll(async () => (await workspace.api('/api/chats')).find((entry: any) => entry.id === chat.id).unread).toBe(false)
  await showWholeFil(page)
  await row.getByRole('button', { name: /^More actions/ }).click()
  await page.getByRole('menuitem', { name: 'Snooze until…' }).click()
  await page.getByRole('button', { name: 'Snooze', exact: true }).click()
  await expect(row).toHaveAttribute('data-fil-kind', 'snoozed')
  const snoozed = (await workspace.api('/api/chats')).find((entry: any) => entry.id === chat.id)
  await workspace.api('/api/reads', 'POST', {
    items: [{ target: { kind: 'chat', chatId: chat.id }, finishedAt: snoozed.readAt }],
  })
  const unread = (await workspace.api('/api/chats')).find((entry: any) => entry.id === chat.id)
  expect(unread.snoozedUntil).toBe(snoozed.snoozedUntil)
  await row.getByRole('button', { name: /^More actions/ }).click()
  await page.getByRole('menuitem', { name: 'Mark as read' }).click()
  await expect(row).not.toHaveAttribute('data-fil-kind', 'snoozed')

  await row.getByRole('button', { name: /^More actions/ }).click()
  await page.getByRole('menuitem', { name: 'Snooze until…' }).click()
  const snooze = page.getByRole('dialog', { name: 'Snooze conversation', exact: true })
  const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
  await expect(snooze).toBeVisible()
  await page.keyboard.press('Control+k')
  await expect(palette).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(snooze).toBeVisible()
  await page.keyboard.press('Control+k')
  await expect(palette.getByRole('combobox', { name: 'Search', exact: true })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(workspacePath('/chats'))
  await expect(snooze).toHaveCount(0)
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeFocused()
  await expect(row).not.toHaveAttribute('data-fil-kind', 'snoozed')
})

test('opening a returned reminder acknowledges an idle conversation', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const item = async () => (await workspace.api('/api/chats')).find((entry: any) => entry.id === chat.id)
  const observed = await item()
  await workspace.api('/api/snoozes', 'POST', {
    chatId: chat.id,
    action: { kind: 'snooze', finishedAt: observed.updatedAt, until: Date.now() + 60000 },
  })
  await workspace.api('/api/snoozes', 'POST', { chatId: chat.id, action: { kind: 'restore' } })
  await expect.poll(async () => (await item()).unread).toBe(true)
  await signIn(page)
  const row = page.locator(`[data-fil-key="chat:${chat.id}"]`)
  await expect(row).toHaveAttribute('data-unread', '')
  await expect(row).toContainText('Snooze ended')
  await row.getByRole('button', { name: /^Open “/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${chat.slug}`))
  await expect.poll(async () => (await item()).unread, { timeout: 20000 }).toBe(false)
})
