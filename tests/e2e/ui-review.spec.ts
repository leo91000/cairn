import { execFileSync } from 'node:child_process'
import { mkdir } from 'node:fs/promises'
import path from 'node:path'
import { limits, seedCodexAccount } from './accounts'
import {
  signIn as authenticateWorkspace,
  expect,
  expectSingleScroll,
  initializeRepository,
  isolatedWorkspaceTest,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectTarget, openSettings, showWholeFil } from './navigation'

isolatedWorkspaceTest('workspace lists keep their content and actions inside the pane at 1100px', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1100, height: 844 })
  await seedCodexAccount(workspace, 'Laptop account', limits())
  await workspace.api('/api/mcps', 'POST', {
    name: 'Laptop tools',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })

  await page.goto(workspacePath('/plugins'))
  await authenticateWorkspace(page)
  const main = page.getByRole('main')
  const assertFits = async () => {
    await expect.poll(() => main.evaluate(pane => pane.scrollWidth - pane.clientWidth)).toBe(0)
    await expectSingleScroll(page)
  }

  const installed = page.getByRole('region', { name: 'Installed' })
  await expect(installed.getByText('Built-in').first()).toBeInViewport({ ratio: 1 })
  await expect(installed.getByText('Set up', { exact: true }).first()).toBeInViewport({ ratio: 1 })
  await assertFits()

  const tabs = page.getByRole('navigation', { name: 'Connections', exact: true })
  await tabs.getByRole('link', { name: 'All', exact: true }).click()
  const account = main.getByRole('button', { name: /^Laptop account,/ })
  await expect(account).toBeInViewport({ ratio: 1 })
  await assertFits()

  await tabs.getByRole('link', { name: 'MCP servers', exact: true }).click()
  const mcp = main.locator('.mcp-row').filter({ hasText: 'Laptop tools' })
  await expect(mcp.getByRole('link', { name: 'Laptop tools', exact: true })).toBeInViewport({ ratio: 1 })
  await expect(mcp.getByRole('button', { name: 'Test', exact: true }).filter({ visible: true })).toBeInViewport({ ratio: 1 })
  await assertFits()

  await openSettings(page, 'Projects')
  const project = main.getByTestId('project-card').filter({ hasText: 'Design system' })
  await expect(project.getByRole('link', { name: 'New task in Design system', exact: true })).toBeInViewport({ ratio: 1 })
  await assertFits()
})

test('reviews the open workspace layout and compact chat controls across themes and sizes', async ({ page, workspace }, testInfo) => {
  test.setTimeout(90000)
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  initializeRepository(workspace.projectPath)
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.goto(workspacePath('/chats'))
  await authenticateWorkspace(page)
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible()

  for (const theme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme: theme })
    for (const viewport of [{ width: 1440, height: 1000 }, { width: 390, height: 844 }]) {
      await page.setViewportSize(viewport)
      await expectSingleScroll(page)
      await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeInViewport()
      await page.screenshot({ animations: 'disabled', path: testInfo.outputPath(`chat-new-${theme}-${viewport.width}.png`) })
    }
  }

  // The loop above ends on a phone, whose chooser lists every agent and project at once.
  const projects = page.getByRole('group', { name: 'Project', exact: true })
  const project = projects.getByRole('radio', { name: 'Design system', exact: true })
  await expect(project).toBeInViewport({ ratio: 1 })
  await project.click()
  await expect(project).toBeChecked()
  await project.press('ArrowLeft')
  await expect(projects.getByRole('radio', { name: 'All authorized projects' })).toBeChecked()
  await projects.getByRole('radio', { name: 'All authorized projects' }).press('ArrowRight')
  await expect(project).toBeChecked()
  await expectSingleScroll(page)
  await page.getByRole('button', { name: 'Conversations', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Conversations' })).toBeVisible()
  await page.getByRole('button', { name: 'Close conversations' }).click()
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible()

  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Review our component architecture. fixture:chat-hang')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.locator('.activity-working')).toBeVisible()
  await expect(page.locator('.activity-message').filter({ hasText: 'component boundaries' })).toBeVisible()
  // A conversation that fits on screen has nothing to scroll back to.
  await page.setViewportSize({ width: 1440, height: 1000 })
  await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toHaveCount(0)
  for (const viewport of [{ width: 1440, height: 1000 }, { width: 390, height: 844 }, { width: 320, height: 600 }]) {
    await page.setViewportSize(viewport)
    await page.emulateMedia({ colorScheme: 'dark' })
    await expectSingleScroll(page)
    await expect(page.getByRole('button', { name: 'Stop response' })).toBeInViewport()
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath(`chat-conversation-dark-${viewport.width}.png`) })
  }

  await page.setViewportSize({ width: 1440, height: 1000 })
  await expect(page.getByRole('button', { name: 'Hide sidebar', exact: true })).toBeVisible()
  await page.keyboard.press('Control+k')
  await expect(page.getByRole('dialog', { name: 'Search and commands' })).toBeVisible()
  await expect(page.locator('.activity-scroll')).toBeVisible()
  await expectSingleScroll(page)
  await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('chat-search-dark.png') })
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Stop response' }).click()

  for (const route of ['/rules', '/agents', '/projects', '/skills', '/mcps', '/connections', '/settings']) {
    await page.goto(workspacePath(route))
    await expect(page.locator('.page h1').first()).toBeVisible()
    for (const theme of ['dark', 'light'] as const) {
      await page.emulateMedia({ colorScheme: theme })
      await page.setViewportSize({ width: 1440, height: 1000 })
      await expectSingleScroll(page)
      await page.screenshot({ animations: 'disabled', path: testInfo.outputPath(`${route.slice(1)}-${theme}.png`) })
    }

    await page.setViewportSize({ width: 390, height: 844 })
    await expectSingleScroll(page)
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath(`${route.slice(1)}-mobile.png`) })
  }

  expect(errors).toEqual([])
})

