import type { Page } from '@playwright/test'
import type { Workspace } from './fixtures'
import { Buffer } from 'node:buffer'
import { renderedOutlineContrast, renderedPlaceholderContrast, renderedTextContrast } from '../fixtures/text-contrast'
import {
  expectClearedDraftStaysCleared,
  expectEditedAccountDraftSurvivesSend,
  expectNewerProvisionalDraftSurvives,
  expectProvisionalDraftSurvivesAccount,
  fillSessionStorage,
  openAccountReturnInNewTab,
} from './account-draft-journey'
import { enableChatPlan } from './chat-plan-setup'
import {
  expect,
  expectSingleScroll,
  expectUncovered,
  isolatedWorkspaceTest,
  signIn,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import {
  expectTarget,
  filList,
  openSettings,
  sectionLink,
  showWholeFil,
  sidebar,
  signOutFromMenu,
} from './navigation'

for (const scenario of ['owner', 'member', 'provisional-session', 'provisional-quota', 'newer-draft'] as const) {
  const provisional = scenario.startsWith('provisional-')
  let title = `path-based Account returns a quota-limited Plan draft for the ${scenario}`
  if (provisional)
    title = `path-based Account returns a member's provisional Plan draft (${scenario})`
  if (scenario === 'newer-draft')
    title = 'a newer member Plan draft survives permissions loading and path-based Account return'
  isolatedWorkspaceTest(title, async ({ page, browser, workspace }) => {
    await enableChatPlan(workspace.api)
    await page.goto(workspacePath('/chats'))
    await signIn(page)

    const memberContext = scenario !== 'owner' ? await browser.newContext() : undefined
    const tab = memberContext ? await memberContext.newPage() : page
    await tab.setViewportSize({ width: 1440, height: 900 })
    let releasePermissions: (() => void) | undefined
    try {
      const workspaceUrl = new URL(workspacePath('/chats'), workspace.url).href
      let permittedAgent: string | undefined
      if (memberContext) {
        const agent = workspace.service.agent({ name: 'Research agent' })
        permittedAgent = agent.id
        await inviteDraftMember(page, tab, workspace, agent.id, `draft-member-${crypto.randomUUID()}@example.test`)
        const usable = await tab.request.get(`${workspace.url}/api/installations/${workspace.installationId}/api/usable-agents`)
        expect(await usable.json()).toEqual({ agentIds: [agent.id] })
        if (scenario === 'newer-draft') {
          await expectNewerProvisionalDraftSurvives(tab, workspaceUrl, agent.name)
          return
        }

        if (provisional) {
          await expectProvisionalDraftSurvivesAccount(tab, workspaceUrl, workspace.installationId, agent.name, scenario === 'provisional-quota')
          return
        }

        await tab.goto(workspaceUrl)
        await expectTarget(tab, 'Agent', agent.name)
      }

      const text = 'Plan a rehearsal at the old harbor'
      const composer = tab.getByRole('textbox', { name: 'Message', exact: true })
      const plan = tab.getByRole('button', { name: 'Plan first', exact: true })
      await expect(plan).toBeEnabled()
      await fillSessionStorage(tab)
      await composer.fill(text)
      await plan.click()
      await expect(plan).toHaveAttribute('aria-pressed', 'true')
      expect(await tab.evaluate(value => Object.values(sessionStorage).includes(value), text)).toBe(false)

      await sidebar(tab).getByRole('button', { name: /^Account:/ }).click()
      await tab.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
      await expect(tab.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()
      expect(new URL(tab.url()).origin).toBe(new URL(workspaceUrl).origin)
      expect(decodeURIComponent(tab.url())).not.toContain(text)

      if (permittedAgent) {
        // A fresh document returning from Account can mount the composer before access arrives.
        await useRelayForHttpMocks(tab)
        const holdPermissions = new Promise<void>(resolve => releasePermissions = resolve)
        await tab.route('**/api/usable-agents', async (route) => {
          await holdPermissions
          await route.continue()
        })
        const permissions = tab.waitForRequest('**/api/usable-agents')
        await tab.reload()
        await permissions
      }

      await tab.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
      await expect(tab).toHaveURL(workspaceUrl)
      if (permittedAgent) {
        await expect(composer).toHaveValue('')
        releasePermissions?.()
        await expectTarget(tab, 'Agent', 'Research agent')
      }

      await expect(composer).toHaveValue(text)
      await expect(plan).toHaveAttribute('aria-pressed', 'true')
      await tab.reload()
      await expect(composer).toHaveValue(text)
      await expect(plan).toHaveAttribute('aria-pressed', 'true')
    }
    finally {
      releasePermissions?.()
      if (memberContext) {
        await tab.unrouteAll({ behavior: 'wait' })
        await memberContext.close()
      }
    }
  })
}

for (const delayed of ['projects', 'agents']) {
  isolatedWorkspaceTest(`a member keeps the linked project when agent access arrives before the ${delayed}`, async ({ page, browser, workspace }) => {
    await page.goto(workspacePath('/chats'))
    await signIn(page)
    const agent = workspace.service.agent({ name: 'Research agent' })
    const project = workspace.service.store.projects()[0]!
    const context = await browser.newContext()
    const member = await context.newPage()
    const release = Promise.withResolvers<void>()
    try {
      await inviteDraftMember(page, member, workspace, agent.id, `draft-member-${crypto.randomUUID()}@example.test`)
      await useRelayForHttpMocks(member)
      await member.route(`**/api/${delayed}`, async (route) => {
        await release.promise
        if (delayed === 'agents')
          return route.fulfill({ status: 500, json: { error: 'Agents unavailable' } })
        await route.continue()
      }, { times: 1 })

      const permissions = member.waitForResponse('**/api/usable-agents')
      const otherList = member.waitForResponse(delayed === 'projects' ? '**/api/agents' : '**/api/projects')
      await member.goto(new URL(workspacePath(`/chats?project=${project.id}`), workspace.url).href)
      await (await permissions).finished()
      await (await otherList).finished()
      await member.getByRole('textbox', { name: 'Message', exact: true }).fill('Scoped draft')
      await expect(member.getByRole('button', { name: `Agent: ${agent.name}`, exact: true })).toHaveCount(0)
      const send = member.getByRole('button', { name: 'Send', exact: true })
      await expect(send).toBeDisabled()
      release.resolve()
      if (delayed === 'agents') {
        const failure = member.getByRole('alert').filter({ hasText: 'Agents unavailable' })
        await expect(failure).toBeVisible()
        await expect(send).toBeDisabled()
        await failure.getByRole('button', { name: 'Try again' }).click()
        await expect(failure).toHaveCount(0)
      }

      await expectTarget(member, 'Agent', agent.name)
      await expectTarget(member, 'Project', project.name)
      await expect(member.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Scoped draft')
      await expect(send).toBeEnabled()
    }
    finally {
      release.resolve()
      await member.unrouteAll({ behavior: 'wait' })
      await context.close()
    }
  })
}

test('a long Account email reflows inside the phone and narrow desktop panes', async ({ page, workspace }) => {
  const { email } = workspace.emailProof()
  expect(email).toMatch(/^browser_[a-f0-9]{32}@example\.test$/)
  await page.setViewportSize({ width: 320, height: 844 })
  await page.goto(workspacePath('/settings/account'))
  await signIn(page)
  const methods = page.getByRole('region', { name: 'Sign-in methods' })
  await expect(methods.getByText('Keep at least one sign-in method.')).toBeVisible()

  for (const width of [320, 641]) {
    await page.setViewportSize({ width, height: 844 })
    await expect.poll(() => methods.evaluate((element) => {
      const scroller = element.closest('.page')!
      return Math.max(
        element.scrollWidth - element.clientWidth,
        scroller.scrollWidth - scroller.clientWidth,
        document.documentElement.scrollWidth - innerWidth,
      )
    })).toBeLessThanOrEqual(1)
  }
})

test('the phone Settings dock moves keyboard focus from Plugins into Settings', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/plugins'))
  await signIn(page)
  await expect(page.getByRole('navigation', { name: 'Connections' }).getByRole('link', { name: 'Plugins', exact: true })).toHaveAttribute('aria-current', 'page')

  const dock = page.getByRole('navigation', { name: 'Quick navigation' })
  await dock.getByRole('link', { name: 'Settings', exact: true }).press('Enter')
  await expect(page).toHaveURL(/\/settings$/)
  await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 1 })).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(sectionLink(page, 'Agents')).toBeFocused()
})

test('Settings keeps the focused navigation link across the phone breakpoint in both directions', async ({ page }) => {
  await page.setViewportSize({ width: 920, height: 844 })
  await page.goto(workspacePath('/settings'))
  await signIn(page)

  const desktop = sidebar(page).getByRole('link', { name: 'Agents', exact: true })
  const phone = page.getByRole('main').getByRole('link', { name: 'Agents', exact: true })
  await desktop.focus()
  await expect(desktop).toBeFocused()
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(phone).toBeFocused()
  await page.setViewportSize({ width: 920, height: 844 })
  await expect(desktop).toBeFocused()

  await sidebar(page).getByRole('link', { name: 'Back to Cairn', exact: true }).focus()
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 1 })).toBeFocused()
})

test('workspace controls preserve focus across the phone breakpoint', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await page.goto(workspacePath('/'))
  await signIn(page)

  const desktop = sidebar(page)
  const dock = page.getByRole('navigation', { name: 'Quick navigation' })
  for (const name of ['New conversation', 'Fil', 'Rules', 'Settings']) {
    const wideControl = desktop.getByRole('link', { name, exact: true })
    const phoneControl = dock.getByRole('link', { name, exact: true })
    await wideControl.focus()
    await expect(wideControl).toBeFocused()
    await page.setViewportSize({ width: 640, height: 844 })
    await expect(phoneControl).toBeFocused()
    await page.setViewportSize({ width: 641, height: 844 })
    await expect(wideControl).toBeFocused()
  }

  const phone = page.getByRole('main')
  const installation = (container: typeof desktop) => container.getByRole('group', { name: 'Installation', exact: true })
  const pairs = [
    [desktop.getByRole('button', { name: /^Account:/ }), phone.getByRole('button', { name: 'Account', exact: true })],
    [installation(desktop).locator('button[aria-haspopup="dialog"]'), installation(phone).locator('button[aria-haspopup="dialog"]')],
    ...['Search workspace', 'Filter the Fil'].map(name => [
      desktop.getByRole('button', { name, exact: true }),
      phone.getByRole('button', { name, exact: true }),
    ] as const),
  ] as const
  for (const [wideControl, phoneControl] of pairs) {
    await wideControl.focus()
    await expect(wideControl).toBeFocused()
    await page.setViewportSize({ width: 640, height: 844 })
    await expect(phoneControl).toBeFocused()
    await page.setViewportSize({ width: 641, height: 844 })
    await expect(wideControl).toBeFocused()
  }
})

