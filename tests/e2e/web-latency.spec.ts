import type { Page, TestInfo } from '@playwright/test'
import { randomUUID } from 'node:crypto'
import { writeFile } from 'node:fs/promises'
import process from 'node:process'
import { MAIN_AGENT_ID } from '../../packages/contracts/constants'
import {
  expect,
  openAgentSection,
  openChatDetails,
  signIn,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { filList, showWholeFil } from './navigation'
import { rulesFixture } from './rules-fixture'

test('the Fil reaches the entire list and retains offscreen focus', async ({ workspace, page }) => {
  workspace.service.seedConversations(1000)
  await page.goto(workspacePath('/'))
  await signIn(page)
  await expect(filList(page).locator('section').first()).toBeVisible({ timeout: 30000 })
  await showWholeFil(page)
  const list = filList(page)
  const rows = list.locator('[data-fil-key]')
  await expect(list.getByRole('button', { name: 'Recent 1000' })).toBeVisible()
  expect(await rows.count()).toBeLessThan(50)
  const first = list.getByRole('button', { name: 'Open “Performance fixture 00000”' })
  const last = list.getByRole('button', { name: 'Open “Performance fixture 00999”' })
  await first.focus()
  await list.evaluate(list => list.scrollTop = list.scrollHeight)
  await expect(last).toBeInViewport()
  await expect(first).toBeFocused()
  await workspace.api('/api/chats', 'POST', {})
  await expect(list.getByRole('button', { name: 'Recent 1001' })).toBeVisible()
  await expect(last).toBeInViewport()
  await expect(first).toBeFocused()
  await last.press('k')
  const previous = list.getByRole('button', { name: 'Open “Performance fixture 00998”' })
  await expect(previous).toBeFocused()
  await expect(previous).toBeInViewport()
  await page.getByRole('button', { name: 'Filter the Fil' }).click()
  const filter = page.getByLabel('Filter conversations')
  await filter.fill('00500')
  await expect(rows).toHaveCount(1)
  await expect(rows).toContainText('Performance fixture 00500')
  await filter.fill('')
  await expect(first).toBeInViewport()
  expect(await rows.count()).toBeLessThan(50)
})

test('a direct conversation starts account reads before the route finishes loading', async ({ workspace, page }) => {
  const message = 'Waiting for the chat module'
  const chat = workspace.service.queueChat({}, message, message)
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
  await page.goto(workspacePath('/'))
  await signIn(page)

  let held = false
  let release!: () => void
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  await page.route('**/assets/Chats-*.js', async (route) => {
    held = true
    await gate
    await route.continue()
  })
  const reads: string[] = []
  page.on('request', (request) => {
    const path = new URL(request.url()).pathname
    if (path === '/api/account/session' || path === '/api/account/options')
      reads.push(path)
  })
  try {
    await page.goto(workspacePath(`/chats/${chat.slug}`), { waitUntil: 'commit' })
    await expect.poll(() => held && reads.length === 2).toBe(true)
  }
  finally {
    release()
  }

  await expect(page.locator('.activity-message').filter({ hasText: message }).first()).toBeVisible()
  expect(reads.toSorted()).toEqual(['/api/account/options', '/api/account/session'])
})

test('idle routes load ahead and Rules refreshes its previous list in the background', async ({ workspace, page }) => {
  const { definition } = await rulesFixture(workspace)
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await signIn(page)
  await expect.poll(() => page.evaluate(() => {
    const files = performance.getEntriesByType('resource').map(entry => new URL(entry.name).pathname)
    return ['Rules', 'Settings'].every(name => files.some(path => path.includes(`/assets/${name}-`) && path.endsWith('.js')))
  })).toBe(true)

  const rules = page.locator('.sidebar [data-responsive-nav="/rules"]')
  const list = page.getByTestId('rules')
  await rules.click()
  await expect(list).toContainText('No rules yet')
  await page.locator('.sidebar [data-responsive-nav="/chats"]').click()
  await expect(list).toHaveCount(0)
  await workspace.api('/api/hook-rules', 'POST', { definition, enabled: false })

  let release!: () => void
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  await page.route('**/hook-rules', async (route) => {
    await gate
    await route.continue()
  })
  try {
    const refreshing = page.waitForRequest('**/hook-rules')
    await rules.click()
    await refreshing
    await expect(list).toContainText('No rules yet')
  }
  finally {
    release()
  }

  await expect(list).toContainText(definition.name)
})

for (const late of [false, true]) {
  test(`phone keyboard return mounts a distant deep link (late list: ${late})`, async ({ page, workspace }) => {
    workspace.service.seedConversations(120)
    const chat = (await workspace.api('/api/chats')).find((item: { title: string }) => item.title === 'Performance fixture 00110')
    await page.setViewportSize({ width: 390, height: 844 })
    await page.addInitScript(() => localStorage.setItem('cairn.fil.collapsed.recent', '0'))
    const gate = Promise.withResolvers<void>()
    if (late) {
      await useRelayForHttpMocks(page)
      await page.route('**/api/chats/**/stream?**', async (route) => {
        await gate.promise
        await route.continue()
      })
    }

    try {
      await page.goto(workspacePath(`/chats/${chat.slug || chat.id}`))
      await signIn(page)
      if (!late)
        await expect(page.locator('[data-fil-section="recent"]')).toBeAttached()
      await page.getByRole('button', { name: 'Conversations', exact: true }).press('Enter')
      const back = page.getByRole('link', { name: 'Back to the Fil', exact: true })
      await back.press('Enter')
      await expect(page).toHaveURL(workspacePath('/'))
    }
    finally {
      gate.resolve()
    }

    const row = filList(page).getByRole('button', { name: 'Open “Performance fixture 00110”' })
    await expect(row).toBeFocused()
    await expect(row).toBeInViewport({ ratio: 1 })
  })
}

for (const modal of ['Snooze conversation', 'Search and commands']) {
  test(`${modal} returns focus to a Fil row after a shorter resize`, async ({ page, workspace }) => {
    workspace.service.seedConversations(120)
    await page.setViewportSize({ width: 1440, height: 1600 })
    await page.goto(workspacePath('/'))
    await signIn(page)
    await showWholeFil(page)
    const more = filList(page).getByRole('button', { name: 'More actions for “Performance fixture 00018”', exact: true })
    await expect(more).toBeInViewport()
    if (modal === 'Snooze conversation') {
      await more.click()
      await page.getByRole('menuitem', { name: 'Snooze until…', exact: true }).click()
    }
    else {
      await more.press('Control+k')
    }

    const dialog = page.getByRole('dialog', { name: modal, exact: true })
    await expect(dialog).toBeVisible()
    await page.setViewportSize({ width: 1440, height: 700 })
    await expect(page.locator('[data-fil-key]').filter({ hasText: 'Performance fixture 00020' })).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)
    await expect(more).toBeFocused()
    await expect(more).toBeInViewport()
  })
}

