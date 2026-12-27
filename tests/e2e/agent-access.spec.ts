import type { Page } from '@playwright/test'
import type { Agent } from '../../packages/contracts/generated/typescript/Agent'
import type { AgentBrowserProfile } from '../../packages/contracts/generated/typescript/AgentBrowserProfile'
import type { ListProjectsOutput } from '../../packages/contracts/generated/typescript/ListProjectsOutput'
import type { Workspace } from './fixtures'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { createServer } from 'node:http'
import {
  signIn as authenticateWorkspace,
  createAgent,
  expect,
  expectSingleScroll,
  expectUncovered,
  isolatedWorkspaceTest,
  openAgentSection,
  saveAgent,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectHelp } from './help'
import {
  expectNewConversationFocusHandoff,
  expectTarget,
  openAllAgents,
} from './navigation'
import { withSettledRoutes } from './route-lifecycle'
import { runSchedule, scheduleDefinition } from './schedule-fixture'

const MAIN_AGENT_ID = '00000000-0000-4000-8000-000000000001'

isolatedWorkspaceTest('agents distinguish a lost connection and a failed load from an empty list', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Existing agent' })
  await useRelayForHttpMocks(page)
  let offline = true
  let failing = true
  let firstList = true
  await page.route('**/api/agents', (route) => {
    if (offline)
      return route.fulfill({ status: 503, json: { error: 'Installation unavailable' } })
    if (failing)
      return route.fulfill({ status: 500, json: { error: 'Agents unavailable' } })
    if (firstList)
      return route.fulfill({ json: { agents: [] } })
    return route.continue()
  })

  await page.goto(workspacePath('/agents'))
  await authenticateWorkspace(page)
  await expect(page.getByText('Connection lost · reconnecting…')).toBeVisible()
  const empty = page.getByText('Meet your first agent')
  await expect(empty).toHaveCount(0)
  await expect(page.getByText('Loading agents…')).toBeVisible()

  offline = false
  const failure = page.getByRole('alert').filter({ hasText: 'Agents unavailable' })
  await expect(failure).toBeVisible()
  await expect(empty).toHaveCount(0)
  failing = false
  await failure.getByRole('button', { name: 'Try again' }).click()
  await expect(failure).toHaveCount(0)
  await expect(empty).toBeVisible()

  // The installation poll can miss an entire outage in a background tab.
  await page.evaluate(() => window.dispatchEvent(new Event('offline')))
  firstList = false
  await expect(empty).toHaveCount(0)
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(page.getByRole('main').getByRole('link', { name: agent.name, exact: true })).toBeVisible()
})

isolatedWorkspaceTest('a schedule offers no projects until the selected agent’s access is known', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Restricted scheduler', access: { projects: [], skills: null, mcps: null } })
  const project = workspace.service.store.projects()[0]!
  await useRelayForHttpMocks(page)
  await page.route('**/api/agents', route => route.fulfill({ status: 500, json: { error: 'Agents unavailable' } }))

  await page.goto(workspacePath(`/rules?schedule=1&agent=${agent.id}`))
  const projects = page.waitForResponse('**/api/projects')
  await authenticateWorkspace(page)
  await (await projects).finished()
  const dialog = page.getByRole('dialog', { name: 'Schedule an agent' })
  await expect(dialog.getByRole('combobox', { name: 'Agent', exact: true })).toHaveValue(agent.name)
  await dialog.getByRole('combobox', { name: 'Project', exact: true }).click()
  await expect(page.getByRole('option', { name: 'Agent workspace', exact: true })).toBeVisible()
  await expect(page.getByRole('option', { name: project.name, exact: true })).toHaveCount(0)
})

isolatedWorkspaceTest('New conversation returns focus to an unsaved Agent field or opens the composer', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 844 })
  await page.goto(workspacePath('/agents/new?section=identity'))
  await authenticateWorkspace(page)
  const name = page.getByLabel('Name', { exact: true })
  await name.fill('Unsaved agent name')
  await expectNewConversationFocusHandoff(page, name)
})

isolatedWorkspaceTest('keyboard palette navigation restores or hands off focus after an Agent discard prompt', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 844 })
  await page.goto(workspacePath('/agents/new'))
  await authenticateWorkspace(page)
  const name = page.getByLabel('Name', { exact: true })
  await name.fill('Unsaved agent name')

  const discard = page.getByRole('dialog', { name: 'Discard unsaved changes?' })

  async function goToRules() {
    await page.keyboard.press('Control+k')
    const palette = page.getByRole('dialog', { name: 'Search and commands' })
    await palette.getByRole('combobox').fill('rules')
    await expect(palette.getByRole('option', { selected: true })).toContainText('Go to Rules')
    await page.keyboard.press('Enter')
    await expect(discard).toBeVisible()
  }

  await goToRules()
  await page.keyboard.press('Escape')
  await expect(discard).toBeHidden()
  await expect(page).toHaveURL(workspacePath('/agents/new?section=identity'))
  await expect(name).toHaveValue('Unsaved agent name')
  await expect(name).toBeFocused()

  await goToRules()
  await discard.getByRole('button', { name: 'Keep editing', exact: true }).press('Enter')
  await expect(name).toHaveValue('Unsaved agent name')
  await expect(name).toBeFocused()

  await goToRules()
  await discard.getByRole('button', { name: 'Discard changes', exact: true }).press('Enter')
  await expect(page).toHaveURL(workspacePath('/rules'))
  await expect(page.getByRole('heading', { name: 'Rules', level: 1, exact: true })).toBeFocused()
})

isolatedWorkspaceTest('browser history between Agent profiles asks before discarding the draft', async ({ page, workspace }) => {
  const first = workspace.service.agent({ name: 'First history agent' })
  const second = workspace.service.agent({ name: 'Second history agent' })
  await page.goto(workspacePath(`/agents/${first.id}`))
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: first.name, level: 1 })).toBeVisible()
  await openAllAgents(page)
  await page.getByRole('main').getByRole('link', { name: second.name, exact: true }).click()
  await openAgentSection(page, 'Instructions')
  const name = page.getByLabel('Name', { exact: true })
  await name.fill('Unsaved history draft')
  const secondUrl = page.url()
  const discard = page.getByRole('dialog', { name: 'Discard unsaved changes?' })

  // Jump straight past the list and the second Agent's overview.
  await page.evaluate(() => history.go(-3))
  await expect(discard).toBeVisible()
  await discard.getByRole('button', { name: 'Keep editing' }).press('Enter')
  await expect(page).toHaveURL(secondUrl)
  await expect(name).toHaveValue('Unsaved history draft')
  await expect(name).toBeFocused()

  await page.evaluate(() => history.go(-3))
  await expect(discard).toBeVisible()
  await discard.getByRole('button', { name: 'Discard changes' }).press('Enter')
  await expect(page).toHaveURL(workspacePath(`/agents/${first.id}`))
  await expect(page.getByRole('heading', { name: first.name, level: 1 })).toBeFocused()
})

isolatedWorkspaceTest('the list beside an agent finds another, and its page shows its work and starts a conversation', async ({ page, workspace }) => {
  const reviewer = workspace.service.agent({ name: 'Reviewer', description: 'Reads every change' })
  workspace.service.agent({ name: 'Writer', description: 'Release notes' })
  const chat = await workspace.api('/api/chats', 'POST', { agentId: reviewer.id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review the new sidebar' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).status, { timeout: 30000 }).toBe('succeeded')
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/agents'))
  await authenticateWorkspace(page)
  const list = page.getByRole('navigation', { name: 'Agents list' })
  const find = list.getByRole('searchbox', { name: 'Find an agent' })
  await expect(list.getByRole('link').first()).toContainText('Main agent')

  await page.keyboard.press('/')
  await expect(find).toBeFocused()
  await page.keyboard.type('release')
  await expect(list.getByRole('link', { name: /Writer/ })).toBeVisible()
  await expect(list.getByRole('link', { name: /Reviewer/ })).toHaveCount(0)
  await find.fill('nobody')
  await expect(list.getByRole('status')).toContainText('No agent matches “nobody”.')
  await page.keyboard.press('Escape')
  await expect(find).toHaveValue('')
  await page.keyboard.type('reviewer')
  // Keys that serve a word being composed neither leave the field nor empty it.
  for (const key of ['ArrowDown', 'Escape']) {
    await find.dispatchEvent('keydown', {
      key,
      isComposing: true,
      bubbles: true,
      cancelable: true,
    })
  }

  await expect(find).toBeFocused()
  await expect(find).toHaveValue('reviewer')
  await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Enter')

  await expect(page.getByRole('heading', { name: 'Reviewer', level: 1 })).toBeVisible()
  const recent = page.getByRole('region', { name: 'Recent work' })
  await expect(recent.getByRole('link', { name: /Review the new sidebar/ })).toBeVisible()
  await expect(page.getByRole('region', { name: 'At a glance' }).getByRole('button', { name: /^Projects/ })).toContainText('Every project')
  await expectSingleScroll(page)
  await page.getByRole('heading', { name: 'Reviewer', level: 1 }).focus()
  await page.keyboard.press('c')
  await expect(page).toHaveURL(new RegExp(`/chats\\?agent=${reviewer.id}$`))
  await expectTarget(page, 'Agent', 'Reviewer')
})

isolatedWorkspaceTest('Back to access returns keyboard focus to the card that opened the section', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 768, height: 440 })
  const agent = workspace.service.agent({ name: 'Keyboard focus agent' })
  await page.goto(workspacePath(`/agents/${agent.id}?tab=access`))
  await authenticateWorkspace(page)

  const change = page.getByRole('button', { name: 'Change Machines', exact: true })
  await change.press('Enter')
  await expect(page.getByRole('heading', { name: 'Machines', level: 2, exact: true })).toBeFocused()
  const back = page.getByRole('link', { name: 'Back to access', exact: true })
  await expect(back).not.toHaveAttribute('aria-current')
  await back.press('Enter')
  await expect(change).toBeFocused()
  await expect(change).toBeInViewport({ ratio: 1 })
})

isolatedWorkspaceTest('browser Back from an Agent tab focuses the tab shown and keeps the draft', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 920, height: 844 })
  const agent = workspace.service.agent({ name: 'Browser Back agent' })
  const activity = workspacePath(`/agents/${agent.id}`)
  await page.goto(activity)
  await authenticateWorkspace(page)

  const tabs = page.getByRole('navigation', { name: 'Agent sections' })
  const settings = tabs.getByRole('link', { name: 'Settings' })
  await settings.press('Enter')
  const name = page.getByRole('textbox', { name: 'Name', exact: true })
  await name.fill('Unsaved agent name')
  await expect(name).toBeFocused()

  await page.goBack()
  await expect(page).toHaveURL(activity)
  await expect(tabs.getByRole('link', { name: 'Activity' })).toBeFocused()
  await expect(settings.getByRole('img', { name: 'Changed' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Discard', exact: true })).toBeVisible()
  await settings.press('Enter')
  await expect(name).toHaveValue('Unsaved agent name')
})

async function expectFieldAboveSaveBar(page: Page, field: string) {
  const focused = page.getByLabel(field, { exact: true })
  const saveBar = page.getByRole('region', { name: 'Unsaved changes' })
  await expect(focused).toBeFocused()
  await expectUncovered(focused)
  await expect.poll(async () => {
    const bounds = await focused.boundingBox()
    const bar = await saveBar.boundingBox()
    return bounds && bar ? bounds.y + bounds.height - bar.y : Infinity
  }).toBeLessThanOrEqual(1)
}

isolatedWorkspaceTest('the Agent save bar leaves focused fields visible at short window heights', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Short window agent' })
  for (const { width, height } of [{ width: 1024, height: 520 }, { width: 720, height: 320 }, { width: 390, height: 420 }]) {
    await page.setViewportSize({ width, height })
    await page.goto(workspacePath(`/agents/${agent.id}?section=identity`))
    await authenticateWorkspace(page)
    await page.getByLabel('Instructions', { exact: true }).focus()
    await page.keyboard.type('X')
    await expect(page.getByRole('region', { name: 'Unsaved changes' })).toBeVisible()

    for (const field of ['Name', 'Description']) {
      await page.keyboard.press('Tab')
      await expectFieldAboveSaveBar(page, field)
    }
  }
})