test('widening from phone Account moves focus from Back to settings to the active Account link', async ({ page }) => {
  await page.setViewportSize({ width: 640, height: 844 })
  await page.goto(workspacePath('/settings/account'))
  await signIn(page)
  const back = page.getByRole('button', { name: 'Back to settings', exact: true })
  await expect(back).toBeEnabled()
  await back.focus()
  await expect(back).toBeFocused()

  await page.setViewportSize({ width: 641, height: 844 })
  const account = sidebar(page).getByRole('link', { name: 'Account', exact: true })
  await expect(account).toHaveAttribute('aria-current', 'page')
  await expect(account).toBeFocused()
})

test('shrinking bare Settings moves focus from the Account panel to the phone Account link', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await page.goto(workspacePath('/settings'))
  await signIn(page)
  const report = page.getByText('Inspect local report', { exact: true })
  await report.focus()
  await expect(report).toBeFocused()

  await page.setViewportSize({ width: 640, height: 844 })
  const account = page.getByRole('main').getByRole('link', { name: 'Account', exact: true })
  await expect(account).toBeFocused()
  await expect(page).toHaveURL(workspacePath('/settings'))
})

test('phone Settings transfers Projects focus on the first widen', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/settings'))
  await signIn(page)

  const phoneProjects = page.getByRole('main').getByRole('link', { name: 'Projects', exact: true })
  await phoneProjects.focus()
  await expect(phoneProjects).toBeFocused()
  await page.setViewportSize({ width: 641, height: 844 })
  // Beside the rail, projects are the first page of the Space.
  await expect(sidebar(page).getByRole('link', { name: 'Space', exact: true })).toBeFocused()
})

test('an explicit performance opt-out survives focus when browser storage writes fail', async ({ page }) => {
  await page.addInitScript(() => {
    const set = Storage.prototype.setItem
    set.call(localStorage, 'cairn_performance_upload', 'true')
    Storage.prototype.setItem = function (key, value) {
      if (key === 'cairn_performance_upload')
        throw new DOMException('Storage unavailable', 'QuotaExceededError')
      return set.call(this, key, value)
    }
  })
  await page.goto(workspacePath('/settings/account'))
  await signIn(page)
  const toggle = page.getByRole('region', { name: 'Performance diagnostics', exact: true }).getByRole('switch', { name: 'Send performance diagnostics' })
  await expect(toggle).toBeChecked()
  await toggle.uncheck()
  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  await expect(toggle).not.toBeChecked()
})

test('account settings expose bounded local performance diagnostics on desktop and mobile', async ({ page }) => {
  await page.goto(workspacePath('/settings/account'))
  await signIn(page)
  const diagnostics = page.getByRole('region', { name: 'Performance diagnostics', exact: true })
  await expect(diagnostics).toBeVisible()
  await expect(diagnostics.getByRole('switch', { name: 'Send performance diagnostics' })).toBeChecked()
  await diagnostics.getByRole('button', { name: 'Refresh report', exact: true }).click()
  const report = diagnostics.getByLabel('Local performance report')
  await expectSingleScroll(page)
  await diagnostics.getByText('Inspect local report', { exact: true }).click()
  await expect(report).toBeVisible()
  await expectSingleScroll(page)
  const before = JSON.parse((await report.textContent())!)
  expect(before).toMatchObject({ schema: 2, platform: 'web', buildType: 'release' })
  expect(before.buildId).toMatch(/^[a-f0-9]{64}$/)
  await diagnostics.getByRole('button', { name: 'Reset local report', exact: true }).click()
  const after = JSON.parse((await report.textContent())!)
  expect(after.measurements.windowId).not.toBe(before.measurements.windowId)
  expect(after.measurements.operations).toEqual([])
  await diagnostics.getByRole('switch', { name: 'Send performance diagnostics' }).uncheck()
  await page.reload()
  await expect(diagnostics.getByRole('switch', { name: 'Send performance diagnostics' })).not.toBeChecked()
  await expect(report).not.toBeVisible()
  await diagnostics.getByText('Inspect local report', { exact: true }).click()
  for (const width of [1440, 390, 320]) {
    await page.setViewportSize({ width, height: 844 })
    await expectSingleScroll(page)
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  }
})

isolatedWorkspaceTest('the header and settings sections support keyboard navigation, deep links and mobile back navigation', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await signIn(page)
  await expect(page.getByText('Installation options', { exact: true })).toHaveCount(0)
  await openSettings(page, 'Installation')
  await expect(page).toHaveURL(/\/settings\/installation$/)
  await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Worker environment', exact: true })).toBeVisible()

  await page.getByRole('button', { name: 'Rename installation', exact: true }).click()
  await expect(page.getByRole('textbox', { name: 'Installation name', exact: true })).toBeFocused()
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Rename installation', exact: true })).toBeFocused()

  const account = sidebar(page).getByRole('button', { name: /^Account: / })
  await account.press('ArrowDown')
  const menu = page.getByRole('menu', { name: 'Account', exact: true })
  await expect(menu.getByRole('menuitem', { name: 'Account settings', exact: true })).toBeFocused()
  await page.keyboard.press('c')
  await page.keyboard.press('End')
  await expect(menu.getByRole('menuitem', { name: 'Sign out', exact: true })).toBeFocused()
  await page.keyboard.press('Home')
  await page.keyboard.press('Escape')
  await expect(menu).not.toBeVisible()
  await expect(account).toBeFocused()
  await expect(page).toHaveURL(/\/settings\/installation$/)
  await account.click()
  await page.getByRole('heading', { name: 'General', exact: true }).click()
  await expect(menu).not.toBeVisible()

  await account.click()
  await expect(menu.getByRole('menuitem', { name: 'Account settings', exact: true })).toBeFocused()
  await account.evaluate((trigger) => {
    trigger.dataset.focusCount = '0'
    trigger.addEventListener('focus', () => trigger.dataset.focusCount = String(Number(trigger.dataset.focusCount) + 1))
  })
  const mcpUrl = page.getByRole('textbox', { name: 'MCP server URL', exact: true })
  await mcpUrl.click()
  await expect(menu).not.toBeVisible()
  await expect(mcpUrl).toBeFocused()
  await expect(account).toHaveAttribute('data-focus-count', '0')

  await account.press('ArrowDown')
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/settings\/account$/)
  await expect(page.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Appearance', exact: true })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Account security', exact: true })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Access history', exact: true }).getByText('installation · claimed', { exact: true })).toBeVisible()
  await expectSingleScroll(page)
  await page.reload()
  await expect(page).toHaveURL(/\/settings\/account$/)
  await expect(page.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()

  const sections = page.getByRole('navigation', { name: 'Settings sections', exact: true })
  await sections.getByRole('link', { name: 'Sensitive zone', exact: true }).click()
  await expect(page).toHaveURL(/\/settings\/sensitive$/)
  await expect(page.getByRole('button', { name: 'Detach installation', exact: true })).toBeVisible()
  await page.goBack()
  await expect(page).toHaveURL(/\/settings\/account$/)
  await page.goForward()
  await expect(page).toHaveURL(/\/settings\/sensitive$/)

  await page.goto(workspacePath('/settings'))
  await expect(page.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()
  await expect(sections.getByRole('link', { name: 'Account', exact: true })).toHaveAttribute('aria-current', 'page')
  await expect(sections.locator('[aria-current]')).toHaveCount(1)

  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/settings'))
  await expect(sections.locator('[aria-current]')).toHaveCount(0)
  await sections.getByRole('link', { name: 'Account', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Back to settings', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Back to settings', exact: true }).click()
  await expect(page).toHaveURL(/\/settings$/)
  await expect(sections.getByRole('link', { name: 'Account', exact: true })).toBeVisible()
  await page.goForward()
  await expect(page).toHaveURL(/\/settings\/account$/)
  await page.goBack()
  await expect(page).toHaveURL(/\/settings$/)
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)

  await page.goto(workspacePath('/settings/sensitive'))
  await page.getByRole('button', { name: 'Back to settings', exact: true }).click()
  await expect(page).toHaveURL(/\/settings$/)
  await expect(sections.getByRole('link', { name: 'Sensitive zone', exact: true })).toBeVisible()
})

test('a member can deep-link to Settings without exposing owner controls or requesting owner data', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.route('**/api/account/session', async (route) => {
    const response = await route.fetch()
    const session = await response.json()
    session.installations = session.installations.map((installation: object) => ({ ...installation, role: 'member' }))
    await route.fulfill({ json: session })
  })
  const ownerRequests: string[] = []
  page.on('request', (request) => {
    if (/\/api\/(?:settings|tokens|audit)(?:\?|$)/.test(request.url()))
      ownerRequests.push(request.url())
  })
  await page.goto(workspacePath('/settings'))
  await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible()
  await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Installation', exact: true }).click()
  await expect(page).toHaveURL(/\/settings\/installation$/)
  await expect(page.getByRole('heading', { name: 'General', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Rename installation', exact: true })).toHaveCount(0)
  await expect(page.getByRole('region', { name: 'People', exact: true })).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Worker environment', exact: true })).toHaveCount(0)
  await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Sensitive zone', exact: true }).click()
  await page.reload()
  await expect(page.getByRole('button', { name: 'Leave installation', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Detach installation', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: /^Account(?::|$)/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()

  // Agent pages are the owner's: a member reads the list without links that would lead back here.
  await page.goto(workspacePath('/agents'))
  const agents = page.getByRole('navigation', { name: 'Agents list' })
  await expect(agents.locator('[class*="min-h-16"]').first()).toBeVisible()
  await expect(agents.getByRole('link')).toHaveCount(0)
  expect(ownerRequests).toEqual([])
})

test('the installation picker and Connection sheet preserve focus across 640 px', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await addInstallationOption(page)
  const sidebarPicker = sidebar(page).getByRole('combobox', { name: 'Current installation', exact: true })
  const wideConnection = sidebar(page).getByRole('button', { name: /^Connection: / })
  const phoneConnection = page.getByRole('main').getByRole('group', { name: 'Installation', exact: true }).locator('button[aria-haspopup="dialog"]')
  const connection = page.getByRole('dialog', { name: 'Connection', exact: true })
  const close = connection.getByRole('button', { name: 'Close dialog', exact: true })

  await sidebarPicker.focus()
  await expect(sidebarPicker).toBeFocused()
  await page.setViewportSize({ width: 640, height: 844 })
  await expect(phoneConnection).toBeFocused()
  await page.setViewportSize({ width: 641, height: 844 })
  await expect(sidebarPicker).toBeFocused()

  await sidebarPicker.press('ArrowDown')
  const add = page.getByRole('button', { name: 'Add an installation', exact: true })
  await expect(add).toBeVisible()
  await page.keyboard.press('Tab')
  await expect(add).toBeFocused()
  await page.setViewportSize({ width: 640, height: 844 })
  await expect(phoneConnection).toBeFocused()
  await expect(page.locator('.installation-select :popover-open')).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(phoneConnection).toBeFocused()
  await page.setViewportSize({ width: 641, height: 844 })
  await expect(sidebarPicker).toBeFocused()
  await expect(sidebarPicker).toHaveAttribute('aria-expanded', 'false')
  await expect(add).toBeHidden()

  await wideConnection.press('Enter')
  await expect(close).toBeFocused()
  await page.setViewportSize({ width: 640, height: 844 })
  await expect(connection).toHaveCSS('border-bottom-left-radius', '0px')
  await expect(close).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(connection).toBeHidden()
  await expect(phoneConnection).toBeFocused()

  await phoneConnection.press('Enter')
  await expect(close).toBeFocused()
  await page.setViewportSize({ width: 641, height: 844 })
  await expect(connection).toHaveCSS('border-bottom-left-radius', '15px')
  await expect(close).toBeFocused()
  await close.press('Enter')
  await expect(connection).toBeHidden()
  await expect(wideConnection).toBeFocused()
})

async function addInstallationOption(page: import('@playwright/test').Page) {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.route('**/api/account/session', async (route) => {
    const response = await route.fetch()
    const session = await response.json()
    session.installations.push({
      id: 'other-installation',
      name: 'Other installation',
      role: 'member',
      online: false,
      updateRequired: false,
    })
    await route.fulfill({ json: session })
  })
  await page.reload()
}

isolatedWorkspaceTest('opening Installation settings from the desktop Connection sheet focuses the panel heading', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await addInstallationOption(page)

  const opener = sidebar(page).getByRole('button', { name: /^Connection: / })
  const sheet = page.getByRole('dialog', { name: 'Connection', exact: true })
  await opener.press('Enter')
  await expect(sheet.getByRole('button', { name: 'Close dialog', exact: true })).toBeFocused()
  await opener.evaluate((element) => {
    element.addEventListener('focus', () => document.documentElement.setAttribute('data-connection-opener-refocused', ''), { once: true })
  })
  await sheet.getByRole('button', { name: 'Installation settings', exact: true }).press('Enter')

  await expect(page).toHaveURL(workspacePath('/settings/installation'))
  await expect(sheet).toBeHidden()
  await expect(page.getByRole('heading', { name: /^Installation(?: “.*”)?$/, level: 2 })).toBeFocused()
  await expect(page.locator('[data-connection-opener-refocused]')).toHaveCount(0)
})

isolatedWorkspaceTest('active and inactive installation option role labels meet AA contrast in both themes', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await addInstallationOption(page)
  const picker = sidebar(page).getByRole('combobox', { name: 'Current installation', exact: true })
  const list = page.getByRole('listbox', { name: 'Current installation', exact: true })
  const selected = list.getByRole('option', { selected: true })
  const other = list.getByRole('option', { name: 'Other installation', selected: false })
  await picker.press('Enter')
  await expect(selected).toHaveClass(/\bis-active\b/)
  await expect(other).not.toHaveClass(/\bis-active\b/)

  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const [option, role] of [[selected, 'Owner'], [other, 'Member']] as const) {
      const label = option.getByText(role, { exact: true })
      await expect(label).toBeVisible()
      await expect.poll(() => renderedTextContrast(label), { message: `${role} in ${colorScheme} mode` }).toBeGreaterThanOrEqual(4.5)
    }
  }
})