test('Installation previews the version while refreshing clients and audit from scratch', async ({ workspace, page }) => {
  await useRelayForHttpMocks(page)
  const settings = await workspace.api('/api/settings')
  const gate = Promise.withResolvers<void>()
  let refresh = false
  const requests: string[] = []
  await page.route(/\/(api\/settings|tokens|api\/audit)$/, async (route) => {
    const next = refresh
    const path = new URL(route.request().url()).pathname
    if (next) {
      requests.push(path.split('/').at(-1)!)
      await gate.promise
    }

    const label = next ? 'Current' : 'Previous'
    if (path.endsWith('/settings'))
      return route.fulfill({ json: { ...settings, version: `${label} version` } })
    if (path.endsWith('/tokens'))
      return route.fulfill({ json: [{ id: 'one', label: `${label} client`, scopes: ['read'] }] })
    await route.fulfill({ json: { entries: [{ id: 'one', action: `${label} audit`, createdAt: Date.now() }] } })
  })

  await page.goto(workspacePath('/settings/installation'))
  await signIn(page)
  const sections = page.getByRole('navigation', { name: 'Settings sections' })
  for (const field of ['version', 'client', 'audit'])
    await expect(page.getByText(`Previous ${field}`, { exact: true })).toBeVisible()
  await sections.getByRole('link', { name: 'Account', exact: true }).click()
  await expect(page.getByText('Previous version')).toHaveCount(0)
  refresh = true
  try {
    const started = page.waitForRequest('**/api/settings')
    await sections.getByRole('link', { name: 'Installation', exact: true }).click()
    await started
    await expect(page.getByText('Previous version')).toBeVisible()
    await expect(page.getByText('Loading clients…')).toBeVisible()
    await expect(page.getByText(/Previous (client|audit)/)).toHaveCount(0)
  }
  finally {
    gate.resolve()
  }

  for (const field of ['version', 'client', 'audit'])
    await expect(page.getByText(`Current ${field}`, { exact: true })).toBeVisible()
  await expect(page.getByText('Previous version')).toHaveCount(0)
  expect(requests.toSorted()).toEqual(['audit', 'settings', 'tokens'])
})