isolatedWorkspaceTest('long instructions keep the caret in view and a refused save goes to the field to fix', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Long instructions', instructions: Array.from({ length: 80 }, (_, line) => `Rule ${line + 1}`).join('\n') })
  await page.setViewportSize({ width: 1024, height: 620 })
  await page.goto(workspacePath(`/agents/${agent.id}?tab=settings`))
  await authenticateWorkspace(page)
  const instructions = page.getByLabel('Instructions', { exact: true })
  await instructions.focus()
  await page.keyboard.press('Control+End')
  for (const line of ['One more', 'And another', 'The last one']) {
    await page.keyboard.press('Enter')
    await page.keyboard.type(line)
  }

  // The field scrolls inside itself, and its end stays above the save bar.
  await expect.poll(() => instructions.evaluate((field: HTMLTextAreaElement) => field.scrollHeight - field.clientHeight - field.scrollTop)).toBeLessThan(30)
  await expectFieldAboveSaveBar(page, 'Instructions')

  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  const name = page.getByLabel('Name', { exact: true })
  await name.fill('')
  await page.getByRole('heading', { name: 'Limits', level: 2 }).scrollIntoViewIfNeeded()
  await bar.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(name).toBeFocused()
  await expect(name).toBeInViewport({ ratio: 1 })
  await page.getByLabel('Description', { exact: true }).focus()
  await bar.getByRole('button', { name: 'Name', exact: true }).click()
  await expect(name).toBeFocused()
})

isolatedWorkspaceTest('the Agent save bar keeps focus visible when the portrait hint arrives late', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Late portrait configuration', timeoutMinutes: 45 })
  await page.setViewportSize({ width: 720, height: 320 })
  await useRelayForHttpMocks(page)
  const configuration = Promise.withResolvers<void>()
  await page.route('**/api/agent-avatars', async (route) => {
    await configuration.promise
    await route.fulfill({ json: { configured: false } })
  })

  try {
    await page.goto(workspacePath(`/agents/${agent.id}?section=identity`))
    await authenticateWorkspace(page)
    await page.getByLabel('Name', { exact: true }).fill('Edited agent')
    await expect(page.getByRole('region', { name: 'Unsaved changes' })).toBeVisible()
    // In one column the limits follow the portrait, which a late hint makes taller.
    await page.getByLabel('Time limit (minutes)').focus()
    await expectFieldAboveSaveBar(page, 'Time limit (minutes)')
  }
  finally {
    configuration.resolve()
  }

  await expect(page.getByText('Connect and enable a Codex account in Connections')).toBeVisible()
  await expectFieldAboveSaveBar(page, 'Time limit (minutes)')
})

isolatedWorkspaceTest('the save bar never runs its count under its buttons, and the page row clears a phone notch', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Narrow bar' })
  await page.goto(workspacePath(`/agents/${agent.id}?tab=settings`))
  await authenticateWorkspace(page)
  await page.getByLabel('Description', { exact: true }).fill('Changed')
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  const count = bar.getByText('1 change not saved', { exact: true })
  const discard = bar.getByRole('button', { name: 'Discard', exact: true })
  for (const width of [320, 390, 641, 670, 760, 1000, 1440]) {
    await page.setViewportSize({ width, height: 800 })
    const text = await count.evaluate((element) => {
      const range = document.createRange()
      range.selectNodeContents(element)
      return range.getBoundingClientRect().toJSON()
    })
    const button = (await discard.boundingBox())!
    expect(text.right <= button.x || text.bottom <= button.y, `count and buttons at ${width}px`).toBe(true)
    if (width >= 760)
      expect((await bar.boundingBox())!.height, `one line at ${width}px`).toBeLessThan(60)
  }

  // The pane's padding stands for the notch: the row stays below it, at rest and scrolled.
  await page.setViewportSize({ width: 390, height: 700 })
  await page.locator('.page').evaluate((pane: HTMLElement) => pane.style.setProperty('padding-top', '47px', 'important'))
  const back = page.getByRole('link', { name: 'Back to agents', exact: true })
  for (const scroll of [0, 200]) {
    await page.locator('.page').evaluate((pane, top) => pane.scrollTop = top, scroll)
    await expect.poll(async () => (await back.boundingBox())!.y).toBeGreaterThanOrEqual(47)
  }
})

isolatedWorkspaceTest('nothing an Agent page opens or focuses stays behind its floating controls', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Uncovered agent' })
  for (const { width, height } of [{ width: 1000, height: 700 }, { width: 390, height: 700 }]) {
    await page.setViewportSize({ width, height })
    await page.goto(workspacePath(`/agents/${agent.id}?section=model`))
    await authenticateWorkspace(page)
    await expect(page.getByRole('heading', { name: 'Model', level: 2 })).toBeInViewport({ ratio: 1 })
    await expectUncovered(page.getByRole('button', { name: /^Agent, model, reasoning and speed/ }))

    await page.goto(workspacePath(`/agents/${agent.id}?tab=access`))
    const last = page.getByRole('button', { name: 'Set per machine', exact: true })
    await last.focus()
    for (const name of ['Execution mode', 'Who can use it', 'Machines', 'Secrets & plugins', 'MCP & tools', 'Skills', 'Projects']) {
      const change = page.getByRole('button', { name: `Change ${name}`, exact: true })
      await change.focus()
      await expectUncovered(change)
    }

    // The section's own way back is not under the page's.
    await last.click()
    await expect(page.getByRole('heading', { name: 'Machines', level: 2 })).toBeFocused()
    await expectUncovered(page.getByRole('link', { name: 'Back to access', exact: true }))
  }
})

isolatedWorkspaceTest('a rule switch on an agent page tells the truth after a refusal', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Scheduled agent' })
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition('Morning triage', agent.id, 'Go'), enabled: true })
  for (let index = 1; index < 7; index++)
    await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition(`Nightly step ${index}`, agent.id, 'Go'), enabled: true })
  await useRelayForHttpMocks(page)
  let refuse = true
  await page.route('**/hook-rules/*/enabled', route => refuse
    ? route.fulfill({ status: 503, json: { error: 'The installation is busy' } })
    : route.continue())
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await authenticateWorkspace(page)
  const toggle = page.getByRole('region', { name: 'Rules it follows' }).getByRole('switch', { name: 'Enable Morning triage', exact: true })
  await expect(toggle).toBeChecked()
  await toggle.press('Space')
  await expect(page.getByText('The installation is busy', { exact: true })).toBeVisible()
  await expect(toggle).toBeEnabled()
  await expect(toggle).toBeChecked()
  await expect(toggle).toBeFocused()

  refuse = false
  await page.keyboard.press('Space')
  await expect(page.getByText('Rule disabled', { exact: true })).toBeVisible()
  // Among more rules than the page lists, it stays there to be switched back.
  await expect(toggle).not.toBeChecked()
  await expect(toggle).toBeFocused()
  await expect(page.getByRole('region', { name: 'Rules it follows' }).getByRole('switch')).toHaveCount(6)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).blocks.map((block: { kind: string }) => block.kind)).toEqual(['disabled'])
})

isolatedWorkspaceTest('fields on an agent page are large enough for a phone not to zoom', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Readable fields' })
  await page.setViewportSize({ width: 390, height: 700 })
  await page.goto(workspacePath(`/agents/${agent.id}?tab=settings`))
  await authenticateWorkspace(page)
  for (const field of ['Instructions', 'Name', 'Description'])
    await expect(page.getByLabel(field, { exact: true })).toHaveCSS('font-size', '16px')
})

isolatedWorkspaceTest('an agent page leads to its older work in the Fil and keeps hidden controls out of reach', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Busy archivist' })
  for (let index = 0; index < 8; index++)
    await workspace.api('/api/chats', 'POST', { agentId: agent.id })
  await page.setViewportSize({ width: 1440, height: 900 })
  const website = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: /^Show a project: / }).click()
  await page.getByRole('menu', { name: 'Show a project' }).getByRole('menuitemradio', { name: new RegExp(`^${website.name}`) }).click()
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Agents', exact: true }).click()
  await page.getByRole('link', { name: /Busy archivist/ }).first().click()
  await expect(page.getByRole('region', { name: 'Recent work' }).getByText('Not started')).toHaveCount(6)
  await page.getByRole('button', { name: 'Find in the Fil the conversations of Busy archivist', exact: true }).press('Enter')
  await expect(page).toHaveURL(workspacePath('/'))
  const filter = page.getByRole('textbox', { name: 'Filter conversations', exact: true })
  await expect(filter).toHaveValue('Busy archivist')
  await expect(filter).toBeFocused()
  // Its work is in every project, whatever the Fil showed.
  await expect(page.getByRole('button', { name: 'Show a project: All projects', exact: true })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Conversations', exact: true }).getByRole('article')).toHaveCount(8)

  // The foot of the dock is opaque: nothing behind it answers a press.
  await page.goto(workspacePath(`/agents/${agent.id}?tab=access`))
  const power = page.getByRole('switch', { name: 'Manage this installation', exact: true })
  await power.evaluate((element) => {
    const pane = element.closest<HTMLElement>('.page')!
    pane.scrollTop += element.getBoundingClientRect().bottom - pane.getBoundingClientRect().bottom + 4
  })
  const bounds = (await power.boundingBox())!
  await page.mouse.click(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2)
  await expect(power).not.toBeChecked()
})

isolatedWorkspaceTest('an access card says why a machine takes no work', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const node = await enroll(page, workspace, 'gpu-box')
  const agent = workspace.service.agent({ name: 'Placed agent' })
  await workspace.api(`/api/agents/${agent.id}`, 'PUT', { access: { nodes: [node] } })
  let change: Record<string, unknown> = { accepting: false }
  await page.route('**/api/nodes', async (route) => {
    const response = await route.fetch()
    const nodes = await response.json()
    await route.fulfill({ response, json: nodes.map((item: { id: string }) => item.id === node ? { ...item, status: 'online', ...change } : item) })
  })
  await page.goto(workspacePath(`/agents/${agent.id}?tab=access`))
  await authenticateWorkspace(page)
  const card = page.getByRole('main').locator('[data-agent-card="nodes"]')
  await expect(card).toContainText('gpu-box')
  await expect(card.getByText('Not accepting work', { exact: true })).toBeVisible()

  // Ready, but of the other execution backend: the agent cannot run there.
  change = { accepting: true, capabilities: { backend: 'native' } }
  await page.reload()
  await expect(card.getByText('Other execution backend', { exact: true })).toBeVisible()

  // Nothing is said of a machine without a known problem.
  change = { accepting: true, executionReady: true }
  await page.reload()
  await expect(card.getByText(/^gpu-box$/)).toBeVisible()
  await expect(card.getByText(/backend|Not accepting|Offline/)).toHaveCount(0)
})

isolatedWorkspaceTest('changing backend ignores machine filters when the controls disappear', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const nodes = Array.from({ length: 8 }, (_, index) => ({
    id: randomUUID(),
    name: `Machine ${index}`,
    tags: [],
    capabilities: { backend: index === 0 ? 'native' : 'firecracker', cpu: 1, memoryMiB: 4096 },
  }))
  await page.route('**/api/nodes', route => route.fulfill({ json: nodes }))
  await page.goto(workspacePath('/agents/new?section=nodes'))
  await authenticateWorkspace(page)
  const selected = page.getByRole('button', { name: 'Selected', exact: true })
  const native = page.getByRole('listitem', { name: 'Machine 0' })
  await expect(native).toBeVisible()
  await selected.click()
  await expect(native).toHaveCount(0)
  await page.getByRole('combobox', { name: 'Agent execution backend' }).click()
  await page.getByRole('option', { name: 'Native process · trusted people only', exact: true }).click()
  await expect(selected).toHaveCount(0)
  await expect(native).toBeVisible()
})

isolatedWorkspaceTest('removing the last unavailable skill restores the permitted skills', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const project = workspace.service.store.projects()[0]!
  const agent = workspace.service.agent({ name: 'Skill selector' })
  const skills = Array.from({ length: 8 }, (_, index) => ({ name: `allowed-${index}`, scope: 'global', valid: true }))
  skills.push({ name: 'excluded', scope: project.id, valid: true })
  const access = { ...agent.access, projects: [], skills: [`${project.id}/excluded`] }
  await page.route('**/api/agents', route => route.fulfill({ json: { agents: [{ ...agent, access }] } }))
  await page.route('**/api/skills', route => route.fulfill({ json: skills }))
  await page.goto(workspacePath(`/agents/${agent.id}?section=skills`))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Unavailable', exact: true }).click()
  const permitted = page.getByRole('checkbox', { name: /^allowed-/ })
  await expect(permitted).toHaveCount(0)
  await page.getByRole('checkbox', { name: 'excluded' }).click()
  await expect(permitted).toHaveCount(8)
  await expect(page.getByRole('button', { name: 'Select all', exact: true })).toBeVisible()
})

isolatedWorkspaceTest('a failed task stands out on its agent page', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Failing agent' })
  const chat = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Audit. fixture:fail' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).status, { timeout: 30000 }).toBe('failed')
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await authenticateWorkspace(page)
  const detail = page.getByRole('region', { name: 'Now' }).getByRole('link').locator('.text-danger')
  await expect(detail).toBeVisible()
  await expect(detail).not.toHaveClass(/text-muted/)
})