test('the installation search placeholder is readable in light and dark mode', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await addInstallationOption(page)
  const picker = sidebar(page).getByRole('combobox', { name: 'Current installation', exact: true })
  await picker.press('ArrowDown')
  const search = page.getByPlaceholder('Search current installation…', { exact: true })
  await expect(search).toHaveValue('')
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    await expect.poll(() => renderedPlaceholderContrast(search), { message: `Installation search placeholder in ${colorScheme} mode` }).toBeGreaterThanOrEqual(4.5)
  }
})

test('Back to settings has a visible keyboard outline in light and dark mode', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/connections'))
  await signIn(page)

  const back = page.getByRole('link', { name: 'Back to settings', exact: true })
  await page.keyboard.press('Tab')
  await back.focus()
  await expect(back.and(page.locator(':focus-visible'))).toBeFocused()
  await expect(back).toHaveCSS('outline-style', 'solid')
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    await expect.poll(() => renderedOutlineContrast(back), { message: `Back to settings outline in ${colorScheme} mode` }).toBeGreaterThanOrEqual(3.5)
  }
})

test('the installation picker offers adding an installation after the options, also from the keyboard', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 520 })
  await addInstallationOption(page)
  const connectionButton = sidebar(page).getByRole('button', { name: /^Connection: / })
  await expect(connectionButton).toBeVisible()
  expect((await connectionButton.boundingBox())?.height ?? 0).toBeGreaterThanOrEqual(24)
  const picker = page.getByRole('combobox', { name: 'Current installation', exact: true })
  await picker.press('ArrowDown')
  const add = page.getByRole('button', { name: 'Add an installation', exact: true })
  await expect(add).toBeVisible()
  const list = await page.getByRole('listbox', { name: 'Current installation', exact: true }).boundingBox()
  const action = await add.boundingBox()
  expect(action!.y).toBeGreaterThanOrEqual(list!.y + list!.height)
  await picker.press('Tab')
  await expect(add).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(picker).toBeFocused()
  await expect(picker).toHaveAttribute('aria-expanded', 'false')
  await picker.press('ArrowDown')
  await picker.press('Tab')
  await page.keyboard.press('Enter')
  await expect(picker).toHaveAttribute('aria-expanded', 'false')
  await expect(page.getByLabel('Installation claim code', { exact: true })).not.toHaveValue('')
  const command = page.getByLabel('Installation command', { exact: true })
  await expect(command).toHaveValue(/--claim-code/)
  await expect(command).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Copy the installation command', exact: true })).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(page.getByLabel('Installation claim code', { exact: true })).toBeFocused()

  // A short window scrolls the panel above the page instead of cutting off its last buttons.
  await page.setViewportSize({ width: 800, height: 330 })
  const close = page.getByRole('button', { name: 'Close', exact: true })
  await close.scrollIntoViewIfNeeded()
  await expect(close).toBeInViewport({ ratio: 1 })
  await expect(page.getByRole('main')).toBeInViewport()
  await page.setViewportSize({ width: 1280, height: 720 })

  // Without a clipboard, the command is selected and the page says to copy it.
  await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: () => Promise.reject(new Error('blocked')) } }))
  await page.getByRole('button', { name: 'Copy the installation command', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'The command is selected' })).toBeVisible()
  await expect(command).toBeFocused()
  expect(await command.evaluate((field: HTMLTextAreaElement) => field.selectionEnd! - field.selectionStart! === field.value.length)).toBe(true)
})

test('an installation awaiting an update still permits account and installation settings', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.route('**/api/account/session', async (route) => {
    const response = await route.fetch()
    const session = await response.json()
    session.installations = session.installations.map((installation: object) => ({ ...installation, updateRequired: true }))
    await route.fulfill({ json: session })
  })
  await page.route('**/api/installations', async (route) => {
    const response = await route.fetch()
    const installations = await response.json()
    await route.fulfill({ json: installations.map((installation: object) => ({ ...installation, updateRequired: true })) })
  })
  // The beacon closes an incompatible tunnel, so relayed installation requests fail.
  const unavailable = '**/api/installations/*/api/**'
  await page.route(unavailable, route => route.fulfill({ status: 503, json: { error: 'Installation unavailable' } }))
  const installationDataRequests: string[] = []
  page.on('request', (request) => {
    if (/\/(?:api\/settings|api\/audit|tokens)(?:\?|$)/.test(request.url()))
      installationDataRequests.push(request.url())
  })
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('Update required')
  await page.getByRole('button', { name: 'Installation settings', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'General', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'People', exact: true })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(1)
  await expect(page.getByRole('heading', { name: 'Worker environment', exact: true })).toHaveCount(0)
  expect(installationDataRequests).toEqual([])

  const settingsSections = page.getByRole('navigation', { name: 'Settings sections' })
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 800 })
    if (width === 390)
      await page.getByRole('button', { name: 'Back to settings', exact: true }).click()
    await expect(settingsSections.getByRole('link', { name: 'Installation', exact: true })).toBeVisible()
    await expect(settingsSections.getByRole('link', { name: 'Account', exact: true })).toBeVisible()
    await expect(settingsSections.getByRole('link', { name: 'Agents', exact: true })).toHaveCount(0)
  }

  await settingsSections.getByRole('link', { name: 'Installation', exact: true }).click()
  await page.setViewportSize({ width: 1280, height: 800 })

  await page.unroute('**/api/installations')
  await page.unroute(unavailable)
  await expect(page.getByRole('heading', { name: 'Worker environment', exact: true })).toBeVisible({ timeout: 20000 })
  await expect(page.getByRole('alert')).toHaveCount(0)

  await page.route('**/api/installations', async (route) => {
    const response = await route.fetch()
    const installations = await response.json()
    await route.fulfill({ json: installations.map((installation: object) => ({ ...installation, updateRequired: true })) })
  })
  await expect(page.getByRole('alert')).toContainText('Update required', { timeout: 20000 })
  await expect(page.getByRole('heading', { name: 'Worker environment', exact: true })).toHaveCount(0)
  await page.unroute('**/api/installations')
  await expect(page.getByRole('heading', { name: 'Worker environment', exact: true })).toBeVisible({ timeout: 20000 })
  await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Sensitive zone', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Detach installation', exact: true })).toBeVisible()
  await page.getByRole('button', { name: /^Account(?::|$)/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Account security', exact: true })).toBeVisible()
})

test('account method changes keep header actions disabled while the request is pending', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.route('**/api/account/methods', route => route.fulfill({
    json: {
      methods: [
        { id: 'email-fixture', kind: 'email', label: 'fixture@example.test' },
        { id: 'passkey-fixture', kind: 'passkey', label: 'Backup key' },
      ],
    },
  }))
  let finish = () => {}
  const pending = new Promise<void>(resolve => finish = resolve)
  await page.route('**/api/account/methods/remove', async (route) => {
    await pending
    await route.fulfill({ status: 204 })
  })
  try {
    await page.setViewportSize({ width: 920, height: 800 })
    await page.goto(workspacePath('/settings'))
    const panel = sidebar(page)
    const settingsLink = panel.getByRole('link', { name: 'Settings', exact: true })
    const backLink = panel.getByRole('link', { name: 'Back to Cairn', exact: true })
    const accountButton = panel.getByRole('button', { name: /^Account: / })
    await expect(panel.getByRole('combobox', { name: 'Current installation', exact: true })).toHaveCount(0)
    await page.getByRole('button', { name: 'Remove Backup key', exact: true }).click()
    await expect(accountButton).toBeDisabled()
    await expect(settingsLink).toBeDisabled()
    await expect(backLink).toBeDisabled()
    // Attempting to leave via the Settings gear or shortcuts while the removal is held stays on Settings.
    await settingsLink.click({ force: true })
    await page.keyboard.press('g')
    await page.keyboard.press('s')
    await expect(page).toHaveURL(/\/settings$/)
    await expect(accountButton).toBeDisabled()
    await expect(settingsLink).toBeDisabled()
    await expect(page.getByRole('button', { name: 'Search workspace', exact: true })).toBeDisabled()
    // Resizing to a phone viewport also keeps every dock link, including New conversation, disabled.
    await page.setViewportSize({ width: 390, height: 844 })
    const dock = page.getByRole('navigation', { name: 'Quick navigation', exact: true })
    const dockFil = dock.getByRole('link', { name: 'Fil', exact: true })
    const dockNew = dock.getByRole('link', { name: 'New conversation', exact: true })
    await expect(dockFil).toBeDisabled()
    await expect(dockNew).toBeDisabled()
    await expect(dockNew).toHaveAttribute('tabindex', '-1')
    await dockNew.click({ force: true })
    await expect(page).toHaveURL(/\/settings$/)
    await page.setViewportSize({ width: 920, height: 800 })
    finish()
    await expect(accountButton).toBeEnabled()
    await expect(settingsLink).toBeEnabled()
    await expect(backLink).toBeEnabled()
  }
  finally {
    finish()
  }
})