test('committing a delayed list keeps a title saved after the conversation opened', async ({ workspace, page }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const detail = workspace.service.chats.detail(chat.id)
  await useRelayForHttpMocks(page)
  const gate = Promise.withResolvers<void>()
  let opening = true
  await page.route('**/api/chats/**/stream?**', async (route) => {
    const first = opening
    opening = false
    if (!first)
      await gate.promise
    const state = {
      chat: detail,
      execution: null,
      artifacts: [],
      ...(first ? { listPending: true } : { listCount: 1 }),
    }
    const rows = first ? '' : `event: list-page\ndata: ${JSON.stringify([chat])}\n\n`
    await route.fulfill({
      contentType: 'text/event-stream',
      body: `${rows}id: 0\nevent: batch\ndata: ${JSON.stringify({
        events: [],
        state,
        reset: first,
        more: false,
      })}\n\n`,
    })
  })
  const header = page.locator('.chat-header').getByRole('heading')
  try {
    await page.goto(workspacePath(`/chats/${chat.slug || chat.id}`))
    await signIn(page)
    await (await openChatDetails(page)).action('Rename conversation').click()
    const title = page.getByRole('dialog', { name: 'Rename conversation' }).getByRole('textbox', { name: 'Title' })
    await title.fill('Saved before the Fil arrived')
    await title.press('Enter')
    await expect(header).toHaveText('Saved before the Fil arrived')
  }
  finally {
    gate.resolve()
  }

  await showWholeFil(page)
  await expect(filList(page).locator(`[data-fil-key="chat:${chat.id}"]`)).toBeAttached()
  await expect(header).toHaveText('Saved before the Fil arrived')
})

test('a delegated task stays visible while its list entry is pending', async ({ workspace, page }) => {
  const parent = workspace.service.queueChat({}, 'Review the queue', 'Review the queue')
  await expect.poll(() => workspace.service.chats.detail(parent.id).execution?.status).toBe('succeeded')
  workspace.service.store.event(parent.id, 'chat.delegated', '', {
    chatId: randomUUID(),
    title: 'Review on another coding agent',
    agentId: MAIN_AGENT_ID,
    agentName: 'Reviewer',
    provider: 'codex',
    model: 'gpt-fixture-mini',
    task: 'Review the queue.',
  })
  const chat = workspace.service.chats.detail(parent.id)
  const events = workspace.service.store.events(parent.id)
  const state = {
    chat,
    execution: chat.execution,
    artifacts: [],
    listPending: true,
  }
  await useRelayForHttpMocks(page)
  await page.route('**/api/chats/**/stream?**', route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: ${events.at(-1)!.id}\nevent: batch\ndata: ${JSON.stringify({
      events,
      state,
      reset: true,
      more: false,
    })}\n\n`,
  }))
  await page.goto(workspacePath(`/chats/${parent.id}`))
  await signIn(page)
  const team = page.getByTestId('subagent-team')
  await expect(team.getByRole('link')).toContainText('Checking conversation status')
  await expect(team).not.toContainText('Conversation deleted')
  await expect(team).not.toContainText('stopped')
})

test('the conversation has its current Plan setting while the Fil is still loading', async ({ workspace, page }) => {
  const chat = await workspace.api('/api/chats', 'POST', { agentId: MAIN_AGENT_ID })
  await useRelayForHttpMocks(page)
  const opening = {
    events: [],
    state: {
      chat: workspace.service.chats.detail(chat.id),
      execution: null,
      artifacts: [],
      planTurnsEnabled: true,
      listPending: true,
    },
    reset: true,
    more: false,
  }
  await page.route('**/api/chats/**/stream?**', route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: 0\nevent: batch\ndata: ${JSON.stringify(opening)}\n\n`,
  }))
  await page.goto(workspacePath(`/chats/${chat.slug || chat.id}`))
  await signIn(page)
  const plan = page.getByRole('button', { name: 'Plan first', exact: true })
  await plan.click({ timeout: 7000 })
  await expect(plan).toHaveAttribute('aria-pressed', 'true')
  await expect(filList(page).locator('[data-fil-key]')).toHaveCount(0)
})