isolatedWorkspaceTest('the menu of an agent page answers the pointer', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Menu agent' })
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await authenticateWorkspace(page)
  const more = page.getByRole('button', { name: 'More for Menu agent', exact: true })
  for (const { width, height } of [{ width: 390, height: 700 }, { width: 1280, height: 800 }]) {
    await page.setViewportSize({ width, height })
    await more.click()
    await page.getByRole('menuitem', { name: 'Rules for this agent', exact: true }).click()
    await expect(page).toHaveURL(new RegExp(`/rules\\?agent=${agent.id}$`))
    await page.goBack()
  }

  // Staying to keep an edit gives the keyboard its place back.
  await page.getByRole('navigation', { name: 'Agent sections' }).getByRole('link', { name: 'Settings' }).click()
  await page.getByLabel('Description', { exact: true }).fill('Edited')
  await more.press('Enter')
  await page.getByRole('menuitem', { name: 'Rules for this agent', exact: true }).press('Enter')
  await page.getByRole('dialog', { name: 'Discard unsaved changes?' }).getByRole('button', { name: 'Keep editing', exact: true }).press('Enter')
  await expect(more).toBeFocused()
  await page.getByRole('button', { name: 'Discard', exact: true }).click()

  await more.click()
  await page.getByRole('menuitem', { name: 'Delete Menu agent', exact: true }).click()
  await page.getByRole('dialog', { name: 'Delete Menu agent?' }).getByRole('button', { name: 'Delete agent', exact: true }).click()
  await expect(page).toHaveURL(workspacePath('/agents'))
  await expect(page.getByRole('main').getByRole('link', { name: 'Menu agent', exact: true })).toHaveCount(0)
})

isolatedWorkspaceTest('a refused deletion is said once and gives the task field back', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Referenced agent' })
  await useRelayForHttpMocks(page)
  await page.route(`**/api/agents/${agent.id}`, route => route.request().method() === 'DELETE'
    ? route.fulfill({ status: 409, json: { error: 'A rule still uses this agent.' } })
    : route.continue())
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'More for Referenced agent', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Delete Referenced agent', exact: true }).click()
  await page.getByRole('dialog', { name: 'Delete Referenced agent?' }).getByRole('button', { name: 'Delete agent', exact: true }).click()
  const message = page.getByRole('region', { name: 'Agent message' })
  await expect(message.getByRole('alert')).toHaveText('A rule still uses this agent.')
  await message.getByRole('button', { name: 'Dismiss', exact: true }).click()
  await expect(message).toHaveCount(0)
  await expect(page.getByRole('link', { name: /^Give a task to Referenced agent/ })).toBeVisible()
})

isolatedWorkspaceTest('words typed while an agent is being saved stay in its draft', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Fast typist' })
  await useRelayForHttpMocks(page)
  const release = Promise.withResolvers<void>()
  const saving = Promise.withResolvers<void>()
  await page.route(`**/api/agents/${agent.id}`, async (route) => {
    if (route.request().method() === 'PUT') {
      saving.resolve()
      await release.promise
    }

    await route.continue()
  })
  await page.goto(workspacePath(`/agents/${agent.id}?tab=settings`))
  await authenticateWorkspace(page)
  const instructions = page.getByLabel('Instructions', { exact: true })
  await instructions.click()
  await page.keyboard.type('First line.')
  try {
    await page.keyboard.press('Control+s')
    await saving.promise
    await page.keyboard.type(' Second line.')
  }
  finally {
    release.resolve()
  }

  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  await expect(page.getByText('Agent saved', { exact: true })).toBeVisible()
  await expect(instructions).toHaveValue('First line. Second line.')
  await expect(bar).toContainText('1 change not saved')
  await page.keyboard.press('Control+s')
  await expect(bar).toHaveCount(0)
  expect((await workspace.api(`/api/agents/${agent.id}`)).instructions).toBe('First line. Second line.')
})

isolatedWorkspaceTest('a link to a section shows it below the floating controls, and a tab chosen from it keeps the focus', async ({ page, workspace }) => {
  // A list taller than a phone, whose choices come below its title.
  for (let index = 0; index < 12; index++)
    await workspace.api(`/api/skills/global/linked-${index}`, 'PUT', { content: `---\nname: linked-${index}\ndescription: Step ${index}\n---\nDo step ${index}.\n` })

  const agent = workspace.service.agent({ name: 'Linked agent', access: { projects: [], skills: ['global/linked-1'], mcps: null } })
  await page.setViewportSize({ width: 1366, height: 650 })
  await page.goto(workspacePath(`/agents/${agent.id}?section=model`))
  await authenticateWorkspace(page)
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await expect(page.getByRole('heading', { name: 'Model', level: 2 })).toBeInViewport({ ratio: 1 })
  await expectUncovered(picker)

  await page.setViewportSize({ width: 390, height: 700 })
  await page.goto(workspacePath(`/agents/${agent.id}?section=skills`))
  const back = page.getByRole('link', { name: 'Back to access', exact: true })
  await expect(back).toBeInViewport({ ratio: 1 })
  await expectUncovered(back)

  const settings = page.getByRole('navigation', { name: 'Agent sections' }).getByRole('link', { name: 'Settings' })
  await settings.press('Enter')
  await expect(page.getByLabel('Instructions', { exact: true })).toBeVisible()
  await expect(settings).toBeFocused()

  // An agent not created yet reopens on the tab its address names too.
  await page.goto(workspacePath('/agents/new?tab=access'))
  await expect(page.getByRole('button', { name: 'Change Projects', exact: true })).toBeVisible()
  await expect(page).toHaveURL(workspacePath('/agents/new?tab=access'))
})

isolatedWorkspaceTest('a late answer or a resize leaves a reader where they scrolled', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Scrolled agent' })
  await page.setViewportSize({ width: 720, height: 420 })
  await useRelayForHttpMocks(page)
  const configuration = Promise.withResolvers<void>()
  await page.route('**/api/agent-avatars', async (route) => {
    await configuration.promise
    await route.fulfill({ json: { configured: false } })
  })
  const pane = page.locator('.page')
  try {
    await page.goto(workspacePath(`/agents/${agent.id}`))
    await authenticateWorkspace(page)
    await page.getByRole('navigation', { name: 'Agent sections' }).getByRole('link', { name: 'Settings' }).click()
    await expect(page.getByLabel('Instructions', { exact: true })).toBeVisible()
    await pane.hover()
    await page.mouse.wheel(0, 700)
    await expect.poll(() => pane.evaluate(element => element.scrollTop)).toBeGreaterThan(300)
  }
  finally {
    configuration.resolve()
  }

  await expect(page.getByText('Connect and enable a Codex account in Connections')).toBeVisible()
  await page.setViewportSize({ width: 740, height: 440 })
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(await pane.evaluate(element => element.scrollTop)).toBeGreaterThan(300)

  // Even while the end of the field they were in still shows.
  await page.setViewportSize({ width: 1100, height: 800 })
  const instructions = page.getByLabel('Instructions', { exact: true })
  await instructions.click()
  // The page brings the focused field into view on the next frame: a reader scrolls after it.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  await pane.evaluate((element) => {
    const field = element.querySelector('textarea')!
    element.scrollTop += field.getBoundingClientRect().bottom - element.getBoundingClientRect().top - 130
  })
  const place = await pane.evaluate(element => element.scrollTop)
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  await page.setViewportSize({ width: 1100, height: 780 })
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(Math.abs(await pane.evaluate(element => element.scrollTop) - place)).toBeLessThanOrEqual(21)
})

isolatedWorkspaceTest('Agent tabs and access cards keep keyboard focus when resizing', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 800 })
  const agent = workspace.service.agent({ name: 'Resize focus agent' })
  await page.goto(workspacePath(`/agents/${agent.id}?tab=access`))
  await authenticateWorkspace(page)
  const access = page.getByRole('navigation', { name: 'Agent sections' }).getByRole('link', { name: 'Access' })
  const change = page.getByRole('button', { name: 'Change Projects', exact: true })
  // The page's own way back is only on phones; the rail takes its focus.
  await page.setViewportSize({ width: 390, height: 800 })
  await page.getByRole('link', { name: 'Back to agents', exact: true }).focus()
  await page.setViewportSize({ width: 1440, height: 800 })
  await expect(page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Agents', exact: true })).toBeFocused()

  for (const control of [access, change]) {
    await control.focus()
    for (const width of [920, 390, 1440]) {
      await page.setViewportSize({ width, height: 800 })
      await expect(control).toBeFocused()
      await expect(control).toBeInViewport({ ratio: 1 })
    }
  }
})

test('automatic placement saves ordered node priorities on the agent', async ({ page, workspace, browserName }, testInfo) => {
  test.setTimeout(60000)
  await signIn(page)
  const first = await enroll(page, workspace, 'Priority machine one')
  const second = await enroll(page, workspace, 'Priority machine two')
  const third = await enroll(page, workspace, 'Priority machine three')
  await page.goto(workspacePath('/agents/new'))
  await page.getByLabel('Name', { exact: true }).fill('Automatic placement')
  const id = await createAgent(page)
  await openAgentSection(page, 'Machines')
  await expect(page.getByRole('button', { name: 'Prioritize Priority machine one', exact: true })).toBeDisabled()
  await page.getByRole('switch', { name: 'Can run its conversations on Priority machine one', exact: true }).check()
  await page.getByRole('switch', { name: 'Can run its conversations on Priority machine two', exact: true }).check()
  await page.getByRole('switch', { name: 'Can run its conversations on Priority machine three', exact: true }).check()
  await page.getByRole('button', { name: 'Prioritize Priority machine one', exact: true }).click()
  await page.getByRole('button', { name: 'Prioritize Priority machine two', exact: true }).click()
  await page.getByRole('button', { name: 'Prioritize Priority machine three', exact: true }).click()
  const priorities = page.getByRole('list', { name: 'Machine priorities', exact: true })
  const handle = (name: string) => priorities.getByRole('button', { name: `Drag Priority machine ${name} to reorder`, exact: true })
  const dragPoints = async (from: string, to: string) => {
    // Both endpoints must remain reachable after scrolling, including on phones.
    await priorities.evaluate(list => list.scrollIntoView({ block: 'center' }))
    const source = handle(from)
    const target = handle(to)
    await expectUncovered(source)
    await expectUncovered(target)
    const start = (await source.boundingBox())!
    const end = (await target.boundingBox())!
    return {
      start: { x: start.x + start.width / 2, y: start.y + start.height / 2 },
      end: { x: end.x + end.width / 2, y: end.y + end.height / 2 },
    }
  }

  const drag = async (from: string, to: string, cancel = false) => {
    const { start, end } = await dragPoints(from, to)
    await page.mouse.move(start.x, start.y)
    await page.mouse.down()
    await page.mouse.move(end.x, end.y, { steps: 12 })
    if (cancel)
      await page.keyboard.press('Escape')
    await page.mouse.up()
  }

  // Move across several rows in either direction. Dropping and cancelling preserve grants.
  await drag('three', 'one')
  await expect(priorities.getByRole('listitem').first()).toContainText('1. Priority machine three')
  await drag('three', 'two')
  await expect(priorities.getByRole('listitem').last()).toContainText('3. Priority machine three')
  await drag('three', 'one', true)
  await expect(priorities.getByRole('listitem').last()).toContainText('3. Priority machine three')
  await page.getByRole('button', { name: 'Move Priority machine two up', exact: true }).focus()
  await page.keyboard.press('Enter')
  await page.screenshot({ path: testInfo.outputPath('node-priorities-desktop.png'), fullPage: true })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await drag('three', 'one')
  await expect(priorities.getByRole('listitem').nth(1)).toContainText('2. Priority machine three')
  await expect(priorities).toBeInViewport()
  await page.screenshot({ path: testInfo.outputPath('node-priorities-phone-dark.png'), fullPage: true })
  if (browserName === 'chromium') {
    // Browser touch input exercises pointer capture and touch-action, rather than synthetic DOM events.
    const session = await page.context().newCDPSession(page)
    await session.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 })
    const touchDrag = async (from: string, to: string, cancel = false) => {
      const { start, end } = await dragPoints(from, to)
      await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [start] })
      for (let step = 1; step <= 10; step++) {
        const x = start.x + (end.x - start.x) * step / 10
        const y = start.y + (end.y - start.y) * step / 10
        await session.send('Input.dispatchTouchEvent', {
          type: 'touchMove',
          touchPoints: [{ x, y }],
        })
      }

      await session.send('Input.dispatchTouchEvent', { type: cancel ? 'touchCancel' : 'touchEnd', touchPoints: [] })
    }

    await touchDrag('one', 'three')
    await expect(priorities.getByRole('listitem').nth(1)).toContainText('2. Priority machine one')
    await touchDrag('one', 'three')
    await expect(priorities.getByRole('listitem').nth(1)).toContainText('2. Priority machine three')
    await touchDrag('one', 'two', true)
    await expect(priorities.getByRole('listitem').last()).toContainText('3. Priority machine one')
    await session.send('Emulation.setTouchEmulationEnabled', { enabled: false })
    await session.detach()
  }

  await saveAgent(page)
  const saved = await workspace.api(`/api/agents/${id}`)
  expect(saved.access.backend).toBe('auto')
  expect(saved.nodePriorities).toEqual([second, third, first])
  expect(saved.access.nodes).toEqual(expect.arrayContaining([first, second, third]))
  await page.reload()
  await openAgentSection(page, 'Machines')
  await expect(page.getByText('1. Priority machine two', { exact: true })).toBeVisible()
  await expect(page.getByText('2. Priority machine three', { exact: true })).toBeVisible()
  // This longer gesture journey must not spend the following tests' shared request budget.
  await workspace.restart()
})

