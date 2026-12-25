import type { Page } from '@playwright/test'
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { limits, seedCodexAccount } from './accounts'
import {
  expect,
  initializeRepository,
  signIn,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectTarget, openSettings, sectionLink } from './navigation'

test('a project card says what happens in it and starts a task there', async ({ page, workspace }) => {
  initializeRepository(workspace.projectPath)
  // Nothing runs in this one, so nothing is fetched from its address.
  const notes = join(workspace.projectPath, 'field-notes')
  await mkdir(notes, { recursive: true })
  initializeRepository(notes)
  execFileSync('git', ['-C', notes, 'remote', 'add', 'origin', 'https://github.com/studio/field-notes.git'])
  workspace.service.project({
    name: 'Field notes',
    description: 'Guides',
    path: notes,
    baseBranch: 'main',
  })
  const system = (await workspace.api('/api/projects')).projects.find((project: { name: string }) => project.name === 'Design system')
  workspace.service.agent({ name: 'Writer', access: { projects: [system.id] } })
  const chat = await workspace.api('/api/chats', 'POST', { projectId: system.id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Rebuild the settings page. fixture:chat-hang' })

  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  const card = (name: string) => page.getByTestId('project-card').filter({ has: page.getByRole('heading', { name, exact: true }) })
  const work = card('Design system').getByRole('link', { name: /^Main agent is working on / })
  await expect(work).toBeVisible({ timeout: 20000 })
  await expect(card('Design system')).toContainText('Local project')
  await expect(card('Design system')).toContainText('Every agent can work here')
  await expect(card('Field notes')).toContainText('No recent conversation')
  await expect(card('Field notes')).toContainText('main · studio/field-notes')
  await expect(card('Field notes')).toContainText('Open to Main agent, Release engineer')

  // The list beside the page counts the same work.
  await expect(sectionLink(page, 'Projects')).toHaveAccessibleDescription(/^\d+, 1 at work$/)

  // The menu works from the keyboard and gives the focus back to its button.
  const more = page.getByRole('button', { name: 'More for Design system', exact: true })
  await more.press('Enter')
  await expect(page.getByRole('menuitem', { name: 'Edit Design system', exact: true })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(more).toBeFocused()

  await work.click()
  await expect(page).toHaveURL(/\/chats\//)
  await page.goBack()
  await page.getByRole('link', { name: 'New task in Design system', exact: true }).click()
  await expectTarget(page, 'Project', 'Design system')
})

test('a project card puts what waits for the person first', async ({ page, workspace }) => {
  const system = (await workspace.api('/api/projects')).projects.find((project: { name: string }) => project.name === 'Design system')
  // This agent asks for an environment the test installation does not have.
  const writer = workspace.service.agent({ name: 'Writer', access: { projects: [system.id] } })
  const failed = await workspace.api('/api/chats', 'POST', { projectId: system.id, agentId: writer!.id })
  await workspace.api(`/api/chats/${failed.id}/messages`, 'POST', { id: randomUUID(), text: 'Rename the tokens' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${failed.id}`)).execution?.status, { timeout: 20000 }).toBe('failed')
  const working = await workspace.api('/api/chats', 'POST', { projectId: system.id })
  await workspace.api(`/api/chats/${working.id}/messages`, 'POST', { id: randomUUID(), text: 'Rebuild the settings page. fixture:chat-hang' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${working.id}`)).execution?.status, { timeout: 20000 }).toBe('running')

  await page.goto(workspacePath('/projects'))
  await signIn(page)
  const card = page.getByTestId('project-card').filter({ has: page.getByRole('heading', { name: 'Design system', exact: true }) })
  await expect(card.getByRole('link', { name: 'Rename the tokens', exact: true })).toBeVisible()
  await expect(card).toContainText('Failed')
})

test('adding an account for a coding agent that has none leaves the keyboard on the page', async ({ page, workspace }) => {
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  workspace.service.agent({ name: 'Reviewer', provider: 'claude' })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add Claude Code account', exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Continue to sign-in' }).click()
  const dialog = page.getByRole('dialog', { name: 'Connect your Claude account' })
  await dialog.getByLabel('Claude authorization code').fill('fixture-code')
  await dialog.getByRole('button', { name: 'Finish sign-in' }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Accounts', exact: true })).toBeFocused()

  // Opened from a control that stays, the next one gives the focus back to it.
  const add = page.getByRole('button', { name: 'Add account', exact: true })
  await add.click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(add).toBeFocused()
})

test('a finished sign-in gives the focus back to Add account', async ({ page }) => {
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const add = page.getByRole('dialog', { name: 'Add an account' })
  await add.getByRole('radio', { name: /Claude Code/ }).click()
  await add.getByRole('button', { name: 'Continue to sign-in' }).click()
  const dialog = page.getByRole('dialog', { name: 'Connect your Claude account' })
  await dialog.getByLabel('Claude authorization code').fill('fixture-code')
  await dialog.getByRole('button', { name: 'Finish sign-in' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Add account', exact: true })).toBeFocused()
})

test('Connections shows the accounts and the tools in use, and what waits for the owner', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  await workspace.api('/api/mcps', 'POST', {
    name: 'Tickets',
    transport: 'http',
    url: 'https://tickets.example.com/mcp',
    auth: 'none',
  })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  // Never tested, the server waits for its owner: the list says so before the page is opened.
  await expect(sectionLink(page, 'Connections')).toHaveAccessibleDescription('1 needs you')

  await openSettings(page, 'Connections')
  const studio = page.getByRole('region', { name: 'Codex accounts' }).getByRole('button', { name: /^Studio,/ })
  await expect(studio).toBeVisible()
  await expect(studio).toHaveAccessibleDescription(/Codex.*66% left.*61% left/)
  const tickets = page.getByTestId('tool-card').filter({ hasText: 'Tickets' })
  await expect(tickets).toContainText('Not tested yet')

  const connect = page.getByRole('button', { name: 'Connect something', exact: true })
  await connect.click()
  await page.getByRole('menuitem', { name: 'An MCP server', exact: true }).click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(connect).toBeFocused()

  await tickets.click()
  await expect(page).toHaveURL(/\/mcps\//)
  await expect(page.getByRole('heading', { name: 'Tickets', exact: true })).toBeVisible()

  await page.getByRole('navigation', { name: 'Connections', exact: true }).getByRole('link', { name: 'All', exact: true }).click()
  await page.getByRole('link', { name: 'See every plugin', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Plugins', exact: true })).toBeVisible()
})

test('a paused account says which runs wait for it, on a phone too', async ({ page, workspace }) => {
  await seedCodexAccount(workspace, 'Personal', limits(), { enabled: false })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await expect(page.getByRole('region', { name: 'Codex accounts' })).toContainText('Codex runs wait until you resume an account.')
  await expect.poll(() => page.getByRole('main').evaluate(main => Math.max(...[main, ...main.querySelectorAll('*')]
    .filter(element => /auto|scroll/.test(getComputedStyle(element).overflowY))
    .map(element => element.scrollWidth - element.clientWidth)))).toBeLessThanOrEqual(1)

  await page.goto(workspacePath('/settings'))
  await expect(sectionLink(page, 'Connections')).toHaveAccessibleDescription(/needs? you$/)
})

/** Answers the reads of the MCP servers normally until told to fail or to hold them. */
async function serversRead(page: Page) {
  await useRelayForHttpMocks(page)
  const control = { failing: false, held: undefined as Promise<void> | undefined, asked: () => {} }
  await page.route(/\/api\/mcps$/, async (route) => {
    if (route.request().method() === 'GET') {
      control.asked()
      await control.held
      if (control.failing)
        return route.fulfill({ status: 500, json: { error: 'The servers are out of reach.' } })
    }

    return route.continue()
  })
  return {
    fail: (failing: boolean) => control.failing = failing,
    /** Holds the next reads: `asked` once one arrives, and `answer` lets them go. */
    hold() {
      const asked = Promise.withResolvers<void>()
      const answer = Promise.withResolvers<void>()
      control.asked = asked.resolve
      control.held = answer.promise
      return { asked: asked.promise, answer: answer.resolve }
    },
  }
}

test('an empty list of servers keeps the keyboard in place while it is read again', async ({ page }) => {
  const servers = await serversRead(page)
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/mcps'))
  await signIn(page)
  const add = page.getByRole('button', { name: 'Add your first MCP', exact: true })
  await expect(add).toBeVisible()
  await add.focus()

  const { asked, answer } = servers.hold()
  // Coming back to the tab reads what the list beside the page shows.
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await asked
  await expect(page.getByText('Loading connections…')).toHaveCount(0)
  await expect(add).toBeFocused()

  answer()
  await expect(add).toBeFocused()
})

test('a list of servers that failed keeps its message and the keyboard while it is read again', async ({ page }) => {
  const servers = await serversRead(page)
  servers.fail(true)
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/mcps'))
  await signIn(page)
  const failure = page.getByRole('alert').filter({ hasText: 'The servers are out of reach.' })
  const retry = failure.getByRole('button', { name: 'Try again', exact: true })
  await expect(retry).toBeVisible()
  await retry.focus()

  const { asked, answer } = servers.hold()
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await asked
  await expect(retry).toBeFocused()

  servers.fail(false)
  answer()
  await expect(failure).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Add your first MCP', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'MCP servers', exact: true })).toBeFocused()
})

for (const [path, heading] of [['/connections', 'Tools'], ['/plugins', 'Plugins']] as const) {
  test(`reading the plugins again from ${path} leaves the keyboard on the page`, async ({ page }) => {
    await useRelayForHttpMocks(page)
    let failing = true
    await page.route(/\/api\/plugins$/, route => failing
      ? route.fulfill({ status: 503, json: { error: 'The plugins are out of reach.' } })
      : route.continue())
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(workspacePath(path))
    await signIn(page)
    const failure = page.getByRole('alert').filter({ hasText: 'The plugins are out of reach.' })
    const retry = failure.getByRole('button', { name: 'Try again', exact: true })
    await retry.focus()

    failing = false
    await retry.press('Enter')
    await expect(failure).toHaveCount(0)
    await expect(page.getByRole('heading', { name: heading, exact: true })).toBeFocused()
  })
}

test('servers do not say that no agent uses them when the agents could not be read', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const tickets = await workspace.api('/api/mcps', 'POST', {
    name: 'Tickets',
    transport: 'http',
    url: 'https://tickets.example.com/mcp',
    auth: 'none',
  })
  await page.route(/\/api\/mcps$/, async (route) => {
    if (route.request().method() !== 'GET')
      return route.continue()
    const response = await route.fetch()
    const output = await response.json() as { mcps: { id: string }[] }
    return route.fulfill({ response, json: { ...output, mcps: output.mcps.map(server => server.id === tickets.id ? { ...server, state: 'connected' } : server) } })
  })
  let failing = true
  await page.route(/\/api\/agents$/, route => failing
    ? route.fulfill({ status: 503, json: { error: 'The agents are out of reach.' } })
    : route.continue())
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/mcps'))
  await signIn(page)
  const row = page.locator('.mcp-row').filter({ hasText: 'Tickets' })
  await expect(row).toContainText('Not known yet')
  await expect(row).not.toContainText('No agent yet')

  failing = false
  await page.getByRole('alert').getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(row).not.toContainText('Not known yet')
})

test('an account whose usage was read long ago says so', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  let stale = true
  await page.route(/\/api\/accounts$/, async (route) => {
    const response = await route.fetch()
    const value = await response.json()
    return route.fulfill({ response, json: { ...value, accounts: value.accounts.map((account: object) => ({ ...account, stale })) } })
  })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  const studio = page.getByRole('button', { name: /^Studio,/ })
  await expect(studio).toHaveAccessibleDescription(/Out of date.*66% left/)
  await expect(studio.getByText('Out of date', { exact: true })).toBeVisible()

  stale = false
  await expect(studio).not.toContainText('Out of date', { timeout: 10000 })
})

test('a lost connection does not leave the servers said to be missing while they are read again', async ({ page }) => {
  const servers = await serversRead(page)
  await page.goto(workspacePath('/mcps'))
  await signIn(page)
  const add = page.getByRole('button', { name: 'Add your first MCP', exact: true })
  await expect(add).toBeVisible()

  const { asked, answer } = servers.hold()
  await page.evaluate(() => window.dispatchEvent(new Event('offline')))
  await expect(add).toHaveCount(0)
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await asked
  await expect(page.getByText('Loading connections…')).toBeVisible()
  await expect(add).toHaveCount(0)

  answer()
  await expect(add).toBeVisible()
})

test('accounts that could not be read are not said to be missing', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let failing = true
  await page.route(/\/api\/accounts(?:\/refresh)?$/, route => failing
    ? route.fulfill({ status: 503, json: { error: 'The accounts are out of reach.' } })
    : route.continue())
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  const none = page.getByText('No account yet.')
  await expect(page.getByRole('alert').filter({ hasText: 'The accounts are out of reach.' })).toBeVisible()
  await expect(none).toHaveCount(0)

  failing = false
  await page.getByRole('button', { name: 'Check usage now', exact: true }).click()
  await expect(none).toBeVisible()
})

test('lists that fail together are reported once', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route(/\/api\/(?:agents|projects|mcps)$/, route => route.request().method() === 'GET'
    ? route.fulfill({ status: 500, json: { error: 'Something broke.' } })
    : route.continue())
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  const failures = page.getByRole('main').getByRole('alert').filter({ hasText: 'Something broke.' })
  await expect(failures).toHaveCount(1)

  await openSettings(page, 'Connections')
  await expect(page.getByRole('heading', { name: 'Accounts', exact: true })).toBeVisible()
  await expect(failures).toHaveCount(1)
})