test('a focused row moving to Running leaves the distant viewport in place', async ({ workspace, page }) => {
  workspace.service.seedConversations(120)
  const chat = (await workspace.api('/api/chats')).find((item: { title: string }) => item.title === 'Performance fixture 00000')
  await page.goto(workspacePath('/'))
  await signIn(page)
  await showWholeFil(page)
  const list = filList(page)
  const first = list.getByRole('button', { name: 'Open “Performance fixture 00000”' })
  const last = list.getByRole('button', { name: 'Open “Performance fixture 00119”' })
  await first.focus()
  await list.evaluate(list => list.scrollTop = list.scrollHeight)
  await expect(last).toBeInViewport()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Keep working. fixture:chat-hang' })
  await expect(list.getByRole('region', { name: 'At work', exact: true }).locator('[data-fil-control="open"]')).toBeFocused()
  await expect(last).toBeInViewport()
})

test('a saved rule cannot be enabled before a successful list refresh', async ({ workspace, page }) => {
  const { definition } = await rulesFixture(workspace)
  await workspace.api('/api/hook-rules', 'POST', { definition, enabled: false })
  await useRelayForHttpMocks(page)
  // Phones switch a rule from the list itself.
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/'))
  await signIn(page)
  const rules = page.locator('.dock [data-responsive-nav="/rules"]')
  const toggle = page.getByTestId('rules').getByRole('switch', { name: `Enable ${definition.name}` })
  await rules.click()
  await expect(toggle).toBeEnabled()
  await page.locator('.dock [data-responsive-nav="/settings"]').click()
  await expect(toggle).toHaveCount(0)

  const gate = Promise.withResolvers<void>()
  await page.route('**/hook-rules', async (route) => {
    await gate.promise
    await route.fulfill({ status: 400, json: { error: 'Refresh unavailable' } })
  })
  try {
    const refreshing = page.waitForRequest('**/hook-rules')
    await rules.click()
    await refreshing
    await expect(toggle).toBeVisible()
    await expect(toggle).toBeDisabled()
  }
  finally {
    gate.resolve()
  }

  await expect(page.getByText('Refresh unavailable')).toBeVisible()
  await expect(toggle).toBeDisabled()
  await page.unroute('**/hook-rules')
  await page.locator('.dock [data-responsive-nav="/settings"]').click()
  await expect(toggle).toHaveCount(0)
  await rules.click()
  await expect(toggle).toBeEnabled()
})

test('agent switches keep their styles when idle route stylesheets are unavailable', async ({ page }) => {
  // Vite marks a stylesheet as seen before it finishes loading. An idle
  // failure must not leave the next route with an unstyled control.
  await page.route('**/assets/UiSwitch-*.css', route => route.abort())
  const preloaded = page.waitForEvent('requestfinished', request => /\/assets\/Settings-.*\.js$/.test(request.url()))
  await page.goto(workspacePath('/agents'))
  await signIn(page)
  await preloaded
  await page.getByRole('link', { name: 'New agent', exact: true }).click()
  await openAgentSection(page, 'Elevated rights')
  const power = page.getByRole('switch', { name: 'Manage this installation', exact: true })
  await expect(power).toHaveCSS('width', '38px')
})