test('temporary HTTP failures stay quiet and settings finish loading after recovery', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/'))
  await signIn(page)
  let down = true
  await page.route('**/api/installations/*/api/**', async (route) => {
    if (down)
      await route.fulfill({ status: 503, json: { error: 'Installation busy.' } })
    else
      await route.continue()
  })
  await openSettings(page, 'Installation')
  const notice = page.getByRole('status').filter({ hasText: 'Connection lost · reconnecting…' })
  await expect(notice).toBeVisible()
  await expect(page.getByRole('alert').filter({ hasText: 'Installation busy.' })).toHaveCount(0)
  down = false
  await expect(page.getByRole('heading', { name: 'Worker environment', exact: true })).toBeVisible()
  await expect(notice).toHaveCount(0)
  await expect(page.getByRole('alert').filter({ hasText: 'Installation busy.' })).toHaveCount(0)
})

isolatedWorkspaceTest('conversation retention confirms and persists the inactivity delay and native disk reserve', async ({ page }) => {
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.goto(workspacePath('/settings/installation'))
  const days = page.getByRole('spinbutton', { name: 'Days of inactivity' })
  const reserve = page.getByRole('spinbutton', { name: 'Free space target per native machine (GiB)' })
  await expect(days).toHaveValue('7')
  await expect(reserve).toHaveValue('64')
  await expect(page.getByRole('heading', { name: 'Automatic environment cleanup' })).toBeVisible()
  await days.fill('14')
  await reserve.fill('97')
  await page.getByRole('button', { name: 'Save conversation retention', exact: true }).click()
  await expect(page.getByRole('dialog')).toContainText('including existing conversations')
  await expect(page.getByRole('dialog')).toContainText('History, uploaded attachments and published files are retained')
  await expect(page.getByRole('dialog')).toContainText('97 GiB available per native machine')
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await page.reload()
  await expect(days).toHaveValue('7')
  await expect(reserve).toHaveValue('64')
  await days.fill('14')
  await reserve.fill('65536')
  const save = page.getByRole('button', { name: 'Save conversation retention', exact: true })
  await expect(save).toBeDisabled()
  await reserve.fill('97')
  await save.evaluate(button => button.scrollIntoView({ block: 'center' }))
  await expect(save).toBeInViewport({ ratio: 1 })
  await save.click()
  await page.getByRole('button', { name: 'Confirm retention', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.reload()
  await expect(days).toHaveValue('14')
  await expect(reserve).toHaveValue('97')
  await days.fill('-1')
  await expect(page.getByRole('button', { name: 'Save conversation retention', exact: true })).toBeDisabled()
  await days.fill('0')
  await page.getByRole('button', { name: 'Save conversation retention', exact: true }).click()
  await expect(page.getByRole('dialog')).toContainText('disabled')
  await page.getByRole('button', { name: 'Confirm retention', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.reload()
  await expect(days).toHaveValue('0')
  await expect(reserve).toHaveValue('97')
})

// Each policy journey saves and reloads the full installation page repeatedly.
// Give each its own settings, revision and request budget.
isolatedWorkspaceTest('Cargo build cache supports local defaults, R2 and removal', async ({ page }) => {
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.goto(workspacePath('/settings/installation'))
  const enabled = page.getByLabel('Share compiled Rust code')
  await expect(enabled).not.toBeChecked()
  await expect(page.getByLabel('Local target per machine (GiB)')).toHaveValue('100')
  await enabled.check()
  const bucket = page.getByLabel('S3 bucket (optional)')
  await bucket.fill('cairn-test')
  await page.getByLabel('S3 endpoint', { exact: true }).fill('https://example.r2.cloudflarestorage.com')
  await expect(page.getByLabel('S3 region')).toHaveValue('auto')
  const save = page.getByRole('button', { name: 'Save build cache settings' })
  await save.click()
  await expect(page.getByText('Build cache settings saved', { exact: true })).toBeVisible()
  await page.reload()
  await expect(bucket).toHaveValue('cairn-test')
  await expect(enabled).toBeChecked()
  await page.getByRole('button', { name: 'Remove remote cache' }).click()
  await enabled.uncheck()
  await save.click()
  await expect(page.getByText('Build cache settings saved', { exact: true })).toBeVisible()
  await page.reload()
  await expect(bucket).toHaveValue('')
  await expect(enabled).not.toBeChecked()
})

isolatedWorkspaceTest('private Cargo caching requires each isolated client and publishing to opt in', async ({ page }) => {
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.goto(workspacePath('/settings/installation'))
  await page.getByLabel('Share compiled Rust code').check()
  const server = page.getByRole('textbox', { name: 'Private mbx-cache server' })
  const native = page.getByLabel('Include protected native tasks')
  const vm = page.getByLabel('Include virtual machines')
  const publish = page.getByLabel('Allow participating tasks to publish binaries')
  const save = page.getByRole('button', { name: 'Save build cache settings' })
  await expect(native).toHaveCount(0)
  await server.fill('https://cache.internal')
  await expect(page.getByLabel('S3 bucket (optional)')).toHaveCount(0)
  for (const toggle of [native, vm, publish]) {
    await expect(toggle).not.toBeChecked()
    await toggle.check()
  }

  await save.click()
  await expect(page.getByText('Build cache settings saved', { exact: true })).toBeVisible()
  await page.reload()
  await expect(server).toHaveValue('https://cache.internal')
  for (const toggle of [native, vm, publish])
    await expect(toggle).toBeChecked()
  await page.getByRole('button', { name: 'Remove remote cache' }).click()
  await expect(native).toHaveCount(0)
  await expect(page.getByLabel('S3 bucket (optional)')).toBeVisible()
  await save.click()
  await expect(page.getByText('Build cache settings saved', { exact: true })).toBeVisible()
})

isolatedWorkspaceTest('task storage limit is installation-wide, revision-guarded and preserves invalid drafts', async ({ page, workspace }) => {
  const obsoleteRequests: string[] = []
  page.on('request', (request) => {
    if (/\/settings\/storage(?:\/check)?(?:\?|$)/.test(request.url()))
      obsoleteRequests.push(request.url())
  })
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.goto(workspacePath('/settings/installation'))
  const maximum = page.getByRole('spinbutton', { name: 'Maximum disk per task (GiB)', exact: true })
  const save = page.getByRole('button', { name: 'Save task storage limit', exact: true })
  await expect(maximum).toHaveValue('150')
  await expect(save).toBeDisabled()
  for (const invalid of ['31', '1025', '']) {
    await maximum.fill(invalid)
    await expect(save).toBeDisabled()
  }

  await maximum.fill('75')
  await expectUncovered(maximum)
  await save.press('Enter')
  await expect(page.getByText('Task storage limit saved', { exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Storage per task', exact: true })).toBeFocused()
  await page.reload()
  await expect(maximum).toHaveValue('75')

  const current = await workspace.api('/api/settings/task-storage')
  await workspace.api('/api/settings/task-storage', 'PUT', { ...current, maxDiskGiB: 100 })
  await maximum.fill('80')
  await save.click()
  await expect(page.getByRole('alert').filter({ hasText: 'Task storage limits changed.' })).toBeVisible()
  await expect(maximum).toHaveValue('80')
  await page.getByRole('button', { name: 'Reload saved limit', exact: true }).click()
  await expect(maximum).toHaveValue('100')
  await expect(save).toBeDisabled()
  await maximum.fill('200')
  await save.click()
  await expect.poll(async () => (await workspace.api('/api/settings/task-storage')).maxDiskGiB).toBe(200)
  await page.reload()
  await expect(maximum).toHaveValue('200')
  await expectSingleScroll(page)
  await expect(page.getByRole('heading', { name: 'Conversation storage', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Configure external S3', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Check storage', exact: true })).toHaveCount(0)
  expect(obsoleteRequests).toEqual([])
  const section = page.locator('section').filter({ has: page.getByRole('heading', { name: 'Storage per task', exact: true }) })
  await section.scrollIntoViewIfNeeded()
  await test.info().attach('task-storage-limit', { body: await section.screenshot(), contentType: 'image/png' })
  await page.setViewportSize({ width: 360, height: 640 })
  await maximum.scrollIntoViewIfNeeded()
  await maximum.click()
  await maximum.fill('150')
  await expectUncovered(maximum)
  await expect(save).toBeEnabled()
  await expectSingleScroll(page)
  await test.info().attach('task-storage-limit-mobile', { body: await section.screenshot(), contentType: 'image/png' })
})

test('opening Account from scrolled phone Settings resets scroll and focuses Back to settings', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 420 })
  await page.goto(workspacePath('/settings'))
  await signIn(page)
  const main = page.getByRole('main')
  const scrollport = main.locator('.page')
  const account = main.getByRole('link', { name: 'Account', exact: true })
  await account.scrollIntoViewIfNeeded()
  await expect.poll(() => scrollport.evaluate(el => el.scrollTop)).toBeGreaterThan(0)
  await account.focus()
  await page.keyboard.press('Enter')

  await expect(page).toHaveURL(/\/settings\/account$/)
  const back = main.getByRole('button', { name: 'Back to settings', exact: true })
  await expect(back).toBeFocused()
  await expect(back).toBeInViewport({ ratio: 1 })
  await expect.poll(() => scrollport.evaluate(el => el.scrollTop)).toBe(0)
})

test('phone Settings keeps keyboard focus when opening the list and returning from Account', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 800 })
  await page.goto(workspacePath('/'))
  await signIn(page)

  const dock = page.getByRole('navigation', { name: 'Quick navigation' })
  const settings = dock.getByRole('link', { name: 'Settings', exact: true })
  await settings.focus()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeFocused()

  const sections = page.getByRole('navigation', { name: 'Settings sections' })
  await page.keyboard.press('Tab')
  await expect(sections.getByRole('link', { name: 'Agents', exact: true })).toBeFocused()

  const account = sections.getByRole('link', { name: 'Account', exact: true })
  await account.focus()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/settings\/account$/)
  const back = page.getByRole('button', { name: 'Back to settings', exact: true })
  await expect(back).toBeEnabled()
  await back.focus()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/settings$/)
  await expect(account).toBeFocused()

  const agents = sections.getByRole('link', { name: 'Agents', exact: true })
  await expect(agents).toBeEnabled()
  await agents.focus()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/agents$/)
  await expect(page.getByRole('heading', { name: 'Agents', exact: true, level: 1 })).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('link', { name: 'New agent', exact: true })).toBeFocused()
})