async function signIn(page: Page) {
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await expect(page.locator('.shell')).toBeVisible({ timeout: 30000 })
}

async function enroll(page: Page, workspace: Workspace, name: string, backend: 'firecracker' | 'native' = 'firecracker') {
  const invitation = await workspace.api('/api/nodes/enrollments', 'POST', backend === 'native' ? { name, backend } : { name })
  const response = await page.request.post(`${workspace.installationUrl}/internal/nodes/enroll`, {
    data: {
      code: invitation.code,
      name,
      runtimeId: 'development',
      capabilities: {
        os: 'linux',
        arch: 'x86_64',
        backend,
        kvm: backend === 'firecracker',
        cpu: 8,
        memoryMiB: 16384,
        diskMiB: 65536,
        diskTotalMiB: 65536,
      },
    },
  })
  expect(response.ok()).toBe(true)
  const node = await response.json()
  const heartbeat = await page.request.post(`${workspace.installationUrl}/internal/nodes/heartbeat`, {
    headers: { authorization: `Bearer ${node.token}` },
    data: { runtimeId: 'development' },
  })
  expect(heartbeat.ok()).toBe(true)
  return node.nodeId as string
}

test('an agent is created on its page and its access is inherited by a scheduled conversation on mobile in both themes', async ({ page, workspace }, testInfo) => {
  test.setTimeout(60000)
  await signIn(page)
  await page.goto(workspacePath('/agents'))
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.getByRole('heading', { name: 'Main agent', exact: true })).toBeVisible()
  await page.getByRole('link', { name: 'New agent', exact: true }).click()
  await expect(page).toHaveURL(/\/agents\/new\?section=identity$/)
  await page.getByLabel('Name', { exact: true }).fill('Scoped reviewer')
  await openAgentSection(page, 'Projects')
  await page.getByRole('group', { name: 'Projects access' }).getByRole('button', { name: 'Choose', exact: true }).click()
  await page.getByLabel('Design system', { exact: true }).check()
  await openAgentSection(page, 'Skills')
  await page.getByRole('group', { name: 'Skills access' }).getByRole('button', { name: 'Choose', exact: true }).click()
  await page.getByLabel('review', { exact: true }).check()
  // GitHub accounts are plugin instances, granted like any other: the page has no GitHub section.
  await expect(page.getByRole('navigation', { name: 'Agent sections' }).getByRole('link', { name: /^GitHub/ })).toHaveCount(0)
  await openAgentSection(page, 'Execution mode')
  await page.getByRole('radio', { name: /Read only/ }).check()
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [390, 320]) {
      await page.setViewportSize({ width, height: 844 })
      await expectSingleScroll(page)
      await page.screenshot({ path: testInfo.outputPath(`agent-access-${colorScheme}-${width}.png`), animations: 'disabled' })
    }
  }

  await page.setViewportSize({ width: 390, height: 844 })
  const id = await createAgent(page)
  await expect(page.getByRole('heading', { name: 'Scoped reviewer', level: 1 })).toBeVisible()
  await openAllAgents(page)
  await expect(page.locator('li[data-agent-card]').filter({ hasText: 'Scoped reviewer' })).toContainText('1 project · 1 machine')
  await expect(page.getByRole('main').locator(`a[href$="/agents/${id}"]`).first()).toBeVisible()
  await page.goto(workspacePath(`/rules?agent=${id}`))
  await page.getByRole('button', { name: 'Schedule an agent' }).click()
  await expect(page.getByRole('combobox', { name: 'Agent', exact: true })).toHaveValue('Scoped reviewer')
  await page.getByLabel('Name', { exact: true }).fill('Review the repository')
  await page.getByLabel('Brief').fill('Review code without making changes.')
  await page.screenshot({ path: testInfo.outputPath('agent-first-schedule.png'), animations: 'disabled' })
  await page.getByRole('button', { name: 'Create schedule', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Review the repository' })).toBeVisible()

  const rule = (await workspace.api('/api/hook-rules')).rules.find((entry: { name: string }) => entry.name === 'Review the repository')
  const chat = await runSchedule(workspace, rule)
  const project = workspace.service.store.projects().find(item => item.name === 'Design system')!
  await expect.poll(() => workspace.service.store.run(chat.id)?.snapshot, { timeout: 20000 }).toMatchObject({
    agent: {
      id,
      access: { projects: [project.id], skills: ['global/review'], sandbox: 'read-only' },
    },
    skills: [{ name: 'review' }],
  })
})

async function mockCreationRetry(page: Page, kind: 'projects' | 'agents', failure: 'refresh' | 'lost response') {
  const creations: string[] = []
  const state = { creations, rejectRefresh: false, createdId: '' }
  await page.route(`**/api/${kind}`, async (route) => {
    const request = route.request()
    if (request.method() === 'POST') {
      creations.push(request.postData()!)
      const response = await route.fetch()
      state.createdId = (await response.json()).id
      if (creations.length === 1 && failure === 'lost response') {
        await route.abort('failed')
        return
      }

      state.rejectRefresh = creations.length === 1 && failure === 'refresh'
      await route.fulfill({ response })
    }
    else if (request.method() === 'GET' && state.rejectRefresh) {
      await route.fulfill({ status: 400, json: { error: 'Resource list temporarily rejected' } })
    }
    else {
      await route.continue()
    }
  })
  return state
}

// Agents are created on their own page; see the agent retry journeys below.
for (const failure of ['refresh', 'lost response'] as const) {
  test(`projects retry updates the same resource after ${failure}`, async ({ page, workspace }, testInfo) => {
    await useRelayForHttpMocks(page)
    await page.goto(workspacePath('/projects'))
    await authenticateWorkspace(page)
    await page.getByRole('button', { name: 'Add a project', exact: true }).click()
    const dialog = page.getByRole('dialog')
    const name = `Retry projects ${failure}`
    await dialog.getByLabel('Name', { exact: true }).fill(name)
    await dialog.getByLabel('Project directory', { exact: true }).fill(workspace.projectPath)

    let updates = 0
    let rejectUpdate = false
    await page.route('**/api/projects/*', async (route) => {
      if (route.request().method() !== 'PUT') {
        await route.continue()
        return
      }

      updates++
      if (rejectUpdate)
        await route.fulfill({ status: 400, json: { error: 'Update temporarily rejected' } })
      else
        await route.continue()
    })
    const retry = await mockCreationRetry(page, 'projects', failure)

    await page.setViewportSize({ width: 390, height: 844 })
    await dialog.getByRole('button', { name: 'Save project', exact: true }).click()
    await expect(dialog.getByRole('alert')).toContainText(failure === 'refresh' ? 'saved, but the workspace could not be reloaded' : 'Could not confirm whether the project was saved')
    await expectUncovered(dialog.getByRole('alert'))
    retry.rejectRefresh = false
    const initialProjects: ListProjectsOutput = await workspace.api('/api/projects')
    const first = initialProjects.projects.filter(item => item.id === retry.createdId)
    expect(first).toHaveLength(1)
    const createdAt = first[0].createdAt
    await page.screenshot({ path: testInfo.outputPath(`projects-${failure.replaceAll(' ', '-')}-mobile.png`), animations: 'disabled' })
    await dialog.getByLabel('Name', { exact: true }).fill(`${name} edited`)
    if (failure === 'refresh') {
      rejectUpdate = true
      await dialog.getByRole('button', { name: 'Save project', exact: true }).click()
      await expect(dialog.getByRole('alert')).toContainText('Project saved, but the latest changes could not be saved. Update temporarily rejected')
      await expectUncovered(dialog.getByRole('alert'))
      await page.screenshot({ path: testInfo.outputPath('projects-update-mobile.png'), animations: 'disabled' })
      rejectUpdate = false
    }

    await dialog.getByRole('button', { name: 'Save project', exact: true }).click()
    await expect(dialog).toHaveCount(0)

    const updatedProjects: ListProjectsOutput = await workspace.api('/api/projects')
    const saved = updatedProjects.projects.filter(item => item.name.startsWith(name))
    expect(saved).toHaveLength(1)
    expect(saved[0]).toMatchObject({ id: retry.createdId, name: `${name} edited`, createdAt })
    expect(updates).toBe(failure === 'refresh' ? 2 : 1)
    expect(retry.creations).toHaveLength(failure === 'refresh' ? 1 : 2)
    if (failure === 'lost response')
      expect(retry.creations[1]).toBe(retry.creations[0])

    if (failure === 'refresh') {
      rejectUpdate = true
      await page.getByRole('button', { name: `More for ${name} edited`, exact: true }).click()
      await page.getByRole('menuitem', { name: `Edit ${name} edited`, exact: true }).click()

      await dialog.getByRole('button', { name: 'Save project', exact: true }).click()
      await expect(dialog.getByRole('alert')).toHaveText('Could not save the project. Update temporarily rejected')
    }
  })
}

for (const failure of ['refresh', 'lost response'] as const) {
  test(`agent creation retry updates the same agent after ${failure}`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    await page.goto(workspacePath('/agents/new'))
    await authenticateWorkspace(page)
    const name = `Retry agent ${failure}`
    await page.getByLabel('Name', { exact: true }).fill(name)

    const retry = await mockCreationRetry(page, 'agents', failure)

    await page.setViewportSize({ width: 390, height: 844 })
    const bar = page.getByRole('region', { name: 'Unsaved changes' })
    await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
    await expect(bar.getByRole('alert')).toContainText(failure === 'refresh' ? 'Agent saved, but the workspace could not be reloaded' : 'Could not confirm whether the agent was saved')
    await expectUncovered(bar.getByRole('alert'))
    retry.rejectRefresh = false
    await page.getByLabel('Name', { exact: true }).fill(`${name} edited`)
    // After a lost response the creation is replayed, then updated with the newer edits.
    let updates = 0
    await page.route('**/api/agents/*', async (route) => {
      if (route.request().method() !== 'PUT') {
        await route.continue()
        return
      }

      updates++
      if (updates === 1)
        await route.fulfill({ status: 500, json: { error: 'Update temporarily unavailable' } })
      else
        await route.continue()
    })
    await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
    // Once the agent exists, a rejected update only concerns the newer edits.
    await expect(bar.getByRole('alert')).toContainText('Agent saved, but the latest changes could not be saved. Update temporarily unavailable')
    await bar.getByRole('button', { name: 'Create agent', exact: true }).click()

    await expect(page).toHaveURL(new RegExp(`/agents/${retry.createdId}$`))
    // Either way the newer edits reach the created agent by an update.
    expect(updates).toBe(2)

    const saved = (await workspace.api('/api/agents')).filter((item: { name: string }) => item.name.startsWith(name))
    expect(saved).toHaveLength(1)
    expect(saved[0]).toMatchObject({ id: retry.createdId, name: `${name} edited` })
    expect(retry.creations).toHaveLength(failure === 'refresh' ? 1 : 2)
    if (failure === 'lost response')
      expect(retry.creations[1]).toBe(retry.creations[0])
  })
}

test('agents start unlimited and retain an optional limit after saving', async ({ page, workspace }) => {
  await signIn(page)
  await page.goto(workspacePath('/agents/new'))
  await page.getByLabel('Name', { exact: true }).fill('Long running agent')
  await openAgentSection(page, 'Limits')
  await expect(page.getByLabel('No time limit', { exact: true })).toBeChecked()
  await expect(page.getByLabel('Time limit (minutes)')).toHaveCount(0)
  const id = await createAgent(page)
  const saved = (await workspace.api('/api/agents')).find((agent: { id: string }) => agent.id === id)
  expect(saved.timeoutMinutes).toBe(0)
  await openAgentSection(page, 'Limits')
  await page.getByLabel('No time limit', { exact: true }).uncheck()
  await page.getByLabel('Time limit (minutes)').fill('45')
  await expect(page.getByRole('region', { name: 'Unsaved changes' })).toContainText('1 change not saved')
  await saveAgent(page)
  await page.reload()
  await openAgentSection(page, 'Limits')
  await expect(page.getByLabel('Time limit (minutes)')).toHaveValue('45')
  await page.getByLabel('No time limit', { exact: true }).check()
  await saveAgent(page)
  expect((await workspace.api('/api/agents')).find((agent: { id: string }) => agent.id === id).timeoutMinutes).toBe(0)
})