test('a failed idle js import only offers recovery on navigation', async ({ page }) => {
  await page.addInitScript(() => {
    window.addEventListener('vite:preloadError', () => {
      requestAnimationFrame(() => {
        document.documentElement.dataset.preloadFailed = 'true'
      })
    })
  })
  await page.route('**/assets/Rules-*.js', route => route.abort())
  const failed = page.waitForEvent('requestfailed', request => request.url().includes('/assets/Rules-') && request.url().endsWith('.js'))
  await page.goto(workspacePath('/'))
  await signIn(page)
  await failed
  await expect(page.locator('html')).toHaveAttribute('data-preload-failed', 'true')
  const recovery = page.getByRole('button', { name: 'Reload Cairn' })
  await expect(recovery).toHaveCount(0)
  await page.locator('.sidebar [data-responsive-nav="/rules"]').click()
  await expect(recovery).toBeVisible()
})

// Capture the event in the page, excluding the automation round trip. A task
// queued during the first matching frame runs after layout and paint.
interface Target {
  selector: string
  text?: string
  path?: string
  exactCount?: number
}

function timeDestination({ target, event }: { target: Target, event?: 'click' | 'input' }) {
  const start = (input?: Event) => {
    const at = input?.timeStamp ?? 0

    function visible(node: HTMLElement) {
      if (!node.checkVisibility({ opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: true }))
        return false
      const rect = node.getBoundingClientRect()
      const left = Math.max(0, rect.left)
      const right = Math.min(innerWidth, rect.right)
      const top = Math.max(0, rect.top)
      const bottom = Math.min(innerHeight, rect.bottom)
      if (right <= left || bottom <= top)
        return false
      return node.contains(document.elementFromPoint((left + right) / 2, (top + bottom) / 2))
    }

    function frame() {
      const nodes = [...document.querySelectorAll<HTMLElement>(target.selector)]
      const ready = (target.exactCount === undefined || nodes.length === target.exactCount)
        && (!target.path || location.pathname.endsWith(target.path))
        && nodes.some(node => (!target.text || node.textContent?.includes(target.text)) && visible(node))
      if (!ready) {
        requestAnimationFrame(frame)
        return
      }

      setTimeout(() => performance.measure('destination', { start: at, end: performance.now() }))
    }

    requestAnimationFrame(frame)
  }

  performance.clearMeasures('destination')
  if (event)
    document.addEventListener(event, start, { once: true, capture: true })
  else
    start()
}

async function duration(page: Page) {
  await page.waitForFunction(() => performance.getEntriesByName('destination').length, undefined, { timeout: 10000 })
  return page.evaluate(() => performance.getEntriesByName('destination')[0]!.duration)
}

async function measure(page: Page, selector: string, target: Target, input?: string) {
  const event: 'click' | 'input' = input === undefined ? 'click' : 'input'
  await page.evaluate(timeDestination, { target, event } as const)
  const control = page.locator(selector)
  if (input === undefined)
    await control.click({ timeout: 5000 })
  else
    await control.fill(input, { timeout: 5000 })
  return duration(page)
}

const local = { p50: 30, p95: 100 }
const budgets = {
  palette: local,
  search: local,
  filter: local,
  restore: local,
  draft: local,
  rules: local,
  settings: local,
  cached: { p95: 100 },
  uncached: { p95: 300 },
  cold: { p95: 800 },
}

type Action = keyof typeof budgets

const samples = 20

async function report(info: TestInfo, size: number, series: Map<Action, number[]>) {
  const path = info.outputPath('latency.json')
  await writeFile(path, JSON.stringify(Object.fromEntries(series)))
  await info.attach('latency-ms', { path, contentType: 'application/json' })
  for (const action of series.keys()) {
    const times = series.get(action)!.sort((a, b) => a - b)
    expect(times.length).toBe(samples)
    const budget = budgets[action]
    const p50 = times[Math.ceil(samples * 0.50) - 1]!
    const p95 = times[Math.ceil(samples * 0.95) - 1]!
    process.stdout.write(`${JSON.stringify({
      size,
      action,
      p50,
      p95,
    })}\n`)
    if ('p50' in budget)
      expect.soft(p50, action).toBeLessThan(budget.p50)
    expect.soft(p95, action).toBeLessThan(budget.p95)
  }
}