test('keeps projects compact and agent summaries readable with several resources', async ({ page, workspace }, testInfo) => {
  const projects = []
  for (const [name, directory] of [['Web app', 'web-app'], ['API', 'api'], ['Documentation and developer guides', 'documentation']]) {
    const projectPath = path.join(workspace.projectPath, directory!)
    await mkdir(projectPath, { recursive: true })
    initializeRepository(projectPath)
    execFileSync('git', ['-C', projectPath, 'remote', 'add', 'origin', `https://github.com/example/${directory}.git`])
    projects.push(await workspace.service.project({ name, path: projectPath, baseBranch: directory === 'documentation' ? 'docs/developer-guides' : 'main' }))
  }

  const uiBuilder = workspace.service.agent({ name: 'UI builder', description: 'Builds interfaces, checks accessibility and reviews the mobile experience.', access: { projects: [projects[0]!.id] } })
  workspace.service.agent({ name: 'Code reviewer', description: 'Reviews changes across repositories and keeps regressions out.', access: { projects: projects.map(project => project.id) } })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.goto(workspacePath('/projects'))
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: 'Projects', exact: true })).toBeVisible()
  for (const [resource, cards] of [['projects', '.project-card'], ['agents', 'li[data-agent-card]']] as const) {
    await page.goto(workspacePath(`/${resource}`))
    await expect(page.locator(cards)).toHaveCount(4)
    for (const colorScheme of ['dark', 'light'] as const) {
      await page.emulateMedia({ colorScheme })
      for (const width of [1440, 1100, 390, 320]) {
        await page.setViewportSize({ width, height: width === 1440 ? 900 : 844 })
        await expectSingleScroll(page)
        if (width === 1440 && resource === 'projects') {
          // Every project is in view without scrolling: the cards share the width.
          for (const card of await page.locator(cards).all())
            await expect(card).toBeInViewport({ ratio: 1 })
        }

        // The portrait opens the agent as the rest of its card does.
        if (width === 1440 && resource === 'agents') {
          const portrait = await page.locator(cards).filter({ has: page.getByRole('link', { name: 'UI builder', exact: true }) }).locator('.agent-avatar').boundingBox()
          await page.mouse.click(portrait!.x + portrait!.width / 2, portrait!.y + portrait!.height / 2)
          await expect(page).toHaveURL(new RegExp(`/agents/${uiBuilder!.id}$`))
          await page.goBack()
          await expect(page.locator(cards)).toHaveCount(4)
        }

        await page.screenshot({ animations: 'disabled', path: testInfo.outputPath(`compact-${resource}-${colorScheme}-${width}.png`) })
      }
    }
  }

  await page.goto(workspacePath('/projects'))
  await page.getByRole('button', { name: 'More for Web app', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Edit Web app', exact: true }).click()
  await expect(page.getByRole('dialog').getByLabel('Project directory', { exact: true })).toHaveValue(projects[0]!.path)
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await page.getByRole('link', { name: 'New task in Web app', exact: true }).click()
  const availableProjects = page.getByRole('group', { name: 'Project', exact: true })
  const webApp = availableProjects.getByRole('radio', { name: 'Web app', exact: true })
  const api = availableProjects.getByRole('radio', { name: 'API', exact: true })
  const agents = page.getByRole('group', { name: 'Agent', exact: true })
  const mainAgent = agents.getByRole('radio', { name: 'Main agent', exact: true })
  const builder = agents.getByRole('radio', { name: 'UI builder', exact: true })
  const draft = page.getByRole('textbox', { name: 'Message', exact: true })

  await expectTarget(page, 'Project', 'Web app')
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('direct-choices-desktop.png') })
  await page.setViewportSize({ width: 390, height: 844 })
  await expectSingleScroll(page)
  await expect(builder).toBeInViewport({ ratio: 1 })
  await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('direct-choices-narrow.png') })
  await draft.fill('Review the component styles.')
  await builder.click()
  await expect(builder).toBeChecked()
  await expect(webApp).toBeChecked()
  await expect(api).toHaveCount(0)

  await mainAgent.click()
  await api.click()
  await expect(api).toBeChecked()
  await builder.click()
  await expect(api).toHaveCount(0)
  await expect(availableProjects.getByRole('radio', { name: 'All authorized projects' })).toBeChecked()
  await expect(draft).toHaveValue('Review the component styles.')

  await webApp.click()
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
  const slug = new URL(page.url()).pathname.split('/').at(-1)
  const chat = workspace.service.store.list('chats').find(chat => chat.slug === slug)
  expect(chat).toMatchObject({ agentId: uiBuilder.id, projectId: projects[0]!.id })
  await expect(agents).toHaveCount(0)
  await expect(availableProjects).toHaveCount(0)
})