test('the privilege review names every account that can use the agent', async ({ page, workspace }, testInfo) => {
  await useRelayForHttpMocks(page)
  await signIn(page)
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Shared agent' })
  const memberId = 'a0e2e55c-d22b-4fc2-b6dc-ed917663ac16'
  await page.route('**/api/installations/*/sharing', route => route.fulfill({
    json: {
      members: [{ id: memberId, email: 'member@example.test', accessId: 'member-1' }],
      invitations: [],
    },
  }))
  await page.route(`**/api/agents/${agent.id}/accounts`, route => route.fulfill({
    json: {
      agentId: agent.id,
      accounts: [{ accountId: memberId, accessId: 'member-1', grantedAt: 1 }],
    },
  }))
  await page.route(`**/api/agents/${agent.id}/preview`, route => route.fulfill({
    json: { runs: { queued: 0, running: 0 }, delegations: [] },
  }))
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await openAgentSection(page, 'Elevated rights')
  await page.getByRole('switch', { name: 'Manage this installation', exact: true }).check()
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()

  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await expect(review).toContainText('Added: installation management.')
  await expect(review).toContainText('In direct owner chats it can create agents and grant its own permissions')
  await expect(review).toContainText('Agent administration requires a direct conversation written only by the owner. Accounts with access to this agent: Installation owner, member@example.test. Hook rules that can use this agent: none configured.')
  await review.screenshot({ path: testInfo.outputPath('agent-rights-review-audience.png'), animations: 'disabled' })
})

async function loseFirstAgentCreationReply(page: Page) {
  const creation = { id: '' }
  await page.route('**/api/agents', async (route) => {
    if (creation.id || route.request().method() !== 'POST')
      return route.continue()
    const response = await route.fetch()
    creation.id = (await response.json()).id
    await route.abort('failed')
  })
  return creation
}

isolatedWorkspaceTest('a lost creation reply cannot revoke a concurrent administration grant', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await signIn(page)
  await page.goto(workspacePath('/agents/new'))
  await page.getByLabel('Name', { exact: true }).fill('Recovered manager')
  const creation = await loseFirstAgentCreationReply(page)
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  const submit = bar.getByRole('button', { name: 'Create agent', exact: true })
  await submit.click()
  await expect(bar.getByRole('alert')).toContainText('Could not confirm')
  const path = `/api/agents/${creation.id}`
  const current = await workspace.api(path)
  await workspace.api(path, 'PUT', {
    ...current,
    access: { ...current.access, installation: true, agentAdministration: true },
  })
  await submit.click()
  await expect(bar.getByRole('alert')).toContainText('Agent recovered. Reload to review')
  expect((await workspace.api(path)).access.agentAdministration).toBe(true)
})

for (const keepAdministration of [true, false]) {
  isolatedWorkspaceTest(`recovering an administrator cannot restore browser access revoked elsewhere (administration retained: ${keepAdministration})`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    await signIn(page)
    await page.goto(workspacePath('/agents/new'))
    await page.getByLabel('Name', { exact: true }).fill('Recovered administrator')
    await openAgentSection(page, 'Elevated rights')
    await page.getByRole('switch', { name: 'Manage this installation', exact: true }).check()
    await page.getByRole('switch', { name: 'Grant native administrator access' }).check()
    await page.getByRole('switch', { name: 'Use a browser', exact: true }).check()
    const creation = await loseFirstAgentCreationReply(page)
    const bar = page.getByRole('region', { name: 'Unsaved changes' })
    const review = page.getByRole('dialog', { name: 'Review before saving' })
    const submit = async () => {
      await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
      await review.getByRole('button', { name: 'Save', exact: true }).click()
    }

    await submit()
    await expect(review.getByRole('alert')).toContainText('Could not confirm')
    await review.getByRole('button', { name: 'Back to editing' }).click()
    const { id: createdId } = creation
    const path = `/api/agents/${createdId}`
    const current = await workspace.api(path)
    expect(current.access.browser).toBe(true)
    if (!keepAdministration)
      await page.getByRole('switch', { name: 'Grant native administrator access' }).uncheck()
    await workspace.api(path, 'PUT', {
      ...current,
      access: { ...current.access, agentAdministration: keepAdministration, browser: false },
    })
    await submit()
    await expect(bar.getByRole('alert')).toContainText('Agent recovered. Reload to review')
    const recovered = await workspace.api(path)
    expect(recovered.access.browser).toBe(false)
    expect(!!recovered.access.agentAdministration).toBe(keepAdministration)

    const memberId = 'a0e2e55c-d22b-4fc2-b6dc-ed917663ac16'
    await page.route('**/api/installations/*/sharing', route => route.fulfill({
      json: { members: [{ id: memberId, email: 'member@example.test', accessId: 'member-1' }], invitations: [] },
    }))
    await page.route(`**/api/agents/${createdId}/accounts`, route => route.fulfill({
      json: { agentId: createdId, accounts: [{ accountId: memberId, accessId: 'member-1', grantedAt: 1 }] },
    }))
    await page.route(`**/api/agents/${createdId}/preview`, route => route.fulfill({
      json: { runs: { queued: 0, running: 0 }, delegations: [], hookRules: ['Weekly'] },
    }))
    await bar.getByRole('button', { name: 'Reload', exact: true }).click()
    const browser = page.getByRole('switch', { name: 'Use a browser', exact: true })
    await expect(browser).not.toBeChecked()
    await browser.check()
    await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
    await expect(review).toContainText('member@example.test')
    await expect(review).toContainText('Weekly')
  })
}

isolatedWorkspaceTest('a committed creation with a lost reply preserves the owner’s subsequent revocation', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await signIn(page)
  await page.goto(workspacePath('/agents/new'))
  await page.getByLabel('Name', { exact: true }).fill('Revoked manager')
  await openAgentSection(page, 'Elevated rights')
  const installation = page.getByRole('switch', { name: 'Manage this installation', exact: true })
  const administration = page.getByRole('switch', { name: 'Grant native administrator access' })
  let createdId = ''
  const sent: boolean[] = []
  await page.route('**/api/agents', async (route) => {
    if (createdId || route.request().method() !== 'POST')
      return route.continue()
    sent.push(!!route.request().postDataJSON().settings.access.agentAdministration)
    if (sent.length === 1)
      return route.abort('failed')
    const response = await route.fetch()
    createdId = (await response.json()).id
    await route.abort('failed')
  })
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  const submit = bar.getByRole('button', { name: 'Create agent', exact: true })
  await submit.click()
  await expect(bar.getByRole('alert')).toContainText('Could not confirm')
  await installation.check()
  await administration.check()
  await submit.click()
  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(review.getByRole('alert')).toContainText('Could not confirm')
  expect(sent).toEqual([false, true])
  expect((await workspace.api(`/api/agents/${createdId}`)).access.agentAdministration).toBe(true)
  await review.getByRole('button', { name: 'Back to editing' }).click()
  await administration.uncheck()
  await installation.uncheck()
  await submit.click()
  await bar.getByRole('button', { name: 'Reload', exact: true }).click()
  await expect(submit).toBeEnabled()
  await expect(administration).not.toBeChecked()
  await expect(installation).not.toBeChecked()
  await submit.click()
  await expect(page).toHaveURL(new RegExp(`/agents/${createdId}$`))
  const current = await workspace.api(`/api/agents/${createdId}`)
  expect(current.access.agentAdministration).toBeFalsy()
  expect(current.access.installation).toBe(false)
})

isolatedWorkspaceTest('a failed creation cannot replay a superseded administration grant', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await signIn(page)
  await page.goto(workspacePath('/agents/new'))
  await page.getByLabel('Name', { exact: true }).fill('Corrected worker')
  await openAgentSection(page, 'Elevated rights')
  const installation = page.getByRole('switch', { name: 'Manage this installation', exact: true })
  const administration = page.getByRole('switch', { name: 'Grant native administrator access' })
  await installation.check()
  await administration.check()
  const sent: boolean[] = []
  await page.route('**/api/agents', async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    sent.push(!!route.request().postDataJSON().settings.access.agentAdministration)
    if (sent.length === 1)
      return route.abort('failed')
    await route.continue()
  })
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  const submit = bar.getByRole('button', { name: 'Create agent', exact: true })
  await submit.click()
  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(review.getByRole('alert')).toContainText('Could not confirm whether the agent was saved')
  await review.getByRole('button', { name: 'Back to editing' }).click()
  await administration.uncheck()
  await installation.uncheck()
  await submit.click()
  await expect(page).toHaveURL(/\/agents\/[0-9a-f-]{36}$/)
  expect(sent).toEqual([true, false])
})

isolatedWorkspaceTest('a pending model check cannot turn an unreviewed creation into an administrator', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await signIn(page)
  await page.goto(workspacePath('/agents/new'))
  await page.getByLabel('Name', { exact: true }).fill('Ordinary worker')
  await openAgentSection(page, 'Machines')
  const reserve = page.getByRole('switch', { name: 'Can reserve Current runner exclusively', exact: true })
  await reserve.focus()
  const release = Promise.withResolvers<void>()
  await page.route('**/codex/model-availability', async (route) => {
    await release.promise
    await route.fulfill({ json: { connected: true, models: [] } })
  })
  const checking = page.waitForRequest('**/codex/model-availability')
  try {
    await page.keyboard.press('Control+s')
    await checking
    // Neither a press nor the keyboard reaches a right while the agent is being created.
    const place = (await reserve.boundingBox())!
    await page.mouse.click(place.x + place.width / 2, place.y + place.height / 2)
    await page.keyboard.press('Space')
    await expect(reserve).not.toBeChecked()
    await page.getByRole('navigation', { name: 'Agent sections' }).getByRole('link', { name: 'Access' }).click()
    await expect(page.getByRole('switch', { name: 'Manage this installation', exact: true })).toBeDisabled()
    await expect(page.getByRole('switch', { name: 'Grant native administrator access' })).toBeDisabled()
  }
  finally {
    release.resolve()
  }

  await expect(page).toHaveURL(/\/agents\/[0-9a-f-]{36}$/)
  const agent = (await workspace.api('/api/agents')).find((item: { name: string }) => item.name === 'Ordinary worker')
  expect(agent.access.installation).toBe(false)
  expect(agent.access.agentAdministration).toBeFalsy()
  expect(agent.exclusiveNodes).toEqual([])
})

isolatedWorkspaceTest('a right changed while its review is prepared is neither shown as reviewed nor sent', async ({ page, workspace }) => {
  const first = await enroll(page, workspace, 'first-box')
  const second = await enroll(page, workspace, 'second-box')
  const agent = workspace.service.agent({ name: 'Careful agent' })
  await workspace.api(`/api/agents/${agent.id}`, 'PUT', { access: { nodes: [first, second] } })
  await useRelayForHttpMocks(page)
  const release = Promise.withResolvers<void>()
  await page.route(`**/api/agents/${agent.id}/preview`, async (route) => {
    await release.promise
    await route.continue()
  })
  const reserve = (name: string) => page.getByRole('switch', { name: `Can reserve ${name} exclusively`, exact: true })
  try {
    await signIn(page)
    await page.goto(workspacePath(`/agents/${agent.id}?section=nodes`))
    await reserve('first-box').check()
    const previewing = page.waitForRequest(`**/api/agents/${agent.id}/preview`)
    await page.keyboard.press('Control+s')
    await previewing
    await reserve('second-box').check()
  }
  finally {
    release.resolve()
  }

  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await expect(review).toContainText('first-box')
  await expect(review).not.toContainText('second-box')
  await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(review).toHaveCount(0)
  // The later change waits for its own review.
  await expect(page.getByRole('region', { name: 'Unsaved changes' })).toContainText('1 change not saved')
  await expect(reserve('second-box')).toBeChecked()
  expect((await workspace.api(`/api/agents/${agent.id}`)).exclusiveNodes).toEqual([first])
})

