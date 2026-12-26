import type { Page } from '@playwright/test'
import type { PluginConnection } from '../../apps/web/src/plugins'
import type { Account, SignIn } from '../../packages/contracts/accounts'
import type { McpView } from '../../packages/contracts/mcp'
import { Buffer } from 'node:buffer'
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { mcpProvider } from '../fixtures/mcp-provider'
import { limits, seedCodexAccount } from './accounts'
import {
  expect,
  expectSingleScroll,
  initializeRepository,
  signIn,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectTarget, openSettings, sectionLink } from './navigation'
import { scheduleDefinition } from './schedule-fixture'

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

test('a project page gathers its conversations, rules, agents and code', async ({ page, workspace }) => {
  test.setTimeout(60000)
  initializeRepository(workspace.projectPath)
  const website = await workspace.service.project({
    name: 'Website',
    path: workspace.projectPath,
    description: 'The public site.',
    baseBranch: 'main',
    sourceMode: 'local',
  })
  const other = (await workspace.api('/api/projects')).projects.find((project: { name: string }) => project.name === 'Design system')
  const outside = workspace.service.agent({ name: 'Accountant', access: { projects: [other.id], skills: null, mcps: null } })
  const designer = workspace.service.agent({ name: 'Designer' })
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition('Morning check', designer.id, 'Check the pages', website.id), enabled: true })
  await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition('Elsewhere', designer.id, 'Go', other.id), enabled: true })
  await workspace.api('/api/chats', 'POST', { projectId: website.id, agentId: designer.id })
  await workspace.api('/api/chats', 'POST', { projectId: other.id })

  await page.goto(workspacePath('/projects'))
  await signIn(page)
  await page.getByRole('link', { name: 'Website', exact: true }).press('Enter')
  await expect(page).toHaveURL(workspacePath(`/projects/${website.id}`))
  await expect(page.getByRole('heading', { name: 'Website', level: 1 })).toBeFocused()
  const main = page.getByRole('main')
  await expect(main.getByText('The public site.', { exact: true })).toBeVisible()
  await expect(main.getByText('Nothing in progress here.', { exact: true })).toBeVisible()
  const work = main.getByRole('region', { name: 'Recent work', exact: true })
  await expect(work.getByRole('link')).toHaveCount(1)
  await expect(work.getByRole('link')).toContainText('Designer')

  const rules = main.getByRole('region', { name: 'Rules that start work here', exact: true })
  await expect(rules.getByRole('link')).toHaveCount(1)
  await expect(rules.getByRole('link')).toHaveAttribute('href', workspacePath(`/rules?rule=${rule.id}`))
  const enabled = rules.getByRole('switch', { name: 'Enable Morning check', exact: true })
  await enabled.press('Space')
  await expect(enabled).not.toBeChecked()

  const agents = main.getByRole('region', { name: 'Agents', exact: true })
  await expect(agents.getByRole('link', { name: 'Designer' })).toHaveAttribute('href', workspacePath(`/agents/${designer.id}`))
  await expect(agents.getByText(outside.name, { exact: true })).toHaveCount(0)
  // Opened from the keyboard, a page takes the focus its link leaves.
  const focusKept = () => page.evaluate(() => !!document.querySelector('#main-content')?.contains(document.activeElement))
  await agents.getByRole('link', { name: 'Designer' }).press('Enter')
  await expect(page.getByRole('heading', { name: 'Designer', level: 1 })).toBeFocused()
  await page.goBack()
  await rules.getByRole('link').press('Enter')
  await expect(page.getByRole('heading', { name: 'Morning check' })).toBeVisible()
  expect(await focusKept()).toBe(true)
  await page.goBack()
  await expect(main.getByRole('region', { name: 'Code', exact: true })).toContainText('The local branch main')
  await page.screenshot({ path: test.info().outputPath('project-page.png'), animations: 'disabled' })

  // Edited in place, it keeps its page; the keyboard goes back to what opened the form.
  const more = page.getByRole('button', { name: 'More for Website', exact: true })
  await more.press('Enter')
  await page.getByRole('menuitem', { name: 'Edit Website', exact: true }).press('Enter')
  const editor = page.getByRole('dialog', { name: 'Edit project' })
  await editor.getByLabel('Name', { exact: true }).fill('Public site')
  await editor.getByRole('button', { name: 'Save project', exact: true }).press('Enter')
  await expect(editor).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Public site', level: 1 })).toBeVisible()
  await expect(page.getByRole('button', { name: 'More for Public site', exact: true })).toBeFocused()

  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.getByRole('link', { name: 'Back to projects', exact: true })).toBeVisible()
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('project-page-phone.png'), animations: 'disabled', fullPage: true })
  await page.setViewportSize({ width: 1280, height: 800 })

  // Alone in the Fil, then a new conversation there.
  await page.getByRole('button', { name: 'More for Public site', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Show it alone in the Fil', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Show a project: Public site', exact: true })).toBeFocused()
  await page.goBack()
  await page.getByRole('heading', { name: 'Public site', level: 1 }).click()
  await page.keyboard.press('c')
  await expect(page).toHaveURL(workspacePath(`/chats?project=${website.id}`))
  await expectTarget(page, 'Project', 'Public site')
})