for (const size of [100, 1000, 10000]) {
  test(`web latency with ${size} conversations`, async ({ page, workspace }, info) => {
    test.skip(process.env.CAIRN_MEASURE_WEB !== '1', 'Run with CAIRN_MEASURE_WEB=1 and one worker.')
    test.setTimeout(300000)
    const series = new Map<Action, number[]>()

    function record(action: Action, elapsed: number) {
      const times = series.get(action) ?? []
      times.push(elapsed)
      series.set(action, times)
    }

    const conversations = []
    for (let i = 0; i < samples; i++) {
      const message = `Read performance sample #${100 + i}`
      const chat = workspace.service.queueChat({}, message, message)
      conversations.push({ id: chat.id, message })
    }

    for (const chat of conversations)
      await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status, { timeout: 60000 }).toBe('succeeded')
    workspace.service.seedConversations(size - conversations.length)
    await page.goto(workspacePath('/'))
    await signIn(page)
    await expect(filList(page).locator('section').first()).toBeVisible({ timeout: 30000 })
    await showWholeFil(page)
    const list = filList(page)
    await expect(list.getByRole('button', { name: `Recent ${size}`, exact: true })).toBeVisible({ timeout: 15000 })
    const filter = '#fil-search input'
    const row = '[data-fil-key]'
    const nav = (name: string) => `.sidebar [data-responsive-nav="${name}"]`
    const open = (id: string) => `[data-fil-key="chat:${id}"] [data-fil-control="open"]`
    const output = (text: string) => ({ selector: '.activity-message', text })
    for (let i = 0; i < samples; i++) {
      await page.locator(nav('fil-filter')).click({ timeout: 5000 })
      record('filter', await measure(page, filter, { selector: row, exactCount: 1, text: 'Performance fixture 00001' }, 'fixture 00001'))
      record('restore', await measure(page, filter, { selector: row, text: 'Read performance sample' }, ''))
      await page.locator(filter).press('Escape')
      record('palette', await measure(page, nav('workspace-search'), { selector: '[data-command-palette][open] input:focus' }))
      record('search', await measure(page, '[data-command-palette] input', { selector: '#command-results [role=option]', text: 'Performance fixture 00001' }, 'fixture 00001'))
      await page.keyboard.press('Escape')
      if (await page.locator('[data-command-palette][open]').count())
        await page.keyboard.press('Escape')
      record('draft', await measure(page, nav('/chats'), { selector: 'textarea[aria-label="Message"]:enabled', path: '/chats' }))
      record('rules', await measure(page, nav('/rules'), { selector: '[data-testid=rules]', text: 'No rules yet' }))
      record('settings', await measure(page, nav('/settings'), { selector: 'main h2', text: 'Account' }))
      await page.locator(nav('back-to-cairn')).click()
      await expect(list).toBeVisible()
    }

    // Completed fixtures are the first 20 rows. Reading can reorder them.
    // Bring an unmounted destination into the window before timing its click.
    async function locate(id: string) {
      const selector = open(id)
      if (!await page.locator(selector).count()) {
        await page.mouse.move(0, 0)
        await list.evaluate(list => list.scrollTop = list.scrollTop > list.clientHeight ? 0 : list.clientHeight * 1.5)
        await expect(page.locator(selector)).toBeAttached()
      }

      return selector
    }

    const source = () => page.evaluate(() => (performance.getEntriesByName('cairn:conversation-source')[0] as PerformanceMark)?.detail)
    for (const chat of conversations.toReversed()) {
      record('uncached', await measure(page, await locate(chat.id), output(chat.message)))
      expect(await source()).toBe('uncached')
    }

    for (let i = 0; i < samples; i++) {
      const chat = conversations[i % 2 + 1]!
      record('cached', await measure(page, await locate(chat.id), output(chat.message)))
      expect(await source()).toBe('cached')
    }

    expect(series.size).toBe(Object.keys(budgets).length - 1)
    await report(info, size, series)
  })

  test(`cold start with ${size} conversations`, async ({ page, workspace, browser }, info) => {
    test.skip(process.env.CAIRN_MEASURE_WEB !== '1', 'Run with CAIRN_MEASURE_WEB=1 and one worker.')
    test.setTimeout(180000)
    const message = 'Cold document navigation'
    const chat = workspace.service.queueChat({}, message, message)
    await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
    workspace.service.seedConversations(size - 1)
    await page.goto(workspacePath('/'))
    await signIn(page)
    const times: number[] = []
    const cookies = await page.context().cookies()
    await page.close()
    for (let i = 0; i < samples; i++) {
      const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' })
      try {
        await context.addCookies(cookies)
        const cold = await context.newPage()
        await cold.addInitScript(timeDestination, { target: { selector: '.activity-message', text: message } })
        await cold.goto(workspace.url + workspacePath(`/chats/${chat.slug}`))
        times.push(await duration(cold))
        // Let this subscription finish its list before the next navigation.
        // Closing at first paint would stack abandoned server reads.
        await expect(filList(cold).getByRole('button', { name: `Recent ${size}`, exact: true })).toBeVisible({ timeout: 30000 })
      }
      finally { await context.close() }
    }

    await report(info, size, new Map([['cold', times]]))
  })
}