test('installation management is a reviewed power, and the main agent keeps its fixed access', async ({ page, workspace }, testInfo) => {
  await signIn(page)
  await page.goto(workspacePath('/agents/new'))
  await page.getByLabel('Name', { exact: true }).fill('Installation helper')
  await openAgentSection(page, 'Elevated rights')
  const power = page.getByRole('switch', { name: 'Manage this installation', exact: true })
  const administration = page.getByRole('switch', { name: 'Grant native administrator access' })
  await expect(power).not.toBeChecked()
  await expect(administration).toBeDisabled()
  await power.check()
  await expect(administration).not.toBeChecked()
  await administration.check()
  await expect(power).toBeDisabled()
  await page.getByRole('button', { name: 'Create agent', exact: true }).click()
  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await expect(review).toContainText('Added: installation management.')
  await expect(review).toContainText('In direct owner chats it can create agents and grant its own permissions')
  await expect(review).toContainText('Agent administration requires a direct conversation written only by the owner. Accounts with access to this agent: Installation owner. Hook rules that can use this agent: none configured.')
  await expect(review.getByText('Power', { exact: true }).first()).toBeVisible()
  await expect(review).toContainText('Added: grant native administrator access.')
  await expect(review).toContainText('Only the owner can ask it to administer agents.')
  await review.screenshot({ path: testInfo.outputPath('agent-rights-review-audience.png'), animations: 'disabled' })
  await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page).toHaveURL(/\/agents\/[0-9a-f-]{36}$/)
  const agent = (await workspace.api('/api/agents')).find((item: { name: string }) => item.name === 'Installation helper')
  expect(agent.access.installation).toBe(true)
  expect(agent.access.agentAdministration).toBe(true)
  await openAgentSection(page, 'Elevated rights')
  await expect(power).toBeChecked()
  // Removing a power saves directly: nothing is interrupted.
  await administration.uncheck()
  await power.uncheck()
  await saveAgent(page)
  expect((await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id).access.installation).toBe(false)

  // Reloading re-reads the workspace: start with a fresh request budget, keeping the data.
  await workspace.restart()
  await page.goto(workspacePath(`/agents/${MAIN_AGENT_ID}?tab=access`))
  await expect(page.getByText('Its projects, skills and MCP connections are fixed.', { exact: true })).toBeVisible()
  await expectHelp(page, 'fixed access', 'The main agent always has access to every project, skill and MCP connection')
  const fixed = [['projects', 'Projects'], ['skills', 'Skills'], ['mcps', 'MCP & tools']] as const
  for (const [section, title] of fixed) {
    await expect(page.getByRole('main').locator(`[data-agent-card="${section}"]`)).toContainText('Fixed')
    await expect(page.getByRole('button', { name: `Change ${title}`, exact: true })).toHaveCount(0)
  }

  // A link to the section itself says the same.
  for (const [section, title] of fixed) {
    await page.goto(workspacePath(`/agents/${MAIN_AGENT_ID}?section=${section}`))
    await expectHelp(page, title, 'The main agent always has access to every project, skill and MCP connection')
    await expect(page.getByText('Fixed', { exact: true }).last()).toBeVisible()
    await expect(page.getByRole('button', { name: 'Choose', exact: true })).toHaveCount(0)
    await expect(page.getByRole('radio')).toHaveCount(0)
  }

  await openAgentSection(page, 'Elevated rights')
  await power.check()
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 900 })
    await expectSingleScroll(page)
    await page.screenshot({ path: testInfo.outputPath(`main-agent-${width}.png`), animations: 'disabled' })
  }

  await saveAgent(page, true)
  expect((await workspace.api('/api/agents')).find((item: { id: string }) => item.id === MAIN_AGENT_ID).access.installation).toBe(true)
  const main = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === MAIN_AGENT_ID)
  await workspace.api(`/api/agents/${MAIN_AGENT_ID}`, 'PUT', { ...main, access: { ...main.access, installation: false } })
})

isolatedWorkspaceTest('Patchright browser is a reviewed power and manages encrypted profile status and deletion', async ({ page, workspace }) => {
  await signIn(page)
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Portal watcher' })
  await useRelayForHttpMocks(page)

  let profileState: AgentBrowserProfile = {
    agentId: agent.id,
    enabled: false,
    hasProfile: true,
    inUse: true,
    sizeBytes: 4096,
    revision: 'rev-e2e-1',
    updatedAt: 1_700_000_000_000,
    lastUsedAt: 1_700_000_000_000,
  }
  let deleteCalls = 0
  await page.route(`**/api/agents/${agent.id}/browser-profile`, async (route) => {
    if (route.request().method() === 'DELETE') {
      deleteCalls++
      profileState = {
        agentId: agent.id,
        enabled: profileState.enabled,
        hasProfile: false,
        inUse: false,
        sizeBytes: 0,
      }
      return route.fulfill({ json: { agentId: agent.id, deleted: true } })
    }

    return route.fulfill({ json: profileState })
  })

  await page.goto(workspacePath(`/agents/${agent.id}`))
  await openAgentSection(page, 'Elevated rights')
  const browserSwitch = page.getByRole('switch', { name: 'Use a browser', exact: true })
  await expect(browserSwitch).not.toBeChecked()
  await expect(page.getByText('Encrypted archive: 4.0 KiB')).toBeVisible()
  await expect(page.getByText('currently in use by an active conversation')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Delete profile', exact: true })).toBeDisabled()

  // Enabling Patchright browser triggers the elevated-rights review dialog before saving.
  await browserSwitch.check()
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await expect(review).toContainText('Added: Patchright browser access.')
  await expect(review.getByText('Power', { exact: true })).toBeVisible()
  profileState = { ...profileState, enabled: true, inUse: false }
  await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(review).toBeHidden()

  const updated = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)
  expect(updated.access.browser).toBe(true)

  // Once the active conversation releases the lease, the owner can delete the profile via confirmation modal.
  await page.reload()
  await openAgentSection(page, 'Elevated rights')
  const deleteButton = page.getByRole('button', { name: 'Delete profile', exact: true })
  await expect(deleteButton).toBeEnabled()
  await deleteButton.click()
  const confirm = page.getByRole('dialog', { name: 'Delete persistent browser profile?' })
  await expect(confirm).toContainText(agent.name)
  await confirm.getByRole('button', { name: 'Delete profile', exact: true }).click()
  await expect(confirm).toBeHidden()
  expect(deleteCalls).toBe(1)
  await expect(page.getByText('No saved profile yet.')).toBeVisible()
})

test('exclusive reservation is granted per node from the agent page once the agent may run there', async ({ page, workspace }, testInfo) => {
  test.setTimeout(90000)
  // The shared application retains data; this multi-viewport journey needs its own request budget.
  await workspace.restart()
  const gpu = await enroll(page, workspace, 'gpu-box')
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Release engineer', description: 'Publishes web and Android releases' })
  await signIn(page)
  await page.goto(workspacePath(`/agents/${agent.id}?section=nodes`))
  await expect(page.getByRole('heading', { name: 'Machines', level: 2 })).toBeVisible()
  const exclusive = page.getByRole('switch', { name: 'Can reserve gpu-box exclusively' })
  const run = page.getByRole('switch', { name: 'Can run its conversations on gpu-box' })
  await expect(exclusive).toBeDisabled()
  await expect(page.getByRole('listitem', { name: 'gpu-box' })).toContainText('Requires permission to run')
  await run.check()
  await expect(exclusive).toBeEnabled()
  await exclusive.check()
  // Turning execution off also removes the reservation.
  await run.uncheck()
  await expect(exclusive).not.toBeChecked()
  await run.check()
  await exclusive.check()
  // Beside the lists, the page is much narrower than the window: the names keep their room.
  const nodeName = page.getByRole('listitem', { name: 'gpu-box' }).getByText('gpu-box', { exact: true })
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [1440, 1280, 390, 320]) {
      await page.setViewportSize({ width, height: 900 })
      await expectSingleScroll(page)
      expect((await nodeName.boundingBox())!.width).toBeGreaterThan(120)
      await page.screenshot({ path: testInfo.outputPath(`agent-nodes-${colorScheme}-${width}.png`), fullPage: true, animations: 'disabled' })
    }
  }

  await page.setViewportSize({ width: 1440, height: 900 })
  await page.emulateMedia({ colorScheme: 'light' })
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await expect(review).toContainText('Added: exclusive reservation on gpu-box. This agent will be able to suspend other agents’ conversations on this machine.')
  await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(review).toHaveCount(0)
  const saved = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)
  expect(saved.exclusiveNodes).toEqual([gpu])
  expect(saved.access).not.toHaveProperty('exclusiveNodes')
  expect(saved.access.nodes).toContain(gpu)
  expect((await workspace.api('/api/nodes')).find((node: { id: string }) => node.id === gpu).exclusiveAgents).toEqual([agent.id])

  await openAgentSection(page, 'Elevated rights')
  await expect(page.getByRole('listitem').filter({ has: page.getByRole('heading', { name: 'Exclusive reservation' }) })).toContainText('gpu-box')
  // The node only shows who holds the grant.
  await page.goto(workspacePath('/nodes'))
  await page.getByRole('list', { name: 'Machines' }).getByRole('button', { name: /^gpu-box,/ }).click()
  const card = page.getByRole('dialog', { name: /^gpu-box/ })
  await card.getByRole('group', { name: 'Machine sections' }).getByRole('button', { name: 'Access', exact: true }).click()
  await expect(card.getByRole('region', { name: 'Agents on gpu-box' })).toContainText('Can reserve it exclusively')
  await expect(card.getByRole('region', { name: 'Agents on gpu-box' })).toContainText('Release engineer')
  await expect(card.getByRole('link', { name: 'Manage access from the agents ›' })).toBeVisible()
})

test('leaving with unsaved changes asks first, and a concurrent change is merged into the kept draft', async ({ page, workspace }) => {
  // Reloading re-reads the workspace: start with a fresh request budget, keeping the data.
  await workspace.restart()
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Docs writer' })
  await signIn(page)
  await page.goto(workspacePath(`/agents/${agent.id}?section=identity`))
  await page.getByLabel('Description', { exact: true }).fill('Keeps the documentation current')
  await expect(page.getByRole('region', { name: 'Unsaved changes' })).toContainText('1 change not saved')
  await openAllAgents(page)
  const guard = page.getByRole('dialog', { name: 'Discard unsaved changes?' })
  await guard.getByRole('button', { name: 'Keep editing' }).click()
  await expect(page.getByLabel('Description', { exact: true })).toHaveValue('Keeps the documentation current')

  // Someone else saves the agent meanwhile.
  await workspace.api(`/api/agents/${agent.id}`, 'PUT', { name: 'Documentation writer' })
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  await expect(bar.getByRole('alert')).toHaveText('This agent was changed elsewhere. Reload it before saving.')
  await expect(page.getByLabel('Description', { exact: true })).toHaveValue('Keeps the documentation current')
  // As on Android, reloading keeps the owner's edit on top of the newer agent.
  await bar.getByRole('button', { name: 'Reload', exact: true }).click()
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Documentation writer')
  await expect(page.getByLabel('Description', { exact: true })).toHaveValue('Keeps the documentation current')
  await expect(bar).toContainText('1 change not saved')
  await saveAgent(page)
  expect((await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)).toMatchObject({
    name: 'Documentation writer',
    description: 'Keeps the documentation current',
  })

  await page.getByLabel('Description', { exact: true }).fill('Something else')
  await openAllAgents(page)
  await guard.getByRole('button', { name: 'Discard changes' }).click()
  await expect(page).toHaveURL(/\/agents$/)
  expect((await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id).description).toBe('Keeps the documentation current')
})

test('recovering a created agent keeps its revision, so a concurrent change is a conflict to reload', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/agents/new'))
  await authenticateWorkspace(page)
  await page.getByLabel('Name', { exact: true }).fill('Recovered agent')
  let createdId = ''
  let creations = 0
  let rejectRefresh = false
  await page.route('**/api/agents', async (route) => {
    const request = route.request()
    if (request.method() === 'POST') {
      creations++
      const response = await route.fetch()
      createdId = (await response.json()).id
      rejectRefresh = true
      await route.fulfill({ response })
    }
    else if (request.method() === 'GET' && rejectRefresh) {
      await route.fulfill({ status: 400, json: { error: 'Resource list temporarily rejected' } })
    }
    else {
      await route.continue()
    }
  })
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
  await expect(bar.getByRole('alert')).toContainText('Agent saved, but the workspace could not be reloaded')
  rejectRefresh = false

  // Someone else changes the created agent before the retry.
  await workspace.api(`/api/agents/${createdId}`, 'PUT', { name: 'Recovered agent', description: 'Changed elsewhere' })
  await page.getByLabel('Name', { exact: true }).fill('Recovered agent edited')
  await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
  await expect(bar.getByRole('alert')).toHaveText('This agent was changed elsewhere. Reload it before saving.')
  expect((await workspace.api('/api/agents')).find((item: { id: string }) => item.id === createdId)).toMatchObject({
    name: 'Recovered agent',
    description: 'Changed elsewhere',
  })

  // Reloading keeps the owner's edits on the agent changed meanwhile, although the page is still /agents/new.
  await bar.getByRole('button', { name: 'Reload', exact: true }).click()
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Recovered agent edited')
  await expect(page.getByLabel('Description', { exact: true })).toHaveValue('Changed elsewhere')
  await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
  await expect(page).toHaveURL(new RegExp(`/agents/${createdId}$`))
  expect(creations).toBe(1)
  expect((await workspace.api('/api/agents')).filter((item: { name: string }) => item.name.startsWith('Recovered agent'))).toEqual([
    expect.objectContaining({ id: createdId, name: 'Recovered agent edited', description: 'Changed elsewhere' }),
  ])
})