test('reviews fresh project sources and explicit blocked outcomes', async ({ page, workspace }, testInfo) => {
  await useRelayForHttpMocks(page)
  await page.emulateMedia({ reducedMotion: 'reduce' })
  // The server rate-limits each client; the previous journey spends this worker's budget.
  await workspace.restart()
  // The latest completed conversation; earlier journeys in this worker also leave conversations.
  const chat = (await workspace.api('/api/chats'))
    .filter((item: { status: string }) => item.status === 'succeeded')
    .sort((a: { createdAt: number }, b: { createdAt: number }) => b.createdAt - a.createdAt)[0]!
  workspace.service.store.updateRun(chat.id, {
    status: 'succeeded',
    summary: 'Validated locally. Delivery is blocked by the missing GitHub workflow permission.',
    outcome: {
      status: 'blocked',
      reason: 'The changes passed validation, but GitHub refused the workflow update.',
      evidence: ['42 tests passed', 'Push refused: missing workflow permission'],
      reportedAt: Date.now(),
    },
  })
  await page.goto(workspacePath('/projects'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'More for Design system', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Edit Design system', exact: true }).click()
  const mode = page.getByRole('combobox', { name: 'New work starts from' })
  await expect(mode).toHaveValue('Latest remote branch')
  await mode.click()
  await page.getByRole('option', { name: 'Local branch snapshot' }).click()
  await page.getByRole('button', { name: 'Save project' }).click()
  await expect(page.getByRole('dialog')).not.toBeVisible()
  await page.reload()
  await page.getByRole('button', { name: 'More for Design system', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Edit Design system', exact: true }).click()
  await expect(mode).toHaveValue('Local branch snapshot')
  await page.screenshot({ animations: 'disabled', path: testInfo.outputPath('project-source.png') })
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const outcome = page.getByRole('region', { name: 'Task outcome', exact: true })
  await expect(outcome).toContainText('Blocked')
  await outcome.getByRole('button', { name: 'View evidence', exact: true }).click()
  await expect(page.getByText('Push refused: missing workflow permission', { exact: true }).first()).toBeVisible()
  for (const colorScheme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme })
    await page.setViewportSize({ width: colorScheme === 'dark' ? 390 : 1440, height: 900 })
    await expectSingleScroll(page)
    await page.screenshot({ animations: 'disabled', path: testInfo.outputPath(`blocked-outcome-${colorScheme}.png`) })
  }

  await page.goto(workspacePath('/'))
  await showWholeFil(page)
  await expect(page.locator(`[data-fil-key="chat:${chat.id}"]`)).toContainText('Blocked')
})