test('scrolling refreshes timestamps after a time zone change without new messages', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const messageId = randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: messageId, text: 'Time zone change' })
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
  workspace.service.store.seedEvents(chat.id, Array.from({ length: 30 }, (_, i) => ({
    type: 'item.completed',
    text: `Time sample ${i}`,
    payload: { item: { id: `reply-${i}`, type: 'agent_message', text: `Time sample ${i}` } },
  })))
  workspace.service.store.updateRun(chat.id, {
    outcome: {
      status: 'blocked',
      reason: 'Waiting for review',
      evidence: [],
      reportedAt: Date.now(),
      messageId,
    },
  })

  const session = await page.context().newCDPSession(page)
  await session.send('Emulation.setTimezoneOverride', { timezoneId: 'UTC' })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await signIn(page)
  const feed = page.locator('.activity-scroll')
  const time = feed.locator('.activity-message time').last()
  await expect(time).toBeInViewport()
  const outcome = feed.getByRole('region', { name: 'Task outcome' })
  await outcome.getByRole('button', { name: 'View details' }).click()
  const reported = outcome.locator('time')
  await expect(reported).toBeVisible()
  await feed.evaluate(element => element.scrollTop = element.clientHeight)
  await expect(page.getByRole('button', { name: 'Latest messages' })).toHaveCSS('opacity', '1')
  const previous = await time.getAttribute('title')

  await session.send('Emulation.setTimezoneOverride', { timezoneId: 'Europe/Paris' })
  const expected = await time.evaluate(element => new Date(element.getAttribute('datetime')!).toLocaleString())
  const expectedReport = await reported.evaluate(element => new Date(element.getAttribute('datetime')!).toLocaleString())
  expect(expected).not.toBe(previous)
  await feed.evaluate(element => element.scrollTop = 0)
  await expect(feed.locator('.activity-message').first()).toBeInViewport()
  await expect(time).toHaveAttribute('title', expected)
  await expect(reported).toHaveAttribute('title', expectedReport)
  await expect(outcome.getByRole('button', { name: 'Hide details' })).toHaveAttribute('aria-expanded', 'true')
  await session.detach()
})

if (process.env.CAIRN_MEASURE_WEB === '1' && process.env.CAIRN_SCROLL_FPS && process.env.WAYLAND_DISPLAY) {
  test.use({ launchOptions: { args: ['--ozone-platform=wayland', '--class=cairn-web-benchmark', '--wayland-app-id=cairn-web-benchmark'] } })
}