test('tool choices stay visible and editable when every MCP connection is granted', async ({ page, workspace }) => {
  await withSettledRoutes(page, async () => {
    const mcp = await workspace.api('/api/mcps', 'POST', {
      name: 'Design tools',
      transport: 'http',
      url: 'http://127.0.0.1:9/mcp',
      allowPrivateNetwork: true,
    })
    const agent = await workspace.api('/api/agents', 'POST', { name: 'Limited MCP user', access: { mcps: null, mcpTools: { [mcp.id]: ['echo'] } } })
    await useRelayForHttpMocks(page)
    // The connection reports two discovered tools.
    await page.route('**/api/mcps', async (route) => {
      if (route.request().method() !== 'GET') {
        await route.continue()
        return
      }

      const response = await route.fetch()
      const list = (await response.json()).mcps.map((item: { id: string }) => item.id === mcp.id
        ? { ...item, tools: [{ name: 'echo', inputSchema: { type: 'object' } }, { name: 'search', inputSchema: { type: 'object' } }] }
        : item)
      await route.fulfill({ response, json: { mcps: list } })
    })
    await page.goto(workspacePath(`/agents/${agent.id}?section=mcps`))
    await authenticateWorkspace(page)
    const group = page.getByRole('group', { name: 'MCP connections access' })
    await expect(group.getByRole('button', { name: 'All, including future', exact: true })).toHaveAttribute('aria-pressed', 'true')
    const connection = page.getByRole('listitem', { name: 'Design tools' })
    await expect(connection).toContainText('Tools · 2 enabled on the connection · 1 chosen')
    const bar = page.getByRole('region', { name: 'Unsaved changes' })
    await expect(bar).toHaveCount(0)

    await connection.locator('summary').click()
    await expect(connection.getByLabel('echo', { exact: true })).toBeChecked()
    await connection.getByLabel('search', { exact: true }).check()
    await expect(bar).toContainText('1 change not saved')
    await saveAgent(page)
    const saved = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)
    expect(saved.access.mcps).toBeNull()
    expect(saved.access.mcpTools).toEqual({ [mcp.id]: ['echo', 'search'] })

    // Choosing starts with no connection selected, as for projects and skills and on Android;
    // switching back keeps the tool choices.
    await group.getByRole('button', { name: 'Choose', exact: true }).click()
    await expect(page.getByLabel('Design tools', { exact: true })).not.toBeChecked()
    await group.getByRole('button', { name: 'All, including future', exact: true }).click()
    await expect(connection).toContainText('2 chosen')
    await expect(bar).toHaveCount(0)
    // Leaving "All enabled tools" starts with no tool chosen.
    await connection.locator('details').evaluate((element) => {
      (element as HTMLDetailsElement).open = true
    })
    await connection.getByLabel('All enabled tools', { exact: true }).check()
    await expect(connection).toContainText('all enabled tools')
    await connection.getByLabel('All enabled tools', { exact: true }).uncheck()
    await expect(connection).toContainText('0 chosen')
    await expect(connection.getByLabel('echo', { exact: true })).not.toBeChecked()
    await expect(connection.getByLabel('search', { exact: true })).not.toBeChecked()
    await connection.getByLabel('echo', { exact: true }).check()
    await connection.getByLabel('search', { exact: true }).check()
    await expect(bar).toHaveCount(0)
    await page.getByRole('link', { name: 'Back to access', exact: true }).click()
    await expect(page.getByRole('main').locator('[data-agent-card="mcps"]')).toContainText('Tools limited on Design tools')

    // Unticking a connection keeps its tool choices until saving: ticking it again restores them.
    await openAgentSection(page, 'MCP & tools')
    await group.getByRole('button', { name: 'Choose', exact: true }).click()
    const restriction = page.getByText('2 enabled on the connection · 2 chosen').first()
    await page.getByLabel('Design tools', { exact: true }).check()
    await expect(restriction).toBeVisible()
    await page.getByLabel('Design tools', { exact: true }).uncheck()
    await page.getByLabel('Design tools', { exact: true }).check()
    await expect(restriction).toBeVisible()
    await page.getByLabel('Design tools', { exact: true }).uncheck()

    // Choosing no connection saves: tool choices of connections no longer granted are not sent.
    const saving = page.waitForRequest(request => request.method() === 'PUT' && new URL(request.url()).pathname.endsWith(`/agents/${agent.id}`))
    await bar.getByRole('button', { name: 'Save', exact: true }).click()
    expect((await saving).postDataJSON().settings.access).toMatchObject({ mcps: [], mcpTools: {} })
    await expect(bar).toHaveCount(0)
    expect((await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id).access).toMatchObject({ mcps: [], mcpTools: {} })
  })
})

async function mockHeldPluginGrants(page: Page, workspace: Workspace, agent: Pick<Agent, 'id' | 'revision'>, instanceIds: string[]) {
  const listedAgents = await workspace.api('/api/agents')
  await page.route(`**/api/agents/${agent.id}/plugin-grants`, async (route) => {
    const input = route.request().method() === 'PUT' ? route.request().postDataJSON() : { grants: instanceIds.map(instanceId => ({ instanceId, access: { type: 'full' } })), runCredentialInstances: [] }
    await route.fulfill({
      json: {
        agentId: agent.id,
        revision: agent.revision,
        grants: input.grants,
        runCredentialInstances: input.runCredentialInstances,
      },
    })
  })
  await page.route('**/api/agents', async (route) => {
    if (route.request().method() !== 'GET') {
      await route.continue()
      return
    }

    await route.fulfill({ json: { agents: listedAgents.map((item: { id: string }) => item.id === agent.id ? { ...item, plugins: instanceIds } : item) } })
  })
}

test('a held plugin grant whose package cannot give agents access is shown, counted and removable', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Ticket triager' })
  const queueId = '11111111-1111-4111-8111-111111111111'
  await mockHeldPluginGrants(page, workspace, agent, [queueId])
  await page.route('**/api/plugins', route => route.fulfill({
    json: {
      packages: [{
        id: 'tickets',
        builtin: false,
        status: 'needs_approval',
        active: null,
        manifest: {
          id: 'tickets',
          name: 'Tickets',
          version: '2.0.0',
          agentAccess: { description: 'Read tickets.' },
        },
        versions: [],
      }],
      capabilities: [],
      connections: [{
        id: queueId,
        pluginId: 'tickets',
        name: 'Support queue',
        enabled: true,
        settings: {},
        agentIds: [agent.id],
        userIds: [],
        people: [],
        accessMode: 'allowlist',
        agentId: '',
        projectId: null,
        maxMessagesPerHour: 0,
        status: { state: 'ready' },
        usage: { hour: 0 },
        requests: [],
        activity: [],
      }],
    },
  }))
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await authenticateWorkspace(page)
  const checks = page.getByRole('status').filter({ hasText: 'to check' })
  await expect(checks).toContainText('1 thing to check')
  await expect(checks).toContainText('Tickets “Support queue” is unavailable: its plugin needs review or no longer gives agents access.')

  await openAgentSection(page, 'Secrets & plugins')
  const unavailable = page.getByRole('region', { name: 'Unavailable plugin access' })
  await expect(unavailable).toContainText('Tickets · Support queue')
  await expect(unavailable.getByText('Unavailable', { exact: true })).toBeVisible()
  await expect(unavailable).toContainText('Its plugin needs review or no longer gives agents access.')
  await expect(page.getByRole('switch', { name: 'Access to Tickets Support queue' })).toHaveCount(0)
  await unavailable.getByRole('button', { name: 'Remove access to Tickets Support queue' }).click()
  await expect(unavailable).toHaveCount(0)

  const saving = page.waitForRequest(request => request.method() === 'PUT' && new URL(request.url()).pathname.endsWith(`/agents/${agent.id}/plugin-grants`))
  await saveAgent(page, true)
  expect((await saving).postDataJSON().grants).toEqual([])
})

test('when plugins cannot be loaded, plugin access is read-only and no grant looks deleted', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Catalog reader' })
  const heldInstances = ['22222222-2222-4222-8222-222222222222', '33333333-3333-4333-8333-333333333333']
  await mockHeldPluginGrants(page, workspace, agent, heldInstances)
  let catalogFails = true
  await page.route('**/api/plugins', route => catalogFails
    ? route.fulfill({ status: 500, json: { error: 'Plugin host unavailable' } })
    : route.fulfill({ json: { packages: [], capabilities: [], connections: [] } }))
  await page.goto(workspacePath(`/agents/${agent.id}?tab=access`))
  await authenticateWorkspace(page)
  await expect(page.getByRole('main').locator('[data-agent-card="plugins"]')).toContainText('Not loaded')
  await expect(page.getByText('to check')).toHaveCount(0)

  await openAgentSection(page, 'Secrets & plugins')
  const failure = page.getByRole('alert').filter({ hasText: 'Plugins could not be loaded' })
  await expect(failure).toContainText('Plugin host unavailable')
  await expect(page.getByRole('button', { name: 'Remove deleted plugin instances' })).toHaveCount(0)
  const held = failure.getByRole('list', { name: 'Held plugin access' })
  await expect(held.getByRole('listitem')).toHaveText(heldInstances.map(id => `Granted instance ${id.slice(0, 8)}…`))
  await expect(failure.getByRole('button', { name: /Remove/ })).toHaveCount(0)
  // Once loaded, both missing instances can be removed in a single action.
  catalogFails = false
  await failure.getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(failure).toHaveCount(0)
  await expect(page.getByText('2 granted instances were deleted.')).toBeVisible()
  const remove = page.getByRole('button', { name: 'Remove deleted plugin instances' })
  await remove.click()
  await expect(remove).toHaveCount(0)
})

test('when nodes cannot be loaded, the page stays usable and node access is read-only', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Machine reader', access: { nodes: null } })
  const gpu = await enroll(page, workspace, 'held-gpu')
  await workspace.api(`/api/agents/${agent.id}`, 'PUT', { name: 'Machine reader', exclusiveNodes: [gpu] })
  let nodesFail = true
  await page.route('**/api/nodes', route => nodesFail
    ? route.fulfill({ status: 500, json: { error: 'Node registry unavailable' } })
    : route.continue())
  await page.goto(workspacePath(`/agents/${agent.id}?tab=access`))
  await authenticateWorkspace(page)
  await expect(page.getByRole('main').locator('[data-agent-card="nodes"]')).toContainText('Not loaded')
  await expect(page.getByText('to check')).toHaveCount(0)

  // Other sections still save.
  await openAgentSection(page, 'Instructions')
  await page.getByLabel('Description', { exact: true }).fill('Reads the machine registry')
  await saveAgent(page)
  const saved = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)
  expect(saved.description).toBe('Reads the machine registry')
  // Nothing was restricted from an empty list.
  expect(saved.access.nodes).toBeNull()

  await openAgentSection(page, 'Machines')
  const failure = page.getByRole('alert').filter({ hasText: 'Machines could not be loaded, so this agent’s machine access cannot be shown or changed.' })
  await expect(failure).toContainText('Node registry unavailable')
  await expect(page.getByRole('switch', { name: 'All machines, including future' })).toHaveCount(0)
  // Held access stays listed, read-only.
  const held = failure.getByRole('list', { name: 'Held machine access' })
  await expect(held).toContainText('Can run on all machines, including future')
  await expect(held).toContainText(`Can reserve machine ${gpu.slice(0, 8)}… exclusively`)
  nodesFail = false
  await failure.getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(failure).toHaveCount(0)
  await expect(page.getByRole('switch', { name: 'All machines, including future' })).toBeChecked()
})