for (const width of [390, 1440]) {
  test(`Connections starts at the active tab at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 })
    // The rail's Space lists the integrations; phones list them in Settings and come back there.
    const start = width === 390 ? '/settings' : '/projects'
    await page.goto(workspacePath(start))
    await signIn(page)
    const entry = sectionLink(page, 'Connections')
    await expect(entry).toBeEnabled()
    await entry.press('Enter')

    const tabs = page.getByRole('navigation', { name: 'Connections', exact: true })
    const connections = tabs.getByRole('link', { name: 'All', exact: true })
    const plugins = tabs.getByRole('link', { name: 'Plugins', exact: true })
    await expect(connections).toHaveAttribute('aria-current', 'page')
    await expect(connections).toBeFocused()
    await page.keyboard.press('Tab')
    await expect(plugins).toBeFocused()
    await page.keyboard.press('Tab')
    await expect(tabs.getByRole('link', { name: 'MCP servers', exact: true })).toBeFocused()
    if (width !== 390)
      return

    await page.keyboard.press('Shift+Tab')
    await page.keyboard.press('Shift+Tab')
    await page.keyboard.press('Shift+Tab')
    const back = page.getByRole('link', { name: 'Back to settings', exact: true })
    await expect(back).toBeFocused()
    await page.keyboard.press('Enter')

    await expect(page).toHaveURL(workspacePath('/settings'))
    await expect(entry).toBeFocused()
  })
}

isolatedWorkspaceTest('the active Connections tab outline contrasts with its fill and adjacent surface in both themes', async ({ page }) => {
  await page.goto(workspacePath('/projects'))
  await signIn(page)

  await sectionLink(page, 'Connections').press('Enter')
  const tab = page.getByRole('navigation', { name: 'Connections', exact: true }).getByRole('link', { name: 'All', exact: true })
  await expect(tab).toHaveAttribute('aria-current', 'page')
  await expect(tab).toBeFocused()
  await page.keyboard.press('Shift+Tab')
  await page.keyboard.press('Tab')
  await expect(tab.and(page.locator(':focus-visible'))).toBeFocused()
  await expect(tab).toHaveCSS('outline-style', 'solid')
  await expect(tab).toHaveCSS('outline-width', '3px')

  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const surface of ['fill', 'adjacent'] as const) {
      await expect.poll(() => renderedOutlineContrast(tab, surface), { message: `Active tab outline on ${surface} in ${colorScheme} mode` }).toBeGreaterThanOrEqual(3.5)
    }
  }
})

test('desktop Settings chords move focus into Rules and the Fil', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/settings'))
  await signIn(page)
  const agents = sectionLink(page, 'Agents')
  const destinations = [
    { key: 'r', path: '/rules', target: page.getByRole('heading', { name: 'Rules', exact: true, level: 1 }) },
    { key: 'f', path: '/', target: page.getByRole('button', { name: 'Filter the Fil', exact: true }) },
  ]

  for (const { key, path, target } of destinations) {
    await agents.focus()
    await expect(agents).toBeFocused()
    await expect(agents).toBeEnabled()
    await page.keyboard.press('g')
    await page.keyboard.press(key)
    await expect(page).toHaveURL(workspacePath(path))
    await expect(target).toBeFocused()

    await page.keyboard.press('g')
    await page.keyboard.press('s')
    await expect(page).toHaveURL(workspacePath('/settings'))
    await expect(page.getByRole('link', { name: 'Back to Cairn', exact: true })).toBeFocused()
  }
})

test('keyboard activation of an already open sidebar destination moves focus into the page', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 800 })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  const entry = sectionLink(page, 'Connections')
  const tabs = page.getByRole('navigation', { name: 'Connections', exact: true })

  for (const label of ['All', 'Plugins', 'MCP servers']) {
    const tab = tabs.getByRole('link', { name: label, exact: true })
    if (label !== 'All')
      await tab.click()
    await expect(tab).toHaveAttribute('aria-current', 'page')
    await entry.press('Enter')
    await expect(tab).toHaveAttribute('aria-current', 'page')
    await expect(tab).toBeFocused()
  }

  const agents = sectionLink(page, 'Agents')
  await agents.click()
  await expect(agents).toHaveAttribute('aria-current', 'page')
  await agents.press('Enter')
  await expect(page.getByRole('heading', { name: 'Agents', level: 1, exact: true })).toBeFocused()

  await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
  const navigation = page.getByRole('navigation', { name: 'Workspace navigation' })
  const rules = navigation.getByRole('link', { name: 'Rules', exact: true })
  await rules.click()
  await expect(rules).toHaveAttribute('aria-current', 'page')
  await rules.press('Enter')
  await expect(page.getByRole('heading', { name: 'Rules', level: 1, exact: true })).toBeFocused()
})

test('resizing bare settings across 640 px keeps the account panel mounted', async ({ page }) => {
  await page.setViewportSize({ width: 920, height: 800 })
  await page.goto(workspacePath('/settings'))
  await signIn(page)
  const diagnostics = page.getByRole('region', { name: 'Performance diagnostics', exact: true })
  await diagnostics.getByText('Inspect local report', { exact: true }).click()
  const report = diagnostics.getByLabel('Local performance report')
  await expect(report).toBeVisible()

  await page.setViewportSize({ width: 390, height: 800 })
  const settingsNav = page.getByRole('navigation', { name: 'Settings sections', exact: true })
  await expect(settingsNav).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Appearance', exact: true })).toBeVisible()
  await expect(report).toBeHidden()
  // Mobile Settings cards draw their keyboard focus ring inside the link so overflow-hidden cannot clip it.
  const agentsLink = settingsNav.getByRole('link', { name: 'Agents', exact: true })
  await page.keyboard.press('Tab')
  await agentsLink.focus()
  await expect(agentsLink).toBeFocused()
  expect(await agentsLink.evaluate(el => getComputedStyle(el).outlineOffset)).toBe('-2px')

  await page.setViewportSize({ width: 920, height: 800 })
  await expect(report).toBeVisible()

  // Opening desktop Settings from the keyboard focuses Back to Cairn so Tab enters the Settings links.
  await sidebar(page).getByRole('link', { name: 'Back to Cairn', exact: true }).click()
  await expect(sidebar(page).getByRole('navigation', { name: 'Workspace navigation', exact: true })).toBeVisible()
  const settingsGear = sidebar(page).getByRole('link', { name: 'Settings', exact: true })
  await settingsGear.focus()
  await page.keyboard.press('Enter')
  const backToCairn = sidebar(page).getByRole('link', { name: 'Back to Cairn', exact: true })
  await expect(backToCairn).toBeFocused()
  // The account panel reloads sign-in methods and temporarily disables navigation.
  await expect(backToCairn).toBeEnabled()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(workspacePath('/'))
  await expect(page.getByRole('heading', { name: /^(What are we building\?|All balanced)$/, level: 1 })).toBeFocused()
})

isolatedWorkspaceTest('middle-clicking Back to Cairn recovers a quota-limited path-based draft and Plan', async ({ page, workspace }) => {
  await enableChatPlan(workspace.api)
  const workspaceUrl = new URL(workspacePath('/chats'), workspace.url).href
  await page.goto(workspaceUrl)
  await signIn(page)

  const text = 'Plan a rehearsal from the path-based Account page'
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const plan = page.getByRole('button', { name: 'Plan first', exact: true })
  await expect(plan).toBeEnabled()
  await fillSessionStorage(page)
  await composer.fill(text)
  await plan.click()
  expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(false)

  await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()

  const tab = await openAccountReturnInNewTab(page)
  try {
    await expect(tab).toHaveURL(workspaceUrl)
    await expect(tab.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue(text)
    await expect(tab.getByRole('button', { name: 'Plan first', exact: true })).toHaveAttribute('aria-pressed', 'true')
    await fillSessionStorage(tab)
    await tab.getByRole('textbox', { name: 'Message', exact: true }).fill('Edited in the second tab')
  }
  finally {
    await tab.close()
  }

  await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
  await expect(composer).toHaveValue(text)
  await expect(plan).toHaveAttribute('aria-pressed', 'true')
})

isolatedWorkspaceTest('a path-based Account history entry cannot restore an explicitly cleared quota-limited Plan draft', async ({ page, workspace }) => {
  await enableChatPlan(workspace.api)
  const workspaceUrl = new URL(workspacePath('/chats'), workspace.url).href
  await page.goto(workspaceUrl)
  await signIn(page)
  await expectClearedDraftStaysCleared(page, workspaceUrl)
})

isolatedWorkspaceTest('sending an edited path-based Account draft keeps the original return snapshot', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const workspaceUrl = new URL(workspacePath(`/chats/${chat.slug}`), workspace.url).href
  await page.goto(workspaceUrl)
  await signIn(page)
  await expectEditedAccountDraftSurvivesSend(page, workspaceUrl)
})

isolatedWorkspaceTest('undoing an edit during attachment upload does not restore the sent Account draft', async ({ page, workspace }) => {
  await enableChatPlan(workspace.api)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const workspaceUrl = new URL(workspacePath(`/chats/${chat.slug}`), workspace.url).href
  await useRelayForHttpMocks(page)
  await page.goto(workspaceUrl)
  await signIn(page)

  const text = 'Plan the release with the attached notes'
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const plan = page.getByRole('button', { name: 'Plan first', exact: true })
  await composer.fill(text)
  await plan.click()
  await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
  await expect(back).toHaveAttribute('href', /[?&]cairn_account_drafts=[a-f0-9-]+/)
  const snapshot = new URL((await back.getAttribute('href'))!, page.url()).href
  await back.click()
  await expect(composer).toHaveValue(text)
  await expect(plan).toHaveAttribute('aria-pressed', 'true')

  // Recover the text and Plan from the snapshot in a tab with empty session storage.
  const sender = await page.context().newPage()
  const releaseUpload = Promise.withResolvers<void>()
  const releaseMessage = Promise.withResolvers<void>()
  try {
    await useRelayForHttpMocks(sender)
    await sender.goto(snapshot)
    const message = sender.getByRole('textbox', { name: 'Message', exact: true })
    const senderPlan = sender.getByRole('button', { name: 'Plan first', exact: true })
    await expect(message).toHaveValue(text)
    await expect(senderPlan).toHaveAttribute('aria-pressed', 'true')
    await sender.getByLabel('Attach files', { exact: true }).setInputFiles({
      name: 'release.txt',
      mimeType: 'text/plain',
      buffer: Buffer.from('Release notes'),
    })
    const attachments = `**/api/chats/${chat.id}/attachments/*?name=*`
    const messages = `**/api/chats/${chat.id}/messages`
    const uploadStarted = Promise.withResolvers<void>()
    const messageStarted = Promise.withResolvers<void>()
    await sender.route(attachments, async (route) => {
      uploadStarted.resolve()
      await releaseUpload.promise
      await route.continue()
    })
    await sender.route(messages, async (route) => {
      expect(route.request().postDataJSON()).toMatchObject({ text, plan: true })
      messageStarted.resolve()
      await releaseMessage.promise
      await route.continue()
    })

    await sender.getByRole('button', { name: 'Send', exact: true }).click()
    await uploadStarted.promise
    await message.fill('Change the draft while the attachment uploads')
    releaseUpload.resolve()
    await messageStarted.promise
    await message.fill(text)
    releaseMessage.resolve()

    await expect(message).toHaveValue('')
    await sender.reload()
    await expect(senderPlan).toHaveAttribute('aria-pressed', 'true')
    await expect(message).toHaveValue('')
    await sender.goto(snapshot)
    await expect(sender).toHaveURL(workspaceUrl)
    await expect(senderPlan).toHaveAttribute('aria-pressed', 'true')
    await expect(message).toHaveValue('')

    const freshTab = await page.context().newPage()
    try {
      await freshTab.goto(snapshot)
      await expect(freshTab.getByText(text, { exact: true }).first()).toBeVisible()
      await expect(freshTab.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
    }
    finally {
      await freshTab.close()
    }
  }
  finally {
    releaseUpload.resolve()
    releaseMessage.resolve()
    await sender.close()
  }
})

for (const toggleBack of [false, true]) {
  const title = toggleBack
    ? 'sending after toggling Plan twice invalidates the original Account return link'
    : 'sending the Plan revision keeps an earlier ordinary Account draft with identical text'
  isolatedWorkspaceTest(title, async ({ page, workspace }) => {
    await enableChatPlan(workspace.api)
    const chat = await workspace.api('/api/chats', 'POST', {})
    const workspaceUrl = new URL(workspacePath(`/chats/${chat.slug}`), workspace.url).href
    await page.goto(workspaceUrl)
    await signIn(page)

    const text = 'Same words with and without Plan'
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    const plan = page.getByRole('button', { name: 'Plan first', exact: true })
    const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })

    async function visitAccount() {
      await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
      await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
      await expect(back).toHaveAttribute('href', /[?&]cairn_account_drafts=[a-f0-9-]+/)
      return new URL((await back.getAttribute('href'))!, page.url()).href
    }

    await expect(plan).toHaveAttribute('aria-pressed', 'false')
    await composer.fill(text)
    const ordinary = await visitAccount()
    await back.click()
    await expect(composer).toHaveValue(text)
    await plan.click()
    await expect(plan).toHaveAttribute('aria-pressed', 'true')
    if (toggleBack) {
      await plan.click()
      await expect(plan).toHaveAttribute('aria-pressed', 'false')
    }
    else {
      const planned = await visitAccount()
      expect(planned).not.toBe(ordinary)
      await back.click()
      await expect(composer).toHaveValue(text)
      await expect(plan).toHaveAttribute('aria-pressed', 'true')
    }

    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(composer).toHaveValue('')
    await expect(page.getByText(text, { exact: true }).first()).toBeVisible()

    const restored = await page.context().newPage()
    try {
      await restored.goto(ordinary)
      await expect(restored).toHaveURL(workspaceUrl)
      const restoredComposer = restored.getByRole('textbox', { name: 'Message', exact: true })
      await expect(restoredComposer).toHaveValue(toggleBack ? '' : text)
      await restoredComposer.focus()
      await expect(restored.getByRole('button', { name: 'Plan first', exact: true })).toHaveAttribute('aria-pressed', 'false')
    }
    finally {
      await restored.close()
    }
  })
}

isolatedWorkspaceTest('browser Back and Forward cannot restore a sent quota-limited Account draft', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const path = workspacePath(`/chats/${chat.slug}`)
  await page.goto(path)
  await signIn(page)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const text = 'Send the quota-limited draft after going back'
  await fillSessionStorage(page)
  await composer.fill(text)
  expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(false)

  await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  const profile = page.getByRole('region', { name: 'Profile', exact: true })
  const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
  await expect(profile).toBeVisible()
  await expect(back).toHaveAttribute('href', /[?&]cairn_account_drafts=[a-f0-9-]+/)

  await page.goBack()
  await expect(page).toHaveURL(path)
  await page.reload()
  await expect(composer).toHaveValue(text)
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(composer).toHaveValue('')
  await expect(page.getByText(text, { exact: true }).first()).toBeVisible()

  await page.goForward()
  await expect(profile).toBeVisible()
  await page.reload()
  await expect(profile).toBeVisible()
  await back.click()
  await expect(page).toHaveURL(path)
  await expect(composer).toHaveValue('')
})

isolatedWorkspaceTest('Account security sign-out removes conversation drafts before signing back in as the same account', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const path = workspacePath(`/chats/${chat.slug}`)
  await page.goto(path)
  await signIn(page)
  const accountId = () => page.evaluate(async () => (await (await fetch('/api/account/session')).json()).account.id)
  const originalAccount = await accountId()
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Draft before signing out this device')

  await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  const security = page.getByRole('region', { name: 'Account security', exact: true })
  const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
  await expect(back).toHaveAttribute('href', /[?&]cairn_account_drafts=[a-f0-9-]+/)
  const returnUrl = new URL((await back.getAttribute('href'))!, page.url()).href
  await security.getByRole('button', { name: 'Sign out this device', exact: true }).click()
  await expect(page).toHaveURL(new URL('/', workspace.url).href)
  await expect(page.getByLabel('Email address', { exact: true })).toBeVisible()
  expect(await page.evaluate(() => Object.keys(sessionStorage).filter(key => key.startsWith('cairn-chat-draft:')))).toEqual([])
  expect(await page.evaluate(() => Object.keys(localStorage).filter(key => key.startsWith('cairn-account-drafts:')))).toEqual([])
  expect(await page.evaluate(account => localStorage.getItem(`cairn-draft-generation:${account}`), originalAccount)).toMatch(/^\d+$/)

  workspace.expireEmailDeliveryCooldown()
  await page.getByLabel('Email address', { exact: true }).fill(workspace.emailProof().email)
  await page.getByRole('button', { name: 'Send code', exact: true }).click()
  await expect(page.getByLabel('Email code', { exact: true })).toBeVisible()
  await page.getByLabel('Email code', { exact: true }).fill(workspace.emailProof().code)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
  await expect(sidebar(page).getByRole('button', { name: /^Account:/ })).toBeVisible()
  expect(await accountId()).toBe(originalAccount)
  await page.goto(returnUrl)
  await expect(page).toHaveURL(path)
  await expect(composer).toHaveValue('')
})

isolatedWorkspaceTest('a successful Send clears its Account snapshot after switching conversations', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.setViewportSize({ width: 1440, height: 900 })
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${second.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Open the second conversation' })
  await expect.poll(() => workspace.service.chats.detail(second.id).execution?.status).toBe('succeeded')
  const firstPath = workspacePath(`/chats/${first.slug}`)
  const secondPath = workspacePath(`/chats/${second.slug}`)
  const text = 'Send from the first conversation'
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await page.goto(firstPath)
  await signIn(page)
  await composer.fill(text)
  await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()
  const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
  await expect(back).toHaveAttribute('href', /[?&]cairn_account_drafts=[a-f0-9-]+/)
  const returnUrl = new URL((await back.getAttribute('href'))!, page.url()).href
  await back.click()
  await expect(composer).toHaveValue(text)

  await showWholeFil(page)
  const secondRow = filList(page).locator(`[data-fil-key="chat:${second.id}"]`)
  await expect(secondRow).toBeVisible()

  const messagePath = `/api/chats/${first.id}/messages`
  const accepted = Promise.withResolvers<boolean>()
  const release = Promise.withResolvers<void>()
  await page.route(`**${messagePath}`, async (route) => {
    const response = await route.fetch()
    accepted.resolve(response.ok())
    await release.promise
    await route.fulfill({ response })
  }, { times: 1 })

  try {
    const response = page.waitForResponse(response => response.url().endsWith(messagePath) && response.request().method() === 'POST')
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    expect(await accepted.promise).toBe(true)

    // The stream reorders the Fil while the Send response is still held.
    // Wait for the first conversation to settle back in Recent before clicking.
    const firstRow = filList(page).locator(`[data-fil-key="chat:${first.id}"][data-fil-kind="recent"]`)
    await expect(firstRow).toContainText('Finished')
    await secondRow.locator('[data-fil-control="open"]').click()
    await expect(page).toHaveURL(secondPath)
    await expect(composer).toHaveValue('')
    await composer.fill('Draft in the second conversation')
    release.resolve()
    await (await response).finished()
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
    await expect(composer).toHaveValue('Draft in the second conversation')

    const tab = await page.context().newPage()
    try {
      await tab.goto(returnUrl)
      await expect(tab).toHaveURL(firstPath)
      await expect(tab.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
    }
    finally {
      await tab.close()
    }
  }
  finally {
    release.resolve()
  }
})

for (const planFirst of [false, true]) {
  const title = planFirst
    ? 'clearing only text keeps Plan on an Account return link opened in a fresh tab'
    : 'browser Back and Forward cannot restore a cleared path-based Account draft'
  isolatedWorkspaceTest(title, async ({ page, workspace }) => {
    await enableChatPlan(workspace.api)
    const path = workspacePath('/chats')
    await page.goto(path)
    await signIn(page)

    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    const plan = page.getByRole('button', { name: 'Plan first', exact: true })
    const text = 'This Account draft will be cleared'
    await composer.fill(text)
    if (planFirst)
      await plan.click()

    const profile = page.getByRole('region', { name: 'Profile', exact: true })
    const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
    await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
    await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
    await expect(profile).toBeVisible()
    await expect(back).toHaveAttribute('href', /[?&]cairn_account_drafts=[a-f0-9-]+/)
    const returnUrl = new URL((await back.getAttribute('href'))!, page.url()).href

    if (planFirst)
      await back.click()
    else
      await page.goBack()

    await expect(page).toHaveURL(path)
    await expect(composer).toHaveValue(text)
    await composer.fill('')
    await expect(plan).toHaveAttribute('aria-pressed', String(planFirst))

    if (!planFirst) {
      await page.goForward()
      await expect(profile).toBeVisible()
    }

    const tab = planFirst ? await page.context().newPage() : await openAccountReturnInNewTab(page)
    try {
      if (planFirst)
        await tab.goto(returnUrl)

      await expect(tab).toHaveURL(path)
      await expect(tab.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
      await expect(tab.getByRole('button', { name: 'Plan first', exact: true })).toHaveAttribute('aria-pressed', String(planFirst))
    }
    finally {
      await tab.close()
    }
  })
}

isolatedWorkspaceTest('path-based sign-out revokes drafts in tabs that were away from Cairn', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const path = workspacePath(`/chats/${chat.id}`)
  await page.goto(path)
  await signIn(page)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const text = 'Draft from the prior sign-in'
  const accountId = async () => (await (await page.request.get(`${workspace.url}/api/account/session`)).json()).account.id
  const originalAccount = await accountId()
  await composer.fill(text)
  const key = await page.evaluate(text => Object.keys(sessionStorage).find(key => sessionStorage.getItem(key) === text), text)
  expect(key).toBeTruthy()
  await page.goto('about:blank')

  const tab = await page.context().newPage()
  try {
    await tab.goto(new URL(path, workspace.url).href)
    await signOutFromMenu(tab)
    await tab.waitForURL(new URL('/', workspace.url).href)
    await expect(tab.getByLabel('Email address', { exact: true })).toBeVisible()
    workspace.expireEmailDeliveryCooldown()
    await signIn(tab)
    expect(await accountId()).toBe(originalAccount)
    await page.goto(new URL(path, workspace.url).href)
    await expect(composer).toHaveValue('')
    expect(await page.evaluate(key => key && sessionStorage.getItem(key), key)).toBeNull()
  }
  finally {
    await tab.close()
  }
})

async function newDraftTestSession(page: Page, workspace: Workspace) {
  workspace.expireEmailDeliveryCooldown()
  const origin = workspace.url
  const challenge = await page.request.post(`${origin}/api/account/email-code`, {
    headers: { origin },
    data: { email: workspace.emailProof().email },
  })
  expect(challenge.ok()).toBe(true)
  const verification = await page.request.post(`${origin}/api/account/verify`, {
    headers: { origin },
    data: { challenge: (await challenge.json()).challenge, code: workspace.emailProof().code },
  })
  expect(verification.ok()).toBe(true)
  return verification.json()
}

isolatedWorkspaceTest('remote device revocation scrubs session drafts and Account return snapshots before sign-in', async ({ page, browser, workspace }) => {
  const path = workspacePath('/chats')
  await page.goto(path)
  await signIn(page)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Draft created on the revoked device')
  await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
  await expect(back).toHaveAttribute('href', /[?&]cairn_account_drafts=[a-f0-9-]+/)
  const savedLink = new URL((await back.getAttribute('href'))!, page.url()).href

  const url = `${workspace.url}/api/account`
  const current = await (await page.request.get(`${url}/session`)).json()
  const devices = await (await page.request.get(`${url}/sessions`)).json()
  const revoked = devices.sessions.find((session: { current: boolean }) => session.current)
  expect(revoked?.id).toBeTruthy()
  const storedDrafts = () => page.evaluate(() => ({
    session: Object.keys(sessionStorage).filter(key => key.startsWith('cairn-chat-draft')),
    account: Object.keys(localStorage).filter(key => key.startsWith('cairn-account-drafts:')),
  }))
  const before = await storedDrafts()
  expect(before.session.length).toBeGreaterThan(0)
  expect(before.account).toHaveLength(1)
  const accountUrl = page.url()
  await page.goto('about:blank')

  const secondDevice = await browser.newContext()
  try {
    const other = await secondDevice.newPage()
    const session = await newDraftTestSession(other, workspace)
    expect(session.account.id).toBe(current.account.id)
    const revoke = await other.request.delete(`${url}/sessions/${revoked.id}`, {
      headers: { 'origin': workspace.url, 'x-csrf-token': session.csrf },
    })
    expect(revoke.status()).toBe(204)

    await page.route(`${url}/session`, route => route.fulfill({ status: 503 }), { times: 1 })
    await page.goto(accountUrl)
    await expect(page.getByText('Unable to reach Cairn. Please try again.', { exact: true })).toBeVisible()
    expect(await storedDrafts()).toEqual(before)

    await page.reload()
    await expect(page.getByLabel('Email address')).toBeVisible()
    expect(await storedDrafts()).toEqual({ session: [], account: [] })
    workspace.expireEmailDeliveryCooldown()
    await signIn(page)
    expect((await (await page.request.get(`${url}/session`)).json()).account.id).toBe(current.account.id)
    await page.goto(savedLink)
    await expect(composer).toHaveValue('')
    expect((await storedDrafts()).account).toEqual([])
  }
  finally {
    await secondDevice.close()
  }
})

for (const [title, mode] of [
  ['path-based OAuth returns to the requested page through an opaque ID', 'return'],
  ['Browser Back from Google then reloading keeps the signed-out return', 'back'],
  ['reloading after path-based OAuth cancellation keeps the return for retry', 'retry'],
  ['path-based OAuth returns to the requested page when session storage is full', 'quota'],
] as const) {
  isolatedWorkspaceTest(title, async ({ page, workspace }) => {
    const destination = new URL(workspacePath('/chats'), workspace.url).href
    const provider = new URL('/fixture-oauth?state=opaque-state', workspace.url)
    provider.hostname = '127.0.0.1'
    const callback = new URL('/fixture-oauth-callback?state=opaque-state', workspace.url)
    const cancelled = new URL('/?sign_in_error=oauth', workspace.url)
    await page.route('**/api/account/options', async (route) => {
      const response = await route.fetch()
      await route.fulfill({ response, json: { ...await response.json(), google: true } })
    })
    let returnId: string
    await page.route('**/api/account/oauth/google/start', (route) => {
      returnId = route.request().postDataJSON().returnId
      expect(returnId).toMatch(/^[a-f0-9-]{36}$/)
      return route.fulfill({ json: { url: provider.href } })
    })
    await page.route(provider.href, (route) => {
      cancelled.searchParams.set('cairn_oauth_return', returnId)
      return route.fulfill({
        contentType: 'text/html',
        body: `<a href="${callback.href}">Authorize fixture sign-in</a>
          <a href="${cancelled.href}">Cancel fixture sign-in</a>`,
      })
    })
    await page.route(callback.href, async (route) => {
      await newDraftTestSession(page, workspace)
      const returned = new URL(workspace.url)
      returned.searchParams.set('cairn_oauth_return', returnId)
      await route.fulfill({
        contentType: 'text/html',
        body: `<script>location.replace(${JSON.stringify(returned.href)})</script>`,
      })
    })

    await page.goto(destination)
    const google = page.getByRole('button', { name: 'Continue with Google', exact: true })
    if (mode === 'quota')
      await fillSessionStorage(page)

    await google.click()
    if (mode === 'back') {
      await expect(page.getByRole('link', { name: 'Authorize fixture sign-in', exact: true })).toBeVisible()
      await page.goBack()
      await expect(page).toHaveURL(destination)
      await page.reload()
      await expect(page).toHaveURL(destination)
      await google.click()
    }

    if (mode === 'retry') {
      await page.getByRole('link', { name: 'Cancel fixture sign-in', exact: true }).click()
      await expect(page.getByText('Sign-in was cancelled or could not be verified.', { exact: false })).toBeVisible()
      await expect(page).toHaveURL(destination)
      await page.reload()
      await expect(page).toHaveURL(destination)
      await google.click()
    }

    await page.getByRole('link', { name: 'Authorize fixture sign-in', exact: true }).click()
    await expect(page).toHaveURL(destination)
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeEditable()
    expect(await page.evaluate(() => Object.keys(localStorage).filter(key => key.startsWith('cairn-installation-return:')))).toEqual([])
  })
}

async function inviteDraftMember(ownerPage: Page, memberPage: Page, workspace: Workspace, agentId: string, email: string) {
  const owner = await (await ownerPage.request.get(`${workspace.url}/api/account/session`)).json()
  const invitation = await ownerPage.request.post(`${workspace.url}/api/installations/${workspace.installationId}/sharing/invitations`, {
    headers: { 'origin': workspace.url, 'x-csrf-token': owner.csrf },
    data: { email },
  })
  expect(invitation.ok()).toBe(true)

  await memberPage.goto(workspace.url)
  await memberPage.getByLabel('Email address', { exact: true }).fill(email)
  await memberPage.getByRole('button', { name: 'Send code', exact: true }).click()
  await expect.poll(() => workspace.emailProof().code).not.toBe('')
  await memberPage.getByLabel('Email code', { exact: true }).fill(workspace.emailProof().code)
  await memberPage.getByRole('button', { name: 'Sign in', exact: true }).click()
  await memberPage.getByRole('button', { name: 'Accept invitation', exact: true }).click()
  await expect(memberPage).toHaveURL(new URL(workspacePath('/'), workspace.url).href)
  await expect(memberPage.getByRole('status', { name: 'Installation availability', exact: true })).toBeVisible()

  const member = await (await memberPage.request.get(`${workspace.url}/api/account/session`)).json()
  const accountId = member.account.id
  await workspace.api(`/api/agents/${agentId}/accounts/${accountId}`, 'PUT', { agentId, accountId })
}

isolatedWorkspaceTest('signing out scrubs the recovered Owner draft before a Member opens the shared conversation in the same tab', async ({ page, browser, workspace }) => {
  const agent = workspace.service.agent({ name: 'Shared research agent' })
  const chat = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
  const conversation = workspacePath(`/chats/${chat.slug}`)
  await page.goto(conversation)
  await signIn(page)

  const memberContext = await browser.newContext()
  const cookies = await (async () => {
    try {
      const memberPage = await memberContext.newPage()
      await inviteDraftMember(page, memberPage, workspace, agent.id, 'shared-draft-member@example.test')
      return await memberContext.cookies(workspace.url)
    }
    finally {
      await memberContext.close()
    }
  })()

  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const text = 'Owner’s private draft in the shared conversation'
  await expect(composer).toBeEditable()
  await fillSessionStorage(page)
  await composer.fill(text)
  expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(false)
  await page.evaluate(() => sessionStorage.removeItem('test-quota-padding'))
  await page.reload()
  await expect(composer).toHaveValue(text)
  expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(true)

  await signOutFromMenu(page)
  await page.waitForURL(new URL('/', workspace.url).href)
  await expect(page.getByLabel('Email address', { exact: true })).toBeVisible()
  expect(await page.evaluate(text => [...Object.values(sessionStorage), ...Object.values(localStorage)].some(value => value.includes(text)), text)).toBe(false)
  await page.context().addCookies(cookies)

  const accessible = await page.request.get(`${workspace.url}/api/installations/${workspace.installationId}/api/chats/${chat.id}`)
  expect(accessible.ok()).toBe(true)
  await page.goto(conversation)
  await expect(composer).toBeEditable()
  await expect(composer).toHaveValue('')
})

isolatedWorkspaceTest('reloading Settings keeps a quota-backed draft and Plan choice through Back to Cairn', async ({ page, workspace }) => {
  await enableChatPlan(workspace.api)
  const chatsUrl = new URL(workspacePath('/chats'), workspace.url).href
  await page.goto(chatsUrl)
  await signIn(page)

  const text = 'Draft kept across Settings gear and reload'
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const plan = page.getByRole('button', { name: 'Plan first', exact: true })
  await expect(plan).toBeEnabled()
  await fillSessionStorage(page)
  await composer.fill(text)
  await plan.click()
  await expect(plan).toHaveAttribute('aria-pressed', 'true')
  expect(await page.evaluate(value => Object.values(sessionStorage).includes(value), text)).toBe(false)

  await page.getByRole('complementary', { name: 'Sidebar' }).getByRole('link', { name: 'Settings', exact: true }).click()
  await expect(page).toHaveURL(new URL(workspacePath('/settings'), workspace.url).href)
  await page.reload()
  await expect(page).toHaveURL(new URL(workspacePath('/settings'), workspace.url).href)

  await page.getByRole('complementary', { name: 'Sidebar' }).getByRole('link', { name: 'Back to Cairn', exact: true }).click()
  await expect(page).toHaveURL(chatsUrl)
  await expect(composer).toHaveValue(text)
  await expect(plan).toHaveAttribute('aria-pressed', 'true')
})

isolatedWorkspaceTest('the settings list opens each part of a page, from the pointer, the keyboard and its address', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 620 })
  await page.goto(workspacePath('/settings/account'))
  await signIn(page)
  const sections = page.getByRole('navigation', { name: 'Settings sections', exact: true })
  const scroller = page.getByRole('main').locator('.page')
  const heading = (name: string) => page.getByRole('heading', { name, exact: true })
  const distance = (name: string) => heading(name).evaluate((element) => {
    const owner = element.closest('.page')!
    const top = element.getBoundingClientRect().top - owner.getBoundingClientRect().top
    // The last part of a page stops where the page ends.
    const atEnd = owner.scrollTop + owner.clientHeight >= owner.scrollHeight - 1
    return atEnd && top >= 0 && top < owner.clientHeight ? 0 : top
  })
  const expectOpened = async (name: string) => {
    await expect.poll(() => distance(name)).toBeLessThan(80)
    expect(await distance(name)).toBeGreaterThanOrEqual(0)
  }

  await expect(heading('Where you are signed in')).toBeVisible()
  await expect(sections.locator('[aria-current]')).toHaveText('Account')

  await sections.getByRole('link', { name: 'Appearance', exact: true }).click()
  await expect(page).toHaveURL(/\/settings\/account#appearance$/)
  await expectOpened('Appearance')
  await expect(sections.locator('[aria-current]')).toHaveText('Appearance')
  await expect(sections.locator('[aria-current]')).toHaveAttribute('aria-current', 'location')

  // Asked for again, after the person scrolled away.
  await page.mouse.move(800, 300)
  await page.mouse.wheel(0, -4000)
  await expect.poll(() => scroller.evaluate(element => element.scrollTop)).toBe(0)
  await sections.getByRole('link', { name: 'Appearance', exact: true }).click()
  await expectOpened('Appearance')

  // The address also says where the person came from, with which drafts: a part of the page keeps that.
  await page.goto(workspacePath('/settings/account?return_to=%2Fchats#appearance'))
  await expect(sections.locator('[aria-current]')).toHaveText('Appearance')
  await sections.getByRole('link', { name: 'Notifications', exact: true }).focus()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/settings\/account\?.*return_to=.*#notifications$/)
  await expect(heading('Notifications')).toBeFocused()

  await sections.getByRole('link', { name: 'Access tokens', exact: true }).focus()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/settings\/installation#tokens$/)
  await expect(heading('Access tokens and connected apps')).toBeFocused()
  await expectOpened('Access tokens and connected apps')

  // A confirmation takes the place of the section that asked for it: the list still leads there.
  await page.getByRole('region', { name: 'People', exact: true }).getByRole('button', { name: 'Confirm identity', exact: true }).click()
  await expect(heading('Confirm identity')).toBeFocused()
  await sections.getByRole('link', { name: 'People', exact: true }).focus()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/settings\/installation#people$/)
  await expect(heading('Confirm identity')).toBeFocused()
  await page.getByRole('button', { name: 'Back to people', exact: true }).click()

  await page.goBack()
  await expect(page).toHaveURL(/\/settings\/installation#tokens$/)
  await page.goBack()
  await expect(page).toHaveURL(/\/settings\/account\?.*#notifications$/)
  await expect(sections.locator('[aria-current]')).toHaveText('Notifications')

  // The parts above load after the page opens.
  await page.goto(workspacePath('/settings/installation#changes'))
  await expectOpened('Recent changes')
  await expect(heading('Worker environment')).toBeVisible()
  await expectOpened('Recent changes')

  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/settings'))
  await expect(sections.getByRole('link', { name: 'Account', exact: true })).toBeVisible()
  await expect(sections.getByRole('link', { name: 'Notifications', exact: true })).toHaveCount(0)
})

isolatedWorkspaceTest('devices of the same kind stay apart, and an unread history is not an empty one', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/settings/account'))
  await signIn(page)
  const chrome = (version: number) => `Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${version}.0.0.0 Safari/537.36`
  await page.route('**/api/account/sessions', route => route.fulfill({
    json: {
      sessions: [140, 141].map((version, index) => ({
        id: `device-${version}`,
        device: chrome(version),
        createdAt: `2026-12-0${index + 1}T10:00:00Z`,
        expiresAt: '2027-01-01T10:00:00Z',
        current: index === 0,
      })),
    },
  }))
  await page.reload()
  await expect(page.getByText(chrome(140), { exact: true })).toBeVisible()
  await expect(page.getByText(chrome(141), { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: /^Sign out Chrome on Linux, signed in .*2026/ })).toHaveCount(1)

  await page.route('**/api/account/audit', route => route.fulfill({ status: 503, json: { error: 'Try later.' } }))
  await page.reload()
  await expect(page.getByText('Your access history could not be read.', { exact: true })).toBeVisible()
  await expect(page.getByText('No recent access changes.', { exact: true })).toHaveCount(0)
  // The devices were read: they do not wait for the history.
  await expect(page.getByText(chrome(141), { exact: true })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)

  await page.route('**/api/account/sessions/device-141', route => route.fulfill({ status: 204 }))
  await page.route('**/api/account/sessions', route => route.fulfill({ status: 503, json: { error: 'Try later.' } }))
  await page.getByRole('button', { name: /^Sign out Chrome on Linux, signed in .*2026/ }).click()
  await expect(page.getByRole('alert')).toHaveText('Signed out, but your devices could not be read again.')
  await expect(page.getByRole('listitem').getByRole('alert')).toHaveCount(0)
  await expect(page.getByText(chrome(141), { exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Sign out this device', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Where you are signed in' })).toBeFocused()
})

isolatedWorkspaceTest('a part whose page cannot be read leaves the keyboard on that page in the list', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/settings/account'))
  await signIn(page)
  const fail = Promise.withResolvers<void>()
  await page.route(/\/api\/settings$/, async (route) => {
    await fail.promise
    await route.fulfill({ status: 503, json: { error: 'The installation is restarting.' } })
  })
  // The menu ignores keys while the installation is still opening.
  await expect(sectionLink(page, 'Access tokens')).toBeEnabled()
  await sectionLink(page, 'Access tokens').focus()
  await page.keyboard.press('Enter')
  await expect(page).toHaveURL(/\/settings\/installation#tokens$/)
  await expect(sectionLink(page, 'Access tokens')).toBeFocused()
  fail.resolve()
  await expect(page.getByRole('alert').filter({ hasText: 'The installation is restarting.' })).toBeVisible()
  await expect(sectionLink(page, 'Access tokens')).toHaveCount(0)
  await expect(sectionLink(page, 'Installation')).toBeFocused()

  // The address still names the part that left: its page opens on its title instead.
  await page.keyboard.press('Enter')
  await expect(page.getByRole('heading', { name: /^Installation(?: “.*”)?$/, level: 2 })).toBeFocused()
  await expect(page).toHaveURL(/\/settings\/installation$/)
})

isolatedWorkspaceTest('a new page asked for a part it cannot read opens on its title for the keyboard', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/settings/account'))
  await signIn(page)
  await page.route(/\/api\/settings$/, route => route.fulfill({ status: 503, json: { error: 'The installation is restarting.' } }))
  await page.goto(workspacePath('/settings/installation?cairn_workspace_keyboard=destination#tokens'))
  await expect(page.getByRole('alert').filter({ hasText: 'The installation is restarting.' })).toBeVisible()
  await expect(page.getByRole('heading', { name: /^Installation(?: “.*”)?$/, level: 2 })).toBeFocused()
})

isolatedWorkspaceTest('a control that waits for its answer gets the keyboard back when the rows after it change', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let answered = Promise.resolve()
  const members = ['first', 'second'].map(name => ({ id: name, email: `${name}@example.test` }))
  await page.route('**/api/installations/*/sharing', async (route) => {
    await answered
    await route.fulfill({ json: { members, invitations: [] } })
  })
  await page.route('**/api/installations/*/sharing/members/*', async (route) => {
    await answered
    await route.fulfill({ status: 403, json: { error: 'Confirm your identity first.' } })
  })
  await page.goto(workspacePath('/settings/installation'))
  await signIn(page)

  const people = page.getByRole('region', { name: 'People', exact: true })
  // The first reading also disables these controls.
  await expect(people.getByText('second@example.test', { exact: true })).toBeVisible()
  for (const name of ['Refresh people', 'Remove first@example.test']) {
    const answer = Promise.withResolvers<void>()
    answered = answer.promise
    const control = people.getByRole('button', { name, exact: true })
    await control.focus()
    await page.keyboard.press('Enter')
    await expect(control).toBeDisabled()
    // Chromium takes the keyboard away from a disabled control when it next draws the page; WebKit may leave it there.
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
    answer.resolve()
    await expect(control).toBeEnabled()
    await expect(control).toBeFocused()
  }

  await expect(people.getByRole('alert')).toContainText('Confirm your identity first.')
})

isolatedWorkspaceTest('a failed copy leaves what is being read alone', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.addInitScript(() => Object.defineProperty(navigator, 'clipboard', { value: { writeText: () => Promise.reject(new Error('blocked')) } }))
  await page.goto(workspacePath('/settings/installation'))
  await signIn(page)
  const connect = page.getByRole('region', { name: 'Connect from ChatGPT or Claude', exact: true })
  await expect(connect).toBeVisible()

  // Known settings show at once on the next visit, while what has access is read again.
  let answer = () => {}
  const held = new Promise<void>(resolve => answer = resolve)
  await page.route(/\/tokens$/, async (route) => {
    await held
    await route.fallback()
  })
  await sectionLink(page, 'Account').click()
  await expect(connect).toHaveCount(0)
  await sectionLink(page, 'Installation').click()
  await expect(page.getByText('Loading clients…', { exact: true })).toBeVisible()
  await connect.getByRole('button', { name: 'Copy MCP URL', exact: true }).click()
  await expect(connect.getByRole('alert')).toContainText('Clipboard unavailable')
  await expect(page.getByText('Loading clients…', { exact: true })).toBeVisible()
  answer()
  await expect(page.getByText('No external clients have access yet.', { exact: true })).toBeVisible()
  await expect(connect.getByRole('alert')).toContainText('Clipboard unavailable')
})

isolatedWorkspaceTest('a refused Plan switch goes back and says why', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/settings/installation'))
  await signIn(page)
  const plan = page.getByRole('switch', { name: 'Offer Plan in the composer', exact: true })
  await expect(plan).toBeVisible()
  const before = await plan.isChecked()
  await page.route('**/api/settings/chat-plan', route => route.request().method() === 'PUT'
    ? route.fulfill({ status: 503, json: { error: 'The installation is restarting.' } })
    : route.fallback())
  await plan.focus()
  await page.keyboard.press('Space')
  await expect(page.getByRole('region', { name: 'Chat Plan mode', exact: true }).getByRole('alert')).toContainText('The installation is restarting.')
  await expect(plan).toBeChecked({ checked: before })
  await expect(plan).toBeFocused()
})