for (const width of [1440, 390]) {
  test(`transcript scroll at ${width}px`, async ({ page, workspace }, info) => {
    test.skip(process.env.CAIRN_MEASURE_WEB !== '1', 'Run with CAIRN_MEASURE_WEB=1 and one worker.')
    test.setTimeout(90000)
    await page.setViewportSize({ width, height: width === 390 ? 844 : 900 })
    const chat = await workspace.api('/api/chats', 'POST', {})
    workspace.service.chatRun(chat.id, 'Scroll measurement')
    const messages = 480
    const events = Array.from({ length: messages }, (_, i) => {
      const text = `Sample **${i}**. Inspect the changes in \`src/module-${i}.ts\` and verify the results.`
      return [
        {
          type: 'item.completed',
          text: '',
          payload: {
            item: {
              id: `tool-${i}`,
              type: 'command_execution',
              command: 'pnpm test',
              exit_code: 0,
            },
          },
        },
        { type: 'item.completed', text, payload: { item: { id: `reply-${i}`, type: 'agent_message', text } } },
      ]
    })
    workspace.service.store.seedEvents(chat.id, events.flat())
    await page.goto(workspacePath(`/chats/${chat.id}`))
    await signIn(page)
    const feed = page.locator('.activity-scroll')
    const replies = feed.locator('.activity-message')
    await expect(replies.last()).toContainText(`Sample ${messages - 1}.`)
    await expect(replies.last()).toBeInViewport()
    const initial = await replies.count()
    expect(initial).toBeLessThan(messages)

    const session = await page.context().newCDPSession(page)
    const heap = async () => {
      await session.send('HeapProfiler.collectGarbage')
      return (await session.send('Runtime.getHeapUsage')).usedSize
    }

    const before = await heap()
    const measure = (direction: 'up' | 'down' | 'idle') => feed.evaluate(async (element, { total, direction }) => {
      const frame = () => new Promise<number>(resolve => requestAnimationFrame(resolve))
      const replies = element.getElementsByClassName('activity-message')
      const frames: number[] = []
      const start = await frame()
      let previous = start
      let distance = 0
      let waitingMs = 0
      while (true) {
        const top = element.scrollTop
        const count = replies.length
        const remaining = direction === 'up' ? top : element.scrollHeight - element.clientHeight - top
        const complete = direction === 'idle' ? frames.length === 90 : remaining < 1 && count >= total
        if (complete)
          break
        if (previous - start >= 60000)
          throw new Error(`Incomplete scroll measurement for ${direction}`)

        const delta = direction === 'idle' ? 0 : Math.min(180, Math.max(0, remaining))
        if (delta) {
          element.scrollTop = direction === 'up' ? top - delta : top + delta
          distance += delta
        }

        const now = await frame()
        // Exclude stationary waits for history, keeping the frame that adds the page.
        if (direction === 'idle' || delta || replies.length !== count)
          frames.push(now - previous)
        else
          waitingMs += now - previous
        previous = now
      }

      if (!frames.length || (direction !== 'idle' && !distance))
        throw new Error(`No samples for ${direction}`)

      frames.sort((a, b) => a - b)
      return {
        distance,
        frames: frames.length,
        elapsedMs: previous - start,
        waitingMs,
        fps: frames.length * 1000 / (previous - start - waitingMs),
        p50Ms: frames[Math.ceil(frames.length / 2) - 1],
        p95Ms: frames[Math.ceil(frames.length * 0.95) - 1],
        p99Ms: frames[Math.ceil(frames.length * 0.99) - 1],
        worstMs: frames.at(-1),
        over50Ms: frames.filter(ms => ms > 50).length,
        elements: element.getElementsByTagName('*').length,
      }
    }, { total: messages, direction })

    const idle = await measure('idle')
    const metrics = await measure('up')
    const after = await heap()
    await session.detach()
    await expect(replies).toHaveCount(messages)
    await expect(feed.getByTestId('agent-actions')).toHaveCount(messages)
    await expect(replies.first()).toContainText('Sample 0.')
    await expect(replies.first()).toBeInViewport()
    const down = await measure('down')
    await expect(replies.last()).toBeInViewport()
    await feed.evaluate((element) => {
      element.scrollTop = 0
    })
    await expect(replies.first()).toBeInViewport()
    await page.getByRole('button', { name: 'Latest messages' }).click()
    await expect(replies.last()).toBeInViewport()
    const report = JSON.stringify({
      width,
      initial,
      messages,
      heapBytes: { before, after },
      idle,
      down,
      ...metrics,
    })
    await writeFile(info.outputPath('scroll.json'), report)
    process.stdout.write(`${report}\n`)

    if (process.env.CAIRN_SCROLL_FPS !== undefined) {
      const target = Number(process.env.CAIRN_SCROLL_FPS)
      expect(target).toBeGreaterThan(0)
      expect(idle.fps, 'Check the monitor refresh rate and headed browser').toBeGreaterThanOrEqual(target)
      expect(metrics.fps, 'Loading older messages').toBeGreaterThanOrEqual(target)
      expect(down.fps, 'Returning to latest messages').toBeGreaterThanOrEqual(target)
    }
  })
}