test('a project page left empty by a deletion says so, and deleting there returns to the list', async ({ page, workspace }) => {
  const website = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  await page.goto(workspacePath('/projects/00000000-0000-4000-8000-0000000000aa'))
  await signIn(page)
  await expect(page.getByText('This project no longer exists.')).toBeVisible()
  await page.getByRole('main').getByRole('link', { name: 'Back to projects', exact: true }).last().click()
  await page.getByRole('link', { name: 'Website', exact: true }).click()
  await expect(page).toHaveURL(workspacePath(`/projects/${website.id}`))
  await page.getByRole('button', { name: 'More for Website', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Delete Website', exact: true }).click()
  await page.getByRole('dialog', { name: 'Remove this item?' }).getByRole('button', { name: 'Remove', exact: true }).click()
  await expect(page).toHaveURL(workspacePath('/projects'))
  await expect(page.getByRole('link', { name: 'Website', exact: true })).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Projects', exact: true })).toBeFocused()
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

test('a project card puts a question before a later failure, and an unread result before a later conversation', async ({ page, workspace }) => {
  const system = (await workspace.api('/api/projects')).projects.find((project: { name: string }) => project.name === 'Design system')
  const start = async (text: string, agentId?: string) => {
    const chat = await workspace.api('/api/chats', 'POST', { projectId: system.id, agentId })
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text })
    return chat
  }

  const status = (id: string) => expect.poll(async () => (await workspace.api(`/api/chats/${id}`)).execution?.status, { timeout: 20000 })
  const unread = async (id: string) => (await workspace.api('/api/chats')).find((chat: { id: string }) => chat.id === id)?.unread
  // What ends before the first list is not to read.
  await workspace.api('/api/chats')
  const result = await start('Name the colours')
  await status(result.id).toBe('succeeded')
  const read = await start('Name the icons')
  await status(read.id).toBe('succeeded')

  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath(`/chats/${read.id}`))
  await signIn(page)
  await expect.poll(() => unread(read.id)).toBe(false)
  expect(await unread(result.id)).toBe(true)
  await page.goto(workspacePath('/projects'))
  const card = page.getByTestId('project-card').filter({ has: page.getByRole('heading', { name: 'Design system', exact: true }) })
  const link = card.getByRole('link').nth(1)
  await expect(link).toHaveText('Name the colours')
  await expect(card).toContainText('Unread')
  // Tall enough for a finger.
  for (const control of [link, card.getByRole('link', { name: 'Design system', exact: true })])
    expect((await control.boundingBox())!.height).toBeGreaterThanOrEqual(44)

  await start('Pick a font. fixture:cairn-question')
  await expect(link).toContainText('Pick a font')
  // This agent asks for an environment the test installation does not have.
  const writer = workspace.service.agent({ name: 'Writer', access: { projects: [system.id] } })
  const failed = await start('Rename the tokens', writer!.id)
  await status(failed.id).toBe('failed')
  await page.reload()
  await expect(link).toContainText('Pick a font')
})

test('a project card shows a queued conversation before an unread result', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const system = (await workspace.api('/api/projects')).projects.find((project: { name: string }) => project.name === 'Design system')
  const start = async (text: string) => {
    const chat = await workspace.api('/api/chats', 'POST', { projectId: system.id })
    await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text })
    return chat
  }

  await workspace.api('/api/chats')
  const waiting = await start('Rebuild the settings page')
  const result = await start('Name the colours')
  for (const chat of [waiting, result])
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')
  // The first one waits for its machine; the other one ended and is unread.
  const listed = await workspace.api('/api/chats')
  const chats = listed.map((chat: { id: string }) => chat.id === waiting.id
    ? {
        ...chat,
        status: 'queued',
        unread: false,
        finishedAt: null,
      }
    : chat)
  expect(chats.find((chat: { id: string }) => chat.id === result.id).unread).toBe(true)
  const batch = {
    events: [],
    state: {
      execution: null,
      chat: null,
      chats,
      artifacts: [],
    },
    reset: true,
    more: false,
  }
  await page.route('**/api/chats/stream?**', route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: 0\nevent: batch\ndata: ${JSON.stringify(batch)}\n\n`,
  }))

  await page.goto(workspacePath('/projects'))
  await signIn(page)
  const card = page.getByTestId('project-card').filter({ has: page.getByRole('heading', { name: 'Design system', exact: true }) })
  await expect(card.getByRole('link').nth(1)).toContainText('Rebuild the settings page')
  await expect(card).toContainText('Needs a free runner')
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

test('an account added elsewhere for a coding agent that had none leaves the keyboard on the page', async ({ page, workspace }) => {
  workspace.service.agent({ name: 'Reviewer', provider: 'codex' })
  workspace.service.store.set('codex-accounts-enabled', true)
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  const add = page.getByRole('button', { name: 'Add Codex account', exact: true })
  await add.focus()
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  await expect(add).toHaveCount(0, { timeout: 10000 })
  await expect(page.getByRole('heading', { name: 'Accounts', exact: true })).toBeFocused()
})

test('a finished sign-in gives the focus back to Add account', async ({ page }) => {
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const add = page.getByRole('dialog', { name: 'Add an account' })
  await add.getByRole('radio', { name: /Claude Code/ }).click()
  await add.getByRole('button', { name: 'Continue to sign-in' }).press('Enter')
  const dialog = page.getByRole('dialog', { name: 'Connect your Claude account' })
  // The step that begins replaces the button: the window holds the keyboard.
  await expect(dialog.getByRole('region', { name: 'Connect your Claude account' })).toBeFocused()
  await dialog.getByLabel('Claude authorization code').fill('fixture-code')
  await dialog.getByRole('button', { name: 'Finish sign-in' }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Add account', exact: true })).toBeFocused()
})

test('a sign-in tried again, then being verified, keeps the keyboard in its window', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let step: 'failed' | 'code' | 'verifying' = 'failed'
  let refusing = true
  const signingIn = (): SignIn => ({
    accountId: 'fixture',
    provider: 'claude',
    state: step === 'failed' ? 'failed' : 'pending',
    phase: step === 'verifying' ? 'verifying' : 'authorizing',
    url: 'https://claude.example.test/authorize',
    code: null,
    acceptsCode: step === 'code',
    expiresAt: null,
    error: step === 'failed' ? 'The code has expired.' : '',
  })
  await page.route(/\/api\/accounts(?:\/.*)?$/, async (route) => {
    const path = new URL(route.request().url()).pathname
    if (path.endsWith('/code') && refusing)
      return route.fulfill({ status: 503, json: { error: 'The code could not be sent.' } })
    if (route.request().method() === 'POST')
      step = path.endsWith('/code') ? 'verifying' : 'code'
    const response = await route.fetch({ url: route.request().url().replace(/\/api\/accounts.*$/, '/api/accounts'), method: 'GET', postData: undefined })
    return route.fulfill({ response, json: { ...await response.json(), signIn: signingIn() } })
  })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('dialog', { name: 'Let’s try that again' }).getByRole('button', { name: 'Try again', exact: true }).press('Enter')
  const content = page.getByRole('dialog').getByRole('region', { name: 'Connect your Claude account' })
  await expect(content).toBeFocused()
  await page.getByLabel('Claude authorization code').fill('fixture-code')
  const finish = page.getByRole('button', { name: 'Finish sign-in', exact: true })
  await finish.press('Enter')
  await expect(page.getByText('The code could not be sent.', { exact: true })).toBeVisible()
  await expect(finish).toBeFocused()
  refusing = false
  await page.keyboard.press('Enter')
  await expect(page.getByText('Verifying your account…', { exact: true })).toBeVisible()
  await expect(content).toBeFocused()
})

test('a sign-in that ends well leaves no refusal on the page', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let finished = false
  const signingIn = (): SignIn => ({
    accountId: 'fixture',
    provider: 'claude',
    state: finished ? 'complete' : 'pending',
    phase: 'authorizing',
    url: 'https://claude.example.test/authorize',
    code: null,
    acceptsCode: true,
    expiresAt: null,
    error: '',
  })
  await page.route(/\/api\/accounts(?:\/.*)?$/, async (route) => {
    if (route.request().url().endsWith('/code')) {
      // The installation has the code: only its answer is lost.
      finished = true
      return route.fulfill({ status: 503, json: { error: 'The code could not be sent.' } })
    }

    const response = await route.fetch()
    return route.fulfill({ response, json: { ...await response.json(), signIn: signingIn() } })
  })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByLabel('Claude authorization code').fill('fixture-code')
  await page.getByRole('button', { name: 'Finish sign-in', exact: true }).press('Enter')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Accounts', exact: true })).toBeVisible()
  await expect(page.getByText('The code could not be sent.', { exact: true })).toHaveCount(0)
})

/** An overview of the accounts in which someone else starts a Claude sign-in, once `start` is called. */
async function signInElsewhere(page: Page, answer: (accounts: Account[]) => Account[] = accounts => accounts) {
  const pending: SignIn = {
    accountId: 'fixture',
    provider: 'claude',
    state: 'pending',
    phase: 'authorizing',
    url: 'https://claude.example.test/authorize',
    code: null,
    acceptsCode: true,
    expiresAt: null,
    error: '',
  }
  let started = false
  let polls = 0
  let cancelled = 0
  await page.route(/\/api\/accounts(?:\/.*)?$/, async (route) => {
    if (route.request().method() === 'DELETE')
      cancelled++
    const response = await route.fetch()
    const overview = await response.json()
    // A refusal before signing in, or what else is read under this address.
    if (!Array.isArray(overview.accounts))
      return route.fulfill({ response })
    const signIn = started ? pending : null
    await route.fulfill({ response, json: { ...overview, accounts: answer(overview.accounts), signIn } })
    if (signIn)
      polls++
  })
  return {
    window: page.getByRole('dialog', { name: 'Connect your Claude account' }),
    cancelled: () => cancelled,
    /** Starts it, and leaves the page the time to read it twice. */
    async start() {
      started = true
      polls = 0
      await expect.poll(() => polls, { timeout: 15000 }).toBeGreaterThan(1)
    },
    async reset() {
      started = false
      await page.reload()
    },
  }
}

test('a sign-in started elsewhere waits for the form in use to close', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  let removed = false
  const elsewhere = await signInElsewhere(page, accounts => removed ? [] : accounts)
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: 'Connect something', exact: true }).click()
  await page.getByRole('menuitem', { name: 'An MCP server', exact: true }).click()
  const form = page.getByRole('dialog')
  await expect(form).toHaveCount(1)
  await elsewhere.start()
  await expect(form).toHaveCount(1)
  await page.keyboard.press('Escape')
  await expect(elsewhere.window).toBeVisible()
  expect(elsewhere.cancelled()).toBe(0)

  // The details of an account hold it back too, until that account is gone.
  await elsewhere.reset()
  await page.getByRole('button', { name: /^Studio,/ }).click()
  await expect(page.getByRole('dialog', { name: /^Studio/ })).toBeVisible()
  await elsewhere.start()
  await expect(elsewhere.window).toHaveCount(0)
  removed = true
  await expect(elsewhere.window).toBeVisible({ timeout: 15000 })
})

test('a sign-in started elsewhere leaves the form of an account and what was typed in it', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  const elsewhere = await signInElsewhere(page, accounts => accounts.map(account => ({
    ...account,
    provider: 'opencode',
    modelProvider: 'opencode',
    modelProviderName: 'OpenCode',
  })))
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const add = page.getByRole('dialog', { name: 'Add an account' })
  const name = add.getByRole('textbox', { name: 'Name', exact: true })
  await name.fill('Night shift')
  await elsewhere.start()
  await expect(name).toHaveValue('Night shift')
  await expect(elsewhere.window).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(elsewhere.window).toBeVisible()
  expect(elsewhere.cancelled()).toBe(0)

  // The key of an account is replaced first too, even when the sign-in waited behind its details.
  await elsewhere.reset()
  await page.getByRole('button', { name: /^Studio,/ }).click()
  await elsewhere.start()
  await page.getByRole('dialog', { name: 'Studio' }).getByRole('button', { name: 'Replace API key', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Replace API key' })).toBeVisible()
  await expect(elsewhere.window).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(elsewhere.window).toBeVisible()
  expect(elsewhere.cancelled()).toBe(0)
})

test('an account that changes place while the page is read again keeps the keyboard', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const model = await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  let expired = false
  await page.route(/\/api\/accounts$/, async (route) => {
    const response = await route.fetch()
    const overview = await response.json()
    const [seeded] = overview.accounts
    expect(seeded.id).toBe(model.id)
    const accounts = ['First', 'Second', 'Third'].map((name, index) => ({
      ...seeded,
      id: `claude-${index}`,
      name,
      provider: 'claude',
      status: expired && index === 2 ? 'reconnect' : seeded.status,
    }))
    return route.fulfill({ response, json: { ...overview, accounts } })
  })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  const rows = page.getByRole('region', { name: 'Claude Code accounts' }).getByRole('button', { name: /^(?:First|Second|Third)\b/ })
  await expect(rows.last()).toHaveAccessibleName(/^Third/)
  await rows.last().focus()
  expired = true
  await expect(rows.first()).toHaveAccessibleName(/^Third/, { timeout: 15000 })
  await expect(rows.first()).toBeFocused()
})

test('a sign-in that could not be cancelled keeps its window and says why', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let refused = true
  await page.route(/\/api\/accounts\/sign-in$/, route => refused && route.request().method() === 'DELETE'
    ? route.fulfill({ status: 503, json: { error: 'The sign-in could not be stopped.' } })
    : route.continue())
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const add = page.getByRole('dialog', { name: 'Add an account' })
  await add.getByRole('radio', { name: /Claude Code/ }).click()
  await add.getByRole('button', { name: 'Continue to sign-in' }).click()
  const dialog = page.getByRole('dialog', { name: 'Connect your Claude account' })
  const cancel = dialog.getByRole('button', { name: 'Cancel sign-in', exact: true })
  await cancel.click()
  await expect(dialog.getByText('The sign-in could not be stopped.', { exact: true })).toBeVisible()

  // Cancelled for good, without waiting for the accounts, which cannot be read right after.
  refused = false
  const answer = Promise.withResolvers<void>()
  await page.route(/\/api\/accounts$/, async (route) => {
    await answer.promise
    await route.fulfill({ status: 503, json: { error: 'The accounts are out of reach.' } })
  })
  await cancel.click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  answer.resolve()
  await expect(page.getByText('The accounts are out of reach.')).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)
})

test('Connections shows the accounts and the tools in use, and what waits for the owner', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  // The server alone would read its usage up to 15 seconds later.
  await workspace.api('/api/accounts/refresh', 'POST')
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

  await page.goto(workspacePath(`/mcps/${tickets.id}`))
  await expect(page.getByRole('button', { name: /agents not known yet/ })).toBeVisible()
  await expect(page.getByRole('button', { name: /^0\s*agents/ })).toHaveCount(0)
  await expect(page.getByRole('alert')).toContainText('The agents could not be read.')
  failing = false
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(page.getByRole('button', { name: /agents not known yet/ })).toHaveCount(0)
  await expect(page.getByText(/The agents could not be read\./)).toHaveCount(0)

  failing = true
  await page.goto(workspacePath('/mcps'))
  await expect(row).toContainText('Not known yet')

  failing = false
  await page.getByRole('alert').getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(row).not.toContainText('Not known yet')
})

test('an account whose usage was read long ago says so', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  // The server alone would read its usage up to 15 seconds later.
  await workspace.api('/api/accounts/refresh', 'POST')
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

test('controls disabled while the accounts are read give the keyboard back', async ({ page, workspace }) => {
  for (const [name, modelProvider] of [['Zen', 'opencode'], ['Go', 'opencode-go']]) {
    await workspace.api('/api/accounts', 'POST', {
      provider: 'opencode',
      name,
      modelProvider,
      apiKey: `synthetic-${name}-key`,
    })
  }

  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  const check = page.getByRole('button', { name: 'Check usage now', exact: true })
  await check.press('Enter')
  await expect(check).toBeDisabled()
  await expect(check).toBeEnabled()
  await expect(check).toBeFocused()

  // Now last, the account can only go back up.
  const down = page.getByRole('button', { name: 'Move Zen down', exact: true })
  const up = page.getByRole('button', { name: 'Move Zen up', exact: true })
  for (const arrow of [down, up])
    expect(await arrow.boundingBox()).toMatchObject({ width: 44, height: 44 })
  await down.press('Enter')
  await expect(up).toBeEnabled()
  await expect(up).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(down).toBeEnabled()
  await expect(down).toBeFocused()
})

test('removing an account leaves the keyboard on the page', async ({ page, workspace }) => {
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  const studio = page.getByRole('button', { name: /^Studio,/ })
  await studio.press('Enter')
  const removal = page.getByRole('dialog', { name: 'Remove Studio?' })
  const remove = page.getByRole('dialog', { name: /^Studio/ }).getByRole('button', { name: 'Remove', exact: true })
  await remove.press('Enter')
  await removal.getByRole('button', { name: 'Cancel', exact: true }).press('Enter')
  await expect(remove).toBeFocused()
  await page.keyboard.press('Enter')
  // The server refuses while it reads the usage of the account, which it starts on its own.
  await expect(async () => {
    if (await removal.isVisible())
      await removal.getByRole('button', { name: 'Remove account', exact: true }).press('Enter')
    await expect(page.getByRole('dialog')).toHaveCount(0, { timeout: 1500 })
  }).toPass({ timeout: 20000 })
  await expect(studio).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Accounts', exact: true })).toBeFocused()
})

test('a refused change to an account stays readable while the accounts are read again', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await seedCodexAccount(workspace, 'Studio', limits(34, 39))
  await page.route(/\/api\/accounts\/[^/]+$/, route => route.request().method() === 'DELETE'
    ? route.fulfill({ status: 409, json: { error: 'A run still uses this account.' } })
    : route.continue())
  let renamed = 0
  page.on('request', request => renamed += request.method() === 'PUT' && /\/api\/accounts\/[^/]+$/.test(new URL(request.url()).pathname) ? 1 : 0)
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: /^Studio,/ }).click()
  const detail = page.getByRole('dialog', { name: /^Studio/ })
  await detail.getByRole('button', { name: 'Remove', exact: true }).click()
  const removal = page.getByRole('dialog', { name: 'Remove Studio?' })
  await removal.getByRole('button', { name: 'Remove account', exact: true }).click()
  const refusal = page.getByText('A run still uses this account.', { exact: true })
  await expect(refusal).toHaveCount(1)
  for (let read = 0; read < 2; read++)
    await page.waitForResponse(response => /\/api\/accounts$/.test(new URL(response.url()).pathname))
  await expect(refusal).toBeVisible()
  await removal.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(refusal).toHaveCount(0)

  // Enter chooses a word being composed; the name is saved by the next one.
  const name = detail.getByRole('textbox', { name: 'Name', exact: true })
  await name.fill('Atelier')
  await name.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
  await expect(name).toBeEnabled()
  expect(renamed).toBe(0)
  await name.press('Enter')
  await expect(page.getByRole('dialog', { name: /^Atelier/ })).toBeVisible()
  expect(renamed).toBe(1)
})

test('a refused switch goes back, and one parallel run leaves the keyboard on the other button', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const account = await seedCodexAccount(workspace, 'Studio', limits(34, 39), { maxConcurrentRuns: 2 })
  let refusing = true
  await page.route(/\/api\/accounts\/[^/]+$/, route => refusing && route.request().method() === 'PUT'
    ? route.fulfill({ status: 503, json: { error: 'The account could not be saved.' } })
    : route.continue())
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: /^Studio,/ }).click()
  const detail = page.getByRole('dialog', { name: /^Studio/ })
  const enabled = detail.getByRole('switch', { name: 'Use for new runs', exact: true })
  await enabled.press('Space')
  await expect(detail.getByText('The account could not be saved.', { exact: true })).toBeVisible()
  await expect(enabled).toBeChecked()
  await expect(enabled).toBeFocused()

  refusing = false
  // The words beside it switch it too.
  await detail.getByText(/^Use for new runs/).click()
  await expect(enabled).not.toBeChecked()
  await expect(enabled).toBeEnabled()
  await enabled.press('Space')
  await expect(enabled).toBeChecked()
  await expect(enabled).toBeEnabled()
  await detail.getByRole('button', { name: 'Fewer parallel runs', exact: true }).press('Enter')
  await expect(detail.getByRole('button', { name: 'More parallel runs', exact: true })).toBeFocused()
  expect((await workspace.api('/api/accounts')).accounts.find((item: { id: string }) => item.id === account.id)).toMatchObject({ enabled: true, maxConcurrentRuns: 1 })
})

test('a project whose removal ends after leaving the page is gone when coming back', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const answer = Promise.withResolvers<void>()
  await page.route(/\/api\/projects\/[^/]+$/, async (route) => {
    if (route.request().method() !== 'DELETE')
      return route.continue()
    await answer.promise
    return route.fulfill({ status: 200, json: { deleted: true } })
  })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await sectionLink(page, 'Projects').click()
  await page.getByRole('button', { name: 'More for Design system', exact: true }).click()
  await page.getByRole('menuitem', { name: /^(?:Remove|Delete)/ }).click()
  const dialog = page.getByRole('dialog', { name: 'Remove this item?' })
  await dialog.getByRole('button', { name: 'Remove', exact: true }).click()
  await expect(dialog.getByRole('button', { name: 'Removing…', exact: true })).toBeVisible()
  await page.goBack()
  await expect(page).toHaveURL(/\/connections$/)
  // The list read after the removal does not have it any more.
  await page.route(/\/api\/projects$/, async (route) => {
    const response = await route.fetch()
    const output = await response.json() as { projects: { name: string }[] }
    return route.fulfill({ response, json: { ...output, projects: output.projects.filter(project => project.name !== 'Design system') } })
  })
  answer.resolve()
  await expect(page.locator('.toast')).toContainText('Removed')
  await sectionLink(page, 'Projects').click()
  await expect(page.getByRole('heading', { name: 'Projects', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Design system', exact: true })).toHaveCount(0)
})

test('a list asked for before a deletion does not bring the project back', async ({ page, workspace }) => {
  await workspace.service.project({ name: 'Field notes', path: workspace.projectPath })
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  await expect(page.getByRole('link', { name: 'Design system', exact: true })).toBeVisible()
  await page.route(/\/api\/projects\/[^/]+$/, route => route.request().method() === 'DELETE'
    ? route.fulfill({ status: 200, json: { deleted: true } })
    : route.continue())
  const early = Promise.withResolvers<void>()
  const late = Promise.withResolvers<void>()
  let reads = 0
  await page.route(/\/api\/projects$/, async (route) => {
    // The list read after the second deletion answers too late to hide what the first one brings.
    if (++reads > 1) {
      await late.promise
      return route.abort()
    }

    const response = await route.fetch()
    await early.promise
    await route.fulfill({ response })
  })

  const remove = async (name: string) => {
    await page.getByRole('button', { name: `More for ${name}`, exact: true }).click()
    await page.getByRole('menuitem', { name: /^(?:Remove|Delete)/ }).click()
    await page.getByRole('dialog', { name: 'Remove this item?' }).getByRole('button', { name: 'Remove', exact: true }).click()
    await expect(page.getByRole('link', { name, exact: true })).toHaveCount(0)
  }

  await remove('Field notes')
  await remove('Design system')
  await expect.poll(() => reads).toBe(2)
  const answered = page.waitForResponse(/\/api\/projects$/)
  early.resolve()
  await answered
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
  await expect(page.getByRole('link', { name: 'Design system', exact: true })).toHaveCount(0)
  late.resolve()
})

test('a refused project keeps its form and the keyboard on Save', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route(/\/api\/projects\/[^/]+$/, route => route.request().method() === 'PUT'
    ? route.fulfill({ status: 409, json: { error: 'This project changed elsewhere.' } })
    : route.continue())
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  await page.getByRole('button', { name: 'More for Design system', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Edit Design system', exact: true }).click()
  const editor = page.getByRole('dialog', { name: 'Edit project' })
  await editor.getByLabel('Name', { exact: true }).fill('Design tokens')
  const save = editor.getByRole('button', { name: 'Save project', exact: true })
  await save.press('Enter')
  await expect(editor.getByText(/This project changed elsewhere\./)).toBeVisible()
  await expect(save).toBeEnabled()
  await expect(save).toBeFocused()
})

test('a refused server keeps its form and the keyboard on Add', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route(/\/api\/mcps$/, route => route.request().method() === 'POST'
    ? route.fulfill({ status: 422, json: { error: 'This command cannot be saved.' } })
    : route.continue())
  await page.goto(workspacePath('/mcps'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add your first MCP', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Add MCP' })
  await dialog.getByRole('textbox').first().fill(JSON.stringify({ mcpServers: { tickets: { command: 'node', args: ['tickets.mjs'] }, wiki: { command: 'node', args: ['wiki.mjs'] } } }))
  const add = dialog.getByRole('button', { name: /^Add 2/ })
  await add.press('Enter')
  await expect(dialog.getByText(/This command cannot be saved\./).first()).toBeVisible()
  await expect(add).toBeEnabled()
  await expect(add).toBeFocused()
})

test('a removal asked twice is done once, even when the list cannot be read right after', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let removals = 0
  let failing = false
  let release!: () => void
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  await page.route(/\/api\/projects\/[^/]+$/, async (route) => {
    if (route.request().method() !== 'DELETE')
      return route.continue()
    removals++
    await held
    failing = true
    return route.continue()
  })
  await page.route(/\/api\/projects$/, route => failing
    ? route.fulfill({ status: 503, json: { error: 'The projects are out of reach.' } })
    : route.continue())
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  await page.getByRole('button', { name: 'More for Design system', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Delete Design system', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Remove this item?' })
  await dialog.getByRole('button', { name: 'Remove', exact: true }).press('Enter')
  await dialog.getByRole('button', { name: 'Removing…', exact: true }).press('Enter')
  release()
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Design system', exact: true })).toHaveCount(0)
  await expect(page.getByText('The projects are out of reach.')).toHaveCount(1)
  await expect(page.getByText(/not found/i)).toHaveCount(0)
  expect(removals).toBe(1)
})

test('a removal that fails says so in its dialog, even after Escape was pressed twice', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const answer = Promise.withResolvers<void>()
  await page.route(/\/api\/projects\/[^/]+$/, async (route) => {
    if (route.request().method() !== 'DELETE')
      return route.continue()
    await answer.promise
    return route.fulfill({ status: 503, json: { error: 'The project could not be removed.' } })
  })
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  const ask = async () => {
    await page.getByRole('button', { name: 'More for Design system', exact: true }).click()
    await page.getByRole('menuitem', { name: 'Delete Design system', exact: true }).click()
  }

  await ask()
  const dialog = page.getByRole('dialog', { name: 'Remove this item?' })
  await dialog.getByRole('button', { name: 'Remove', exact: true }).click()
  // The browser closes a dialog asked twice in a row, whatever its page answers.
  await page.keyboard.press('Escape')
  await page.keyboard.press('Escape')
  await expect(dialog.getByRole('button', { name: 'Removing…', exact: true })).toBeVisible()
  answer.resolve()
  await expect(dialog.getByText('The project could not be removed.')).toBeVisible()

  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await ask()
  await expect(dialog).toBeVisible()
})

test('leaving the choice of a file keeps the window that asked for it', async ({ page }) => {
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add account', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Add an account' })
  await expect(dialog).toBeVisible()
  // The event a file input sends when its picker is dismissed, up to the dialog.
  await dialog.getByRole('button', { name: 'Continue to sign-in' }).evaluate(element => element.dispatchEvent(new Event('cancel', { bubbles: true })))
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  await expect(dialog).toBeVisible()
})

test('saving or discarding anywhere in a server keeps the page in place and the keyboard in its section', async ({ page, workspace }) => {
  const server = await workspace.api('/api/mcps', 'POST', {
    name: 'Tickets',
    transport: 'stdio',
    command: 'node',
    args: Array.from({ length: 40 }, (_, index) => `arg-${index}`),
    auth: 'none',
  })
  await page.setViewportSize({ width: 1440, height: 800 })
  await page.goto(workspacePath(`/mcps/${server.id}?section=server`))
  await signIn(page)
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  // At the start of a section taller than the page, then where both of its ends are out of view.
  for (const [argument, name] of [[1, 'Discard'], [1, 'Save'], [28, 'Discard'], [28, 'Save']] as const) {
    const field = page.getByRole('textbox', { name: `Argument ${argument}`, exact: true })
    const top = () => field.evaluate(element => Math.round(element.getBoundingClientRect().top))
    await field.fill(`changed-${name}`)
    await expect(bar).toBeVisible()
    const action = bar.getByRole('button', { name, exact: true })
    // From the keyboard, reaching the sticky bar may already scroll the page: what matters is what the action does.
    if (argument === 28)
      await action.focus()
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
    const before = await top()
    if (argument === 28) {
      await page.keyboard.press('Enter')
    }
    else {
      // A click of the test runner would scroll to where the bar lies without being sticky.
      const {
        x,
        y,
        width,
        height,
      } = (await action.boundingBox())!
      await page.mouse.click(x + width / 2, y + height / 2)
    }

    await expect(bar).toHaveCount(0)
    await expect(page.getByRole('region', { name: 'Server', exact: true })).toBeFocused()
    if (name === 'Save')
      await expect(page.getByText('MCP saved').first()).toBeVisible()
    // The page answers a content that changed size one frame later.
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
    expect(Math.abs(await top() - before)).toBeLessThanOrEqual(2)
  }
})

test('the first project and the first servers leave the keyboard on their page', async ({ page, workspace }) => {
  const [system] = (await workspace.api('/api/projects')).projects
  initializeRepository(workspace.projectPath)
  await workspace.api(`/api/projects/${system.id}`, 'DELETE')
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  await page.getByRole('button', { name: 'Add your first project', exact: true }).press('Enter')
  const editor = page.getByRole('dialog', { name: 'New project' })
  await editor.getByLabel('Name', { exact: true }).fill('Field notes')
  await editor.getByLabel('Project directory', { exact: true }).fill(workspace.projectPath)
  await editor.getByLabel('Base branch', { exact: true }).fill('main')
  await editor.getByRole('button', { name: 'Save project', exact: true }).press('Enter')
  await expect(editor).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Field notes', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Projects', exact: true })).toBeFocused()

  await page.goto(workspacePath('/mcps'))
  await page.getByRole('button', { name: 'Add your first MCP', exact: true }).press('Enter')
  const add = page.getByRole('dialog', { name: 'Add MCP' })
  await add.getByRole('textbox').first().fill(JSON.stringify({ mcpServers: { tickets: { command: 'node', args: ['tickets.mjs'] }, wiki: { command: 'node', args: ['wiki.mjs'] } } }))
  await add.getByRole('button', { name: /^Add 2/ }).press('Enter')
  await expect(add).toHaveCount(0)
  await expect(page.locator('.mcp-row')).toHaveCount(2)
  await expect(page.getByRole('heading', { name: 'MCP servers', exact: true })).toBeFocused()
})

test('a refused removal is said once, and a removed project leaves the keyboard on the page', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const notes = join(workspace.projectPath, 'field-notes')
  await mkdir(notes, { recursive: true })
  initializeRepository(notes)
  workspace.service.project({ name: 'Field notes', path: notes, baseBranch: 'main' })
  let refusing = true
  await page.route(/\/api\/projects\/[^/]+$/, route => refusing && route.request().method() === 'DELETE'
    ? route.fulfill({ status: 409, json: { error: 'A task still uses this project.' } })
    : route.continue())
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  const askRemoval = async (name: string) => {
    await page.getByRole('button', { name: `More for ${name}`, exact: true }).press('Enter')
    await page.getByRole('menuitem', { name: `Delete ${name}`, exact: true }).press('Enter')
  }

  const dialog = page.getByRole('dialog', { name: 'Remove this item?' })
  const refusal = page.getByText('A task still uses this project.', { exact: true })
  await askRemoval('Design system')
  await dialog.getByRole('button', { name: 'Remove', exact: true }).press('Enter')
  await expect(refusal).toHaveCount(1)
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).press('Enter')
  await expect(refusal).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'More for Design system', exact: true })).toBeFocused()

  refusing = false
  await askRemoval('Field notes')
  await expect(dialog).toBeVisible()
  await expect(refusal).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Remove', exact: true }).press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Projects', exact: true })).toBeFocused()
})

test('a server that answers its test keeps the keyboard, in its new place', async ({ page, workspace }) => {
  const provider = await mcpProvider()
  try {
    for (const [name, token] of [['Tickets', 'fixture-access-token'], ['Wiki', 'wrong-token']]) {
      await workspace.api('/api/mcps', 'POST', {
        name,
        transport: 'http',
        url: `${provider.origin}/mcp`,
        auth: 'bearer',
        token,
        allowPrivateNetwork: true,
      })
    }

    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(workspacePath('/mcps'))
    await signIn(page)
    const row = (name: string) => page.locator('.mcp-row').filter({ hasText: name })
    await row('Tickets').getByRole('button', { name: 'Test', exact: true }).press('Enter')
    await expect(row('Tickets')).toContainText('Connected')
    await expect(page.getByRole('link', { name: 'Tickets', exact: true })).toBeFocused()

    await row('Wiki').getByRole('button', { name: 'Test', exact: true }).press('Enter')
    const retry = row('Wiki').getByRole('button', { name: 'Retry', exact: true })
    await expect(retry).toBeEnabled()
    await expect(retry).toBeFocused()
  }
  finally {
    await provider.close()
  }
})

test('files of a plugin that changed ask for a review, not for a repair', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route(/\/api\/plugins$/, async (route) => {
    const response = await route.fetch()
    const catalog = await response.json()
    const changed = {
      ...catalog.packages[0],
      id: 'notes',
      status: 'needs_approval',
      manifest: { ...catalog.packages[0].manifest, id: 'notes', name: 'Team notes' },
    }
    const connection: PluginConnection = {
      id: randomUUID(),
      pluginId: 'notes',
      name: 'Notes',
      enabled: true,
      revision: '1',
      settings: {},
      secretKeys: [],
      agentIds: [],
      agentId: '',
      projectId: null,
      accessMode: 'allowlist',
      userIds: [],
      people: [],
      maxMessagesPerHour: 0,
      maxPerPersonPerHour: 0,
      status: { state: 'needs_review', message: null },
      usage: { hour: 0 },
      requests: [],
      activity: [],
    }
    return route.fulfill({ response, json: { ...catalog, packages: [...catalog.packages, changed], connections: [connection] } })
  })
  await page.goto(workspacePath('/connections'))
  await signIn(page)
  const notes = page.getByTestId('tool-card').filter({ hasText: 'Team notes' })
  await expect(notes).toContainText('Needs approval')
  await expect(notes).toContainText('Review')
  await expect(notes).not.toContainText('Open')
})

test('an installed package says so even when the list cannot be read right after', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let failing = false
  await page.route(/\/api\/plugins$/, route => failing
    ? route.fulfill({ status: 503, json: { error: 'The plugins are out of reach.' } })
    : route.continue())
  await page.route(/\/api\/plugins\/packages$/, (route) => {
    failing = true
    return route.fulfill({
      json: {
        version: '1.0.0',
        digest: 'a'.repeat(64),
        files: [],
        approved: false,
        manifest: { id: 'notes', name: 'Team notes', version: '1.0.0' },
      },
    })
  })
  await page.goto(workspacePath('/plugins'))
  await signIn(page)
  await page.getByRole('button', { name: 'Install package', exact: true }).click()
  const install = page.getByRole('dialog', { name: 'Install a plugin package' })
  await install.locator('input[type=file]').first().setInputFiles([
    { name: 'manifest.json', mimeType: 'application/json', buffer: Buffer.from('{}') },
    { name: 'main.luau', mimeType: 'text/plain', buffer: Buffer.from('return {}') },
  ])
  await install.getByRole('button', { name: 'Install', exact: true }).click()
  await expect(install).toHaveCount(0)
  await expect(page.getByText('Team notes installed · review it to activate')).toBeVisible()
  const failure = page.getByText('The plugins are out of reach.')
  await expect(failure).toHaveCount(1)

  failing = false
  await page.getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(failure).toHaveCount(0)
})

test('a package the installation refuses leaves the keyboard on Install', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route(/\/api\/plugins\/packages$/, route => route.fulfill({ status: 400, json: { error: 'This package asks for an unknown capability.' } }))
  await page.goto(workspacePath('/plugins'))
  await signIn(page)
  await page.getByRole('button', { name: 'Install package', exact: true }).click()
  const install = page.getByRole('dialog', { name: 'Install a plugin package' })
  await install.locator('input[type=file]').first().setInputFiles([
    { name: 'manifest.json', mimeType: 'application/json', buffer: Buffer.from('{}') },
    { name: 'main.luau', mimeType: 'text/plain', buffer: Buffer.from('return {}') },
  ])
  const submit = install.getByRole('button', { name: 'Install', exact: true })
  await submit.press('Enter')
  await expect(install.getByText('This package asks for an unknown capability.', { exact: true })).toBeVisible()
  await expect(submit).toBeEnabled()
  await expect(submit).toBeFocused()
})

test('an approved package keeps the keyboard on its card, and an uninstalled one leaves it on the list', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let status: 'needs_approval' | 'active' | 'gone' = 'needs_approval'
  await page.route(/\/api\/plugins$/, async (route) => {
    const response = await route.fetch()
    const catalog = await response.json()
    const [model] = catalog.packages
    const version = {
      ...model.versions[0],
      version: '1.0.0',
      digest: 'a'.repeat(64),
      approved: status === 'active',
    }
    const manifest = {
      ...model.manifest,
      id: 'notes',
      name: 'Team notes',
      version: '1.0.0',
    }
    const notes = {
      ...model,
      id: 'notes',
      builtin: false,
      status,
      active: status === 'active' ? '1.0.0' : null,
      manifest,
      versions: [{ ...version, manifest }],
    }
    return route.fulfill({ response, json: { ...catalog, packages: status === 'gone' ? catalog.packages : [...catalog.packages, notes] } })
  })
  await page.route(/\/api\/plugins\/packages\/notes(?:\/|$)/, (route) => {
    const removed = route.request().method() === 'DELETE'
    status = removed ? 'gone' : 'active'
    return route.fulfill({ json: removed ? { deleted: true } : { version: '1.0.0', approved: true } })
  })
  await page.goto(workspacePath('/plugins'))
  await signIn(page)
  await page.getByRole('button', { name: 'Team notes · Review', exact: true }).press('Enter')
  const review = page.getByRole('dialog', { name: 'Review Team notes' })
  await review.getByRole('button', { name: /^Approve/ }).press('Enter')
  await expect(review).toHaveCount(0)
  await expect(page.getByRole('link', { name: 'Team notes · Set up', exact: true })).toBeFocused()

  status = 'needs_approval'
  await page.reload()
  await page.getByRole('button', { name: 'Team notes · Review', exact: true }).press('Enter')
  await review.getByRole('button', { name: 'Uninstall', exact: true }).press('Enter')
  await expect(review.getByRole('button', { name: 'Confirm uninstall', exact: true })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(review).toHaveCount(0)
  await expect(page.getByRole('heading', { name: /^Installed/ })).toBeFocused()
})

/** An installed package with one connection that a person asked to use, held by the test. */
async function mockNotes(page: Page) {
  const notes = {
    connected: true,
    asking: true,
    enabled: true,
    status: 'active' as 'active' | 'needs_approval' | 'gone',
    refusal: '',
    down: false,
  }
  const connection = (): PluginConnection => ({
    id: '6f3b8f0e-6f0f-4a35-9f3c-0b8d6c1f7a10',
    pluginId: 'notes',
    name: 'Notes',
    enabled: notes.enabled,
    revision: '1',
    settings: {},
    secretKeys: [],
    agentIds: [],
    agentId: '',
    projectId: null,
    accessMode: 'requests',
    userIds: notes.asking ? [] : ['42'],
    people: notes.asking ? [] : [{ id: '42', name: 'Alex' }],
    maxMessagesPerHour: 20,
    maxPerPersonPerHour: 5,
    status: { state: notes.enabled ? 'connected' : 'disconnected', message: null },
    usage: { hour: 0 },
    requests: notes.asking
      ? [{
          id: 'request',
          userId: '42',
          name: 'Alex',
          mentions: 1,
          updatedAt: Date.now(),
        }]
      : [],
    activity: [],
  })
  await page.route(/\/api\/plugins$/, async (route) => {
    if (notes.down)
      return route.fulfill({ status: 503, json: { error: 'The plugins are out of reach.' } })
    const response = await route.fetch()
    const catalog = await response.json()
    const model = catalog.packages.find((item: { id: string }) => item.id === 'discord')
    const manifest = {
      ...model.manifest,
      id: 'notes',
      name: 'Team notes',
      description: 'Answers from the notes of the team.',
    }
    const entry = {
      ...model,
      id: 'notes',
      builtin: false,
      status: notes.status,
      active: notes.status === 'active' ? model.active : null,
      manifest,
      versions: model.versions.map((version: object) => ({ ...version, manifest })),
    }
    return route.fulfill({
      response,
      json: {
        ...catalog,
        packages: notes.status === 'gone' ? catalog.packages : [...catalog.packages, entry],
        connections: notes.connected ? [connection()] : [],
      },
    })
  })
  await page.route(/\/api\/plugins\/manage$/, (route) => {
    const command = route.request().postDataJSON()
    if (notes.refusal)
      return route.fulfill({ status: 409, json: { error: notes.refusal } })
    if (command.kind === 'people') {
      notes.asking = false
      return route.fulfill({ json: { kind: 'people', instance: connection() } })
    }

    if (command.kind === 'enabled') {
      notes.enabled = command.data.enabled
      return route.fulfill({ json: { kind: 'enabled', instance: connection() } })
    }

    if (command.kind === 'view')
      return route.fulfill({ json: { kind: 'view', view: [] } })

    expect(command.kind).toBe('delete')
    notes.connected = false
    return route.fulfill({ json: { kind: 'deleted', deleted: true } })
  })
  await page.route(/\/api\/plugins\/packages\/notes(?:\/|$)/, (route) => {
    if (notes.refusal)
      return route.fulfill({ status: 409, json: { error: notes.refusal } })
    notes.status = 'gone'
    return route.fulfill({ json: { deleted: true } })
  })
  return notes
}

test('acting on a plugin keeps the keyboard in place, and a refusal is said where it was asked', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const notes = await mockNotes(page)
  await page.goto(workspacePath('/plugins/notes'))
  await signIn(page)
  const connection = page.getByRole('article', { name: 'Notes', exact: true })
  await connection.getByRole('button', { name: 'Approve', exact: true }).press('Enter')
  await expect(connection.getByRole('button', { name: 'Approve', exact: true })).toHaveCount(0)
  await expect(connection.getByRole('heading', { name: 'Notes', exact: true })).toBeFocused()

  const active = connection.getByRole('switch')
  await active.press('Space')
  await expect(active).not.toBeChecked()
  await expect(active).toBeEnabled()
  await expect(active).toBeFocused()
  // The word beside the switch toggles it too.
  await connection.getByText('Active', { exact: true }).click()
  await expect(active).toBeChecked()
  await expect(active).toBeEnabled()
  await active.press('Space')
  await expect(active).not.toBeChecked()
  await expect(active).toBeEnabled()

  notes.refusal = 'A run still uses these notes.'
  await active.press('Space')
  await expect(page.getByText(notes.refusal, { exact: true })).toBeVisible()
  await expect(active).not.toBeChecked()
  await expect(active).toBeFocused()
  const remove = connection.getByRole('button', { name: 'Delete Notes', exact: true })
  await remove.press('Enter')
  const removal = page.getByRole('dialog', { name: /^Delete/ })
  const confirm = removal.getByRole('button', { name: /^Delete/ })
  await confirm.press('Enter')
  const refusal = page.getByText(notes.refusal, { exact: true })
  await expect(removal.getByText(notes.refusal, { exact: true })).toBeVisible()
  await expect(refusal).toHaveCount(1)
  await expect(confirm).toBeFocused()
  await removal.getByRole('button', { name: 'Cancel', exact: true }).press('Enter')
  await expect(removal).toHaveCount(0)
  await expect(refusal).toHaveCount(0)

  notes.refusal = ''
  await remove.press('Enter')
  await confirm.press('Enter')
  await expect(connection).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Team notes', level: 1, exact: true })).toBeFocused()
})

test('a refused uninstall keeps its question, and a done one leaves the keyboard on the page', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const notes = await mockNotes(page)
  notes.connected = false
  notes.refusal = 'A rule still uses this plugin.'
  await page.goto(workspacePath('/plugins/notes'))
  await signIn(page)
  await page.getByRole('button', { name: 'Access and versions', exact: true }).press('Enter')
  const review = page.getByRole('dialog', { name: /Team notes/ })
  await review.getByRole('button', { name: 'Uninstall', exact: true }).press('Enter')
  const confirm = review.getByRole('button', { name: 'Confirm uninstall', exact: true })
  const answer = Promise.withResolvers<void>()
  await page.route(/\/api\/plugins\/packages\/notes$/, async (route) => {
    await answer.promise
    return route.fallback()
  }, { times: 1 })
  await confirm.press('Enter')
  await expect(confirm).toBeDisabled()
  // The answer has nowhere else to be said: the window waits for it.
  await page.keyboard.press('Escape')
  await expect(review).toBeVisible()
  answer.resolve()
  await expect(review.getByText(notes.refusal, { exact: true })).toBeVisible()
  await expect(confirm).toBeFocused()

  notes.refusal = ''
  await page.keyboard.press('Enter')
  await expect(review).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'This plugin isn’t installed.', exact: true })).toBeFocused()
})

test('a plugin that could not be read says so until it is, and its card describes it', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const notes = await mockNotes(page)
  await page.goto(workspacePath('/plugins'))
  await signIn(page)
  const card = page.getByRole('link', { name: /^Team notes/ })
  await expect(card).toHaveAccessibleDescription(/^Answers from the notes of the team\. .*1 request/)

  // Beside the agents, the card of a connection is narrower than its columns.
  await page.setViewportSize({ width: 905, height: 900 })
  await card.click()
  const connection = page.getByRole('article', { name: 'Notes', exact: true })
  await expect(connection).toBeVisible()
  expect(await connection.evaluate(element => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(0)

  notes.down = true
  await page.goto(workspacePath('/plugins/notes'))
  const failure = page.getByText('The plugins are out of reach.')
  await expect(failure).toHaveCount(1)
  notes.down = false
  await expect(page.getByRole('heading', { name: 'Team notes', level: 1, exact: true })).toBeVisible()
  await expect(failure).toHaveCount(0)
})

test('a plugin read slower than its interval still updates the page', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const notes = await mockNotes(page)
  await page.goto(workspacePath('/plugins'))
  await signIn(page)
  await page.clock.install()
  await page.goto(workspacePath('/plugins/notes'))
  const connection = page.getByRole('article', { name: 'Notes', exact: true })
  const deny = connection.getByRole('button', { name: 'Deny', exact: true })
  await expect(deny).toBeVisible()

  // Only the first of the next reads is answered.
  const answer = Promise.withResolvers<void>()
  let reads = 0
  await page.route(/\/api\/plugins$/, async (route) => {
    reads++
    if (reads > 1)
      return
    await answer.promise
    await route.fallback()
  })
  await page.clock.runFor(5000)
  await expect.poll(() => reads).toBe(1)
  await page.clock.runFor(5000)
  notes.asking = false
  answer.resolve()
  await expect(deny).toHaveCount(0)
})

test('testing and deleting a server from its page keep the keyboard on the page', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const provider = await mcpProvider()
  let down = true
  await page.route(/\/api\/agents$/, route => down
    ? route.fulfill({ status: 503, json: { error: 'The agents are out of reach.' } })
    : route.continue())
  try {
    const server = await workspace.api('/api/mcps', 'POST', {
      name: 'Tickets',
      transport: 'http',
      url: `${provider.origin}/mcp`,
      auth: 'bearer',
      token: 'fixture-access-token',
      allowPrivateNetwork: true,
    })
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(workspacePath(`/mcps/${server.id}`))
    await signIn(page)
    const failure = page.getByRole('main').getByText('The agents are out of reach.')
    await expect(failure).toBeVisible()
    down = false
    await page.getByRole('navigation', { name: 'MCP sections' }).getByRole('button', { name: /agents/i }).click()
    await expect(failure).toHaveCount(0)

    const run = page.getByRole('button', { name: 'Test now', exact: true }).first()
    await run.press('Enter')
    await expect(page.getByRole('main')).toContainText('Connected')
    await expect(run).toBeEnabled()
    await expect(run).toBeFocused()

    await page.getByRole('button', { name: 'Actions for Tickets', exact: true }).press('Enter')
    await page.getByRole('menuitem', { name: 'Delete MCP', exact: true }).press('Enter')
    await page.getByRole('dialog').getByRole('button', { name: 'Delete MCP', exact: true }).press('Enter')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(page.getByRole('heading', { name: 'MCP servers', level: 1, exact: true })).toBeFocused()
  }
  finally {
    await provider.close()
  }
})

test('a run that ends leaves the keyboard on the conversation of its project', async ({ page, workspace }) => {
  const system = (await workspace.api('/api/projects')).projects.find((project: { name: string }) => project.name === 'Design system')
  const chat = await workspace.api('/api/chats', 'POST', { projectId: system.id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Rebuild the settings page. fixture:chat-hang' })
  await page.goto(workspacePath('/projects'))
  await signIn(page)
  const card = page.getByTestId('project-card').filter({ has: page.getByRole('heading', { name: 'Design system', exact: true }) })
  const work = card.getByRole('link', { name: /is working on/ })
  await work.focus({ timeout: 20000 })
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST')
  await expect(work).toHaveCount(0, { timeout: 20000 })
  await expect(card.getByRole('link').nth(1)).toBeFocused()
})

test('a server fixed elsewhere keeps the keyboard, in its new place', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.api('/api/mcps', 'POST', {
    name: 'Tickets',
    transport: 'stdio',
    command: 'node',
    args: ['tickets.mjs'],
  })
  let fixed = false
  await page.route(/\/api\/mcps$/, async (route) => {
    const response = await route.fetch()
    const { mcps }: { mcps: McpView[] } = await response.json()
    return route.fulfill({ response, json: { mcps: mcps.map(server => fixed ? { ...server, state: 'connected', error: null } : { ...server, state: 'error', error: 'Connection refused' }) } })
  })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/mcps'))
  await signIn(page)
  await page.locator('.mcp-row').getByRole('button', { name: 'Retry', exact: true }).focus()
  fixed = true
  // Coming back to the window reads the lists again.
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await expect(page.locator('.mcp-row')).toContainText('Connected')
  await expect(page.getByRole('link', { name: 'Tickets', exact: true })).toBeFocused()
})

test('a request answered elsewhere leaves the keyboard on its connection', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const notes = await mockNotes(page)
  await page.goto(workspacePath('/plugins/notes'))
  await signIn(page)
  const connection = page.getByRole('article', { name: 'Notes', exact: true })
  const deny = connection.getByRole('button', { name: 'Deny', exact: true })
  await deny.focus()
  notes.asking = false
  await expect(deny).toHaveCount(0, { timeout: 10000 })
  await expect(connection.getByRole('heading', { name: 'Notes', exact: true })).toBeFocused()
})

test('a package approved elsewhere keeps the keyboard on its card', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const notes = await mockNotes(page)
  notes.status = 'needs_approval'
  await page.clock.install()
  await page.goto(workspacePath('/plugins'))
  await signIn(page)
  await page.getByRole('button', { name: 'Team notes · Review', exact: true }).focus()
  notes.status = 'active'
  await page.clock.runFor(61_000)
  await expect(page.getByRole('link', { name: /^Team notes/ })).toBeFocused()
})