test('the execution backend chooses which nodes an agent can be granted', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const vm = await enroll(page, workspace, 'vm-box')
  const native = await enroll(page, workspace, 'native-box', 'native')
  const agent = await workspace.api('/api/agents', 'POST', { name: 'GPU renderer', access: { nodes: [vm] } })
  await page.goto(workspacePath(`/agents/${agent.id}?section=nodes`))
  await authenticateWorkspace(page)

  // Firecracker VM agents choose among VM nodes, the current runner included, or all of them.
  const nodes = page.getByRole('list', { name: 'Machines' })
  await expect(page.getByRole('switch', { name: 'All machines, including future' })).toBeVisible()
  await expect(nodes.getByRole('listitem', { name: 'vm-box' })).toBeVisible()
  // Unreported by this installation, the current runner is still offered, without a state.
  const runner = nodes.getByRole('listitem', { name: 'Current runner' })
  await expect(runner).toBeVisible()
  await expect(runner).not.toContainText('Online')
  await expect(page.getByRole('switch', { name: 'Can run its conversations on Current runner' })).not.toBeChecked()
  await expect(nodes.getByRole('listitem', { name: 'native-box' })).toHaveCount(0)

  // Native agents may grant all nodes; each host still controls trusted people.
  await page.getByRole('combobox', { name: 'Agent execution backend' }).click()
  await page.getByRole('option', { name: 'Native process · trusted people only', exact: true }).click()
  await expect(page.getByText('Native machines have weaker isolation than a VM.', { exact: true })).toBeVisible()
  await expectHelp(page, 'native machines', 'Uses the host GPU and OS tools with weaker isolation.')
  await expect(page.getByRole('switch', { name: 'All machines, including future' })).toBeVisible()
  await expect(nodes.getByRole('listitem', { name: 'vm-box' })).toHaveCount(0)
  await expect(nodes.getByRole('listitem', { name: 'Current runner' })).toHaveCount(0)
  const run = page.getByRole('switch', { name: 'Can run its conversations on native-box' })
  await expect(run).not.toBeChecked()
  const exclusive = page.getByRole('switch', { name: 'Can reserve native-box exclusively' })
  await expect(exclusive).toBeDisabled()
  await run.check()
  await expect(exclusive).toBeEnabled()
  await exclusive.check()

  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await expect(review).toContainText('Added: native execution. Uses the host GPU and OS tools with weaker isolation.')
  await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(review).toHaveCount(0)
  const saved = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)
  expect(saved.access).toMatchObject({ backend: 'native', nodes: [native] })
  expect(saved.exclusiveNodes).toEqual([native])
  await page.getByRole('switch', { name: 'All machines, including future' }).check()
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  await expect(review).toHaveCount(0)
  await expect.poll(async () => (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id).access.nodes).toBeNull()
  await page.getByRole('link', { name: 'Back to access', exact: true }).click()
  await expect(page.getByRole('main').locator('[data-agent-card="nodes"]')).toContainText('Native process')
})

test('a rejected first creation says the agent was not saved', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/agents/new'))
  await authenticateWorkspace(page)
  await page.getByLabel('Name', { exact: true }).fill('Rejected agent')
  let rejected = false
  await page.route('**/api/agents', async (route) => {
    if (route.request().method() === 'POST' && !rejected) {
      rejected = true
      await route.fulfill({ status: 400, json: { error: 'Creation temporarily refused.' } })
      return
    }

    await route.continue()
  })
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
  await expect(bar.getByRole('alert')).toContainText('Could not save the agent. Creation temporarily refused.')
  expect((await workspace.api('/api/agents')).filter((item: { name: string }) => item.name === 'Rejected agent')).toHaveLength(0)
  await bar.getByRole('button', { name: 'Create agent', exact: true }).click()
  await expect(page).toHaveURL(/\/agents\/[0-9a-f-]{36}$/)
  expect((await workspace.api('/api/agents')).filter((item: { name: string }) => item.name === 'Rejected agent')).toHaveLength(1)
})

test('reloading after a conflict keeps a node granted elsewhere and the owner\'s own additions', async ({ page, workspace }) => {
  // Reloading re-reads the workspace: start with a fresh request budget, keeping the data.
  await workspace.restart()
  await useRelayForHttpMocks(page)
  const first = await enroll(page, workspace, 'merge-a')
  const mine = await enroll(page, workspace, 'merge-b')
  const theirs = await enroll(page, workspace, 'merge-c')
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Merge runner', access: { nodes: [first] } })
  await page.goto(workspacePath(`/agents/${agent.id}?section=nodes`))
  await authenticateWorkspace(page)
  await page.getByRole('switch', { name: 'Can run its conversations on merge-b' }).check()

  // Meanwhile, another window grants merge-c, then merge-a is revoked.
  const current = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)
  await workspace.api(`/api/agents/${agent.id}`, 'PUT', { ...current, access: { ...current.access, nodes: [first, theirs] } })
  const revoked = await workspace.api(`/api/nodes/${first}/revoke`, 'POST', { discardWorkingFiles: true })
  expect(revoked.node.revoked).toBe(true)

  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  await bar.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(bar.getByRole('alert')).toHaveText('This agent was changed elsewhere. Reload it before saving.')
  await bar.getByRole('button', { name: 'Reload', exact: true }).click()
  await expect(page.getByRole('switch', { name: 'Can run its conversations on merge-c' })).toBeChecked()
  await expect(page.getByRole('switch', { name: 'Can run its conversations on merge-b' })).toBeChecked()
  // The revoked node is gone from the list, or shown as removable.
  const removed = page.getByRole('button', { name: 'Remove permission to run on a removed machine' })
  if (await removed.count())
    await removed.click()
  await bar.getByRole('button', { name: 'Save', exact: true }).click()
  const review = page.getByRole('dialog', { name: 'Review before saving' })
  if (await review.isVisible().catch(() => false))
    await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(bar).toHaveCount(0)
  const saved = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)
  expect([...saved.access.nodes].sort()).toEqual([mine, theirs].sort())
})

test('while the workspace lists cannot load, MCP access is read-only and not reported gone', async ({ page, workspace }) => {
  await workspace.restart()
  await useRelayForHttpMocks(page)
  const mcp = await workspace.api('/api/mcps', 'POST', {
    name: 'Offline tools',
    transport: 'http',
    url: 'http://127.0.0.1:9/mcp',
    allowPrivateNetwork: true,
  })
  const agent = await workspace.api('/api/agents', 'POST', { name: 'MCP reader offline', access: { mcps: [mcp.id], projects: [] } })
  let mcpsFail = true
  await page.route('**/api/mcps', route => mcpsFail && route.request().method() === 'GET'
    ? route.fulfill({ status: 500, json: { error: 'MCP registry unavailable' } })
    : route.continue())
  await page.goto(workspacePath(`/agents/${agent.id}?section=mcps`))
  await authenticateWorkspace(page)
  const failure = page.getByRole('alert').filter({ hasText: 'MCP connections could not be loaded, so this agent’s MCP connections cannot be shown or changed.' })
  await expect(failure).toContainText('1 selected')
  await expect(page.getByRole('group', { name: 'MCP connections access' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /Remove missing/ })).toHaveCount(0)
  await page.getByRole('link', { name: 'Back to access', exact: true }).click()
  await expect(page.getByRole('main').locator('[data-agent-card="mcps"]')).toContainText('Not loaded')
  await expect(page.getByText('to check')).toHaveCount(0)

  mcpsFail = false
  await openAgentSection(page, 'MCP & tools')
  await failure.getByRole('button', { name: 'Try again', exact: true }).click()
  await expect(failure).toHaveCount(0)
  await expect(page.getByRole('group', { name: 'MCP connections access' })).toBeVisible()
})

test('a missing agent preview keeps edits unsaved and reports the error', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const agent = await workspace.api('/api/agents', 'POST', { name: 'Required preview' })
  await page.route(`**/api/agents/${agent.id}/preview`, route => route.fulfill({ status: 404, json: { error: 'Preview unavailable' } }))
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await authenticateWorkspace(page)
  await openAgentSection(page, 'Instructions')
  await page.getByLabel('Description', { exact: true }).fill('Unsaved edits')
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  await bar.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Preview unavailable', { exact: true })).toBeVisible()
  await expect(bar).toBeVisible()
  const stored = (await workspace.api('/api/agents')).find((item: { id: string }) => item.id === agent.id)
  expect(stored.description).not.toBe('Unsaved edits')
})

const routeLifecycleTest = test.extend<{
  pendingResponse: { url: string, received: Promise<void>, release: () => void }
}>({
  // Playwright requires a destructuring pattern for fixture dependencies.
  // eslint-disable-next-line no-empty-pattern
  pendingResponse: async ({}, use) => {
    const received = Promise.withResolvers<void>()
    const release = Promise.withResolvers<void>()
    const server = createServer(async (request, response) => {
      if (request.url === '/pending') {
        received.resolve()
        await release.promise
        response.writeHead(200, { 'content-type': 'application/json' }).end('{}')
        return
      }

      response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Route lifecycle</title>')
    })
    try {
      server.listen(0, '127.0.0.1')
      await once(server, 'listening')
      await use({
        url: `http://127.0.0.1:${(server.address() as { port: number }).port}`,
        received: received.promise,
        release: () => release.resolve(),
      })
    }
    finally {
      release.resolve()
      server.closeAllConnections()
      if (server.listening)
        await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()))
    }
  },
})

for (const outcome of ['success', 'assertion failure']) {
  routeLifecycleTest(`HTTP mock scopes settle pending fetches before page teardown on ${outcome}`, async ({ page, pendingResponse }) => {
    const bodyFinished = Promise.withResolvers<void>()
    let fulfilled = false
    let scopeFinished = false
    let failure: unknown
    const expectedFailure = new Error('Controlled UI assertion failure')
    const scope = withSettledRoutes(page, async () => {
      await page.route('**/pending', async (route) => {
        const response = await route.fetch()
        await route.fulfill({ response })
        fulfilled = true
      })
      await page.goto(pendingResponse.url)
      await page.evaluate(() => {
        void fetch('/pending')
      })
      await pendingResponse.received
      bodyFinished.resolve()
      if (outcome === 'assertion failure')
        throw expectedFailure
    })
    const completion = scope.then(
      () => { scopeFinished = true },
      (error) => {
        scopeFinished = true
        failure = error
      },
    )
    try {
      await Promise.race([bodyFinished.promise, completion])
      await new Promise<void>(resolve => setImmediate(resolve))
      expect(scopeFinished).toBe(false)
      pendingResponse.release()
      await completion
      await page.close()
      expect(fulfilled).toBe(true)
      expect(failure).toBe(outcome === 'assertion failure' ? expectedFailure : undefined)
    }
    finally {
      pendingResponse.release()
      await completion
      if (!page.isClosed())
        await page.unrouteAll({ behavior: 'wait' })
    }
  })
}

const contextRouteTest = test.extend<{
  routeServer: {
    url: string
    received: Promise<void>
    finished: number
    release: () => void
  }
}>({
  // The context depends on baseURL, so the server checks completion after context teardown.
  baseURL: async ({ routeServer }, use) => use(routeServer.url),
  // eslint-disable-next-line no-empty-pattern
  routeServer: async ({}, use) => {
    const received = Promise.withResolvers<void>()
    const release = Promise.withResolvers<void>()
    let requests = 0
    const server = createServer(async (request, response) => {
      if (request.url?.startsWith('/pending/')) {
        if (++requests === 3)
          received.resolve()
        await release.promise
        response.writeHead(200, { 'content-type': 'application/json' }).end('{}')
        return
      }

      response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Shared route lifetime</title>')
    })
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    try {
      const routeServer = {
        url: `http://127.0.0.1:${(server.address() as { port: number }).port}`,
        received: received.promise,
        finished: 0,
        release: () => release.resolve(),
      }
      await use(routeServer)
      expect(routeServer.finished).toBe(3)
    }
    finally {
      release.resolve()
      server.closeAllConnections()
      await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()))
    }
  },
})

contextRouteTest('shared context owns pending routes on pages and the context', async ({ page, context, routeServer }) => {
  const other = await context.newPage()
  try {
    for (const [owner, pathname] of [[page, 'page'], [other, 'other-page'], [context, 'context']] as const) {
      await owner.route(`**/pending/${pathname}`, async (route) => {
        const response = await route.fetch()
        await route.fulfill({ response, json: await response.json() })
        routeServer.finished++
      })
    }

    await Promise.all([page.goto(routeServer.url), other.goto(routeServer.url)])
    await page.evaluate(() => {
      void fetch('/pending/page')
      void fetch('/pending/context')
    })
    await other.evaluate(() => {
      void fetch('/pending/other-page')
    })
    await routeServer.received
    expect(routeServer.finished).toBe(0)
  }
  finally {
    // Complete after the body returns, including assertion failures, so fixture
    // teardown owns the active routes without leaving an intentional gate held.
    setTimeout(routeServer.release, 25)
  }
})

isolatedWorkspaceTest('existing agents default to autonomous follow-ups and retain each choice', async ({ page, workspace }, info) => {
  const agent = workspace.service.agent({ name: 'Checkout monitor' })
  await page.goto(workspacePath(`/agents/${agent.id}`))
  await authenticateWorkspace(page)
  await openAgentSection(page, 'Limits')
  const group = page.getByRole('radiogroup', { name: 'Conversation follow-ups' })
  await expect(group.getByRole('radio', { name: 'Autonomous' })).toBeChecked()
  await group.evaluate(element => element.scrollIntoView({ block: 'center' }))
  await page.locator('section[aria-labelledby="followup-setting"]').screenshot({ path: info.outputPath('mode.png'), animations: 'disabled' })
  for (const [label, mode] of [['Ask first', 'ask'], ['Disabled', 'disabled'], ['Autonomous', 'autonomous']]) {
    const option = group.getByRole('radio', { name: label })
    await option.check()
    await saveAgent(page)
    await page.reload()
    await openAgentSection(page, 'Limits')
    await expect(option).toBeChecked()
    const saved = (await workspace.api('/api/agents')).find((entry: { id: string }) => entry.id === agent.id)
    expect(saved.followupMode).toBe(mode)
  }
})
