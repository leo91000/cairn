import type { Locator } from '@playwright/test'
import type { Workspace } from './fixtures'
import {
  createAgent,
  expect,
  expectSingleScroll,
  expectUncovered,
  grantFullAccess,
  isolatedWorkspaceTest,
  openAgentSection,
  signIn,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import {
  expectNewConversationFocusHandoff,
  openAllAgents,
  openSettings,
} from './navigation'

const read = (workspace: Workspace, provider = 'codex', agentId: string | null = null) => workspace.api('/api/settings/coding-agents/read', 'POST', { provider, agentId })
test.beforeEach(async ({ page }) => {
  await page.goto(workspacePath('/'))
  await signIn(page)
  await page.waitForURL(url => url.pathname === workspacePath('/'))
})

test('New conversation returns focus to an unsaved coding-agent field or opens the composer', async ({ page }) => {
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  await context.fill('124000')
  await expectNewConversationFocusHandoff(page, context)
})

test('configuration labels and inputs fit beside the sidebar at 641 px', async ({ page }) => {
  await page.setViewportSize({ width: 641, height: 844 })
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const effort = page.getByLabel('Reasoning effort', { exact: true })
  await effort.scrollIntoViewIfNeeded()

  const placement = await effort.evaluate((input) => {
    const label = (input as HTMLSelectElement).labels![0]!
    const text = label.parentElement!.getBoundingClientRect()
    const field = input.getBoundingClientRect()
    const pane = input.closest('main')!
    return {
      labelWidth: text.width,
      stacked: text.bottom <= field.top,
      overflow: Math.max(pane.scrollWidth - pane.clientWidth, document.documentElement.scrollWidth - innerWidth),
    }
  })
  expect(placement.labelWidth).toBeGreaterThan(0)
  expect(placement.stacked).toBe(true)
  expect(placement.overflow).toBeLessThanOrEqual(1)
})

test('a height-only resize keeps the focused coding-agent field above the save actions', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 920 })
  await openSettings(page, 'Installation')
  await page.getByRole('link', { name: 'Codex config.toml', exact: true }).click()
  const context = page.getByLabel('Context window', { exact: true })
  const saveBar = page.getByRole('group', { name: 'Configuration actions', exact: true })
  await expect(context).toBeVisible()
  await page.evaluate(() => document.fonts.ready)
  // The page slides into place: measured on its way, the field would still move.
  await context.evaluate(field => Promise.all([...field.closest('.page')!.children].flatMap(child => child.getAnimations()).map(animation => animation.finished)))
  await context.focus()
  await context.evaluate((field) => {
    const scroller = field.closest('.page')!
    scroller.scrollTop += field.getBoundingClientRect().top - 370
  })
  await expect(context).toBeFocused()
  expect(Math.abs((await context.boundingBox())!.y - 370)).toBeLessThan(2)
  await expectUncovered(context)

  await page.setViewportSize({ width: 1024, height: 460 })
  await expect(context).toBeFocused()
  await expectUncovered(context)
  await expect.poll(async () => {
    const field = await context.boundingBox()
    const bar = await saveBar.boundingBox()
    return field && bar ? field.y + field.height - bar.y : Infinity
  }).toBeLessThanOrEqual(1)
})

test('pressing the exposed edge of Use engine default resets the configured field', async ({ page, workspace }) => {
  await save(workspace, 'model_context_window = 200000\n')
  await page.setViewportSize({ width: 1024, height: 500 })
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  const reset = page.getByRole('button', { name: 'Use engine default', exact: true })
  await expect(context).toHaveValue('200000')
  await expect(reset).toBeEnabled()
  await page.evaluate(() => document.fonts.ready)
  await expect(page.locator('#coding-configuration-actions').getByRole('group', { name: 'Configuration actions' })).toBeVisible()

  const point = await reset.evaluate((button) => {
    const scroller = button.closest('.page')!
    const edge = Math.min(scroller.getBoundingClientRect().bottom, document.querySelector('#coding-configuration-actions')!.getBoundingClientRect().top)
    scroller.scrollTop += button.getBoundingClientRect().top - edge + 5
    const bounds = button.getBoundingClientRect()
    return { x: bounds.left + bounds.width / 2, y: edge - 2 }
  })
  const hitsReset = () => reset.evaluate((button, { x, y }) => button.contains(document.elementFromPoint(x, y)), point)
  expect(await hitsReset()).toBe(true)
  await page.mouse.move(point.x, point.y)
  await page.mouse.down()
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve(null))))
  expect(await hitsReset()).toBe(true)
  await page.mouse.up()

  await expect(context).toHaveValue('')
  await expect(reset).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
})

test('the palette shortcut leaves an open discard prompt and its editor focus intact', async ({ page }) => {
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  await context.fill('124000')
  await context.press('Control+k')
  const palette = page.getByRole('dialog', { name: 'Search and commands' })
  await palette.getByRole('combobox', { name: 'Search', exact: true }).fill('rules')
  await expect(palette.getByRole('option', { selected: true })).toContainText('Go to Rules')
  await page.keyboard.press('Enter')

  const discard = page.getByRole('dialog', { name: 'Discard configuration changes?' })
  await expect(discard).toBeVisible()
  await page.keyboard.press('Control+k')
  await expect(palette).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(palette).toHaveCount(0)
  await expect(discard).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(discard).toHaveCount(0)
  await expect(context).toHaveValue('124000')
  await expect(context).toBeFocused()
})

test('new agents inherit installation preferences saved after the catalog was loaded', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await save(workspace, '{}', 'opencode')
  await workspace.api('/api/accounts', 'POST', {
    provider: 'opencode',
    name: 'Configuration catalog',
    modelProvider: 'opencode',
    apiKey: 'synthetic-browser-zen-key',
  })
  const existing = await workspace.api('/api/agents', 'POST', {
    name: 'Catalog primer',
    provider: 'opencode',
    model: 'opencode/ling-3.1-flash-free',
    reasoning: '',
  })
  await page.goto(workspacePath(`/agents/${existing.id}?section=model`))
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await picker.click()
  await expect(page.getByRole('dialog', { name: 'Agent & model' }).getByRole('radio', { name: 'Ling 3.1 Flash Free', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await openAllAgents(page)
  await openSettings(page, 'Installation')
  await page.getByRole('link', { name: 'OpenCode opencode.jsonc', exact: true }).click()
  await page.getByLabel('Model', { exact: true }).fill('opencode/configured-selection')
  await page.getByRole('button', { name: 'Save configuration', exact: true }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await page.getByRole('link', { name: 'Back to installation settings', exact: true }).click()
  await openSettings(page, 'Agents')
  await page.getByRole('link', { name: 'New agent', exact: true }).click()
  await page.getByLabel('Name', { exact: true }).fill('Inherited catalog selection')
  await grantFullAccess(page)
  await openAgentSection(page, 'Model')
  await picker.click()
  await page.getByRole('dialog', { name: 'Agent & model' }).getByRole('radio', { name: 'OpenCode', exact: true }).click()
  await page.keyboard.press('Escape')
  await expect(picker).toHaveAccessibleName(/opencode\/configured-selection/)
  await createAgent(page)
  const created = (await workspace.api('/api/agents')).find((agent: { name: string }) => agent.name === 'Inherited catalog selection')
  expect(created.model).toBe('')
  expect(created.codingAgentDefaults.opencode.model).toBe('opencode/configured-selection')
})

async function save(workspace: Workspace, document: string, provider = 'codex', agentId: string | null = null) {
  const current = await read(workspace, provider, agentId)
  return workspace.api('/api/settings/coding-agents', 'PUT', {
    provider,
    agentId,
    document,
    revision: current.revision,
    changes: [],
    reset: false,
  })
}

test('new agent reasoning inherits the installation without an implicit personalization', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await save(workspace, 'model = "fixture-deep"\nmodel_reasoning_effort = "ultra"\n')
  await page.goto(workspacePath('/agents'))
  await page.getByRole('link', { name: 'New agent', exact: true }).click()
  await page.getByLabel('Name', { exact: true }).fill('Inherited reasoning')
  await grantFullAccess(page)
  await openAgentSection(page, 'Model')
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await expect(picker).toHaveAccessibleName(/Ultra reasoning/)
  await picker.click()
  await page.getByRole('dialog', { name: 'Agent & model' }).getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await page.keyboard.press('Escape')
  await expect(picker).toHaveAccessibleName(/Ultra reasoning/)
  const id = await createAgent(page)
  const created = (await workspace.api('/api/agents')).find((agent: { id: string }) => agent.id === id)
  expect(created.reasoning).toBe('')
  expect(created.codingAgentDefaults.codex.reasoning).toBe('ultra')
  const chat = await workspace.api('/api/chats', 'POST', { agentId: id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'Use the inherited effort' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.snapshot.agent.reasoning).toBe('ultra')
})

test('native form and text share comments and advanced options across save and reload', async ({ page, workspace }) => {
  const viewport = page.viewportSize()
  await save(workspace, '# Context preference\nmodel_context_window = 200000 # keep this note\nproject_doc_max_bytes = 32768\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  await expect(page.getByRole('heading', { name: 'Codex configuration', exact: true })).toBeVisible()
  const context = page.getByLabel('Context window', { exact: true })
  await expect(context).toHaveValue('200000')
  await context.fill('1000000')
  await expectUncovered(context)
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  await test.info().attach('native-form', { body: await page.screenshot({ fullPage: true }), contentType: 'image/png' })
  await page.setViewportSize({ width: 360, height: 640 })
  await page.keyboard.press('Tab')
  await context.fill('1000000')
  await expectUncovered(context)
  // Reproduce the mobile field position that was covered before the save row.
  await context.evaluate((field) => {
    const scroller = field.closest('.page')!
    scroller.scrollTop += field.getBoundingClientRect().bottom - scroller.getBoundingClientRect().bottom + 1
  })
  await expect(context).toBeFocused()
  await expectUncovered(context)
  if (viewport)
    await page.setViewportSize(viewport)
  await page.getByRole('button', { name: 'config.toml', exact: true }).click()
  const raw = page.getByRole('textbox', { name: 'Native configuration', exact: true })
  await expect(raw).toHaveValue(/model_context_window = 1000000/)
  await expect(raw).toHaveValue(/# Context preference/)
  await expect(raw).toHaveValue(/# keep this note/)
  await expect(raw).toHaveValue(/project_doc_max_bytes = 32768/)
  await page.getByRole('button', { name: 'Save configuration', exact: true }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await page.reload()
  await page.getByRole('button', { name: 'config.toml', exact: true }).click()
  await expect(raw).toHaveValue(/model_context_window = 1000000/)
  await expect(raw).toHaveValue(/# keep this note/)
  await expectUncovered(page.getByRole('button', { name: 'Save configuration', exact: true }))
  await expectSingleScroll(page)
  await test.info().attach('native-editor', { body: await page.screenshot({ fullPage: true }), contentType: 'image/png' })
})

test('discarding or saving from the keyboard leaves it on the actions', async ({ page, workspace }) => {
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  const actions = page.getByRole('group', { name: 'Configuration actions', exact: true })
  await context.fill('300000')
  await expect(actions).toContainText('Unsaved changes')
  // Even before the change just typed has been checked.
  await actions.getByRole('button', { name: 'Discard', exact: true }).press('Enter')
  await expect(context).toHaveValue('200000')
  await expect(actions).toBeFocused()
  await expect(actions).toContainText('All changes saved')
  await context.fill('400000')
  const saving = actions.getByRole('button', { name: 'Save configuration', exact: true })
  await expect(saving).toBeEnabled()
  await saving.press('Enter')
  await expect(actions).toContainText('All changes saved')
  await expect(actions).toBeFocused()
  await page.reload()
  await expect(context).toHaveValue('400000')
})

test('a configuration changed elsewhere is not a value to fix', async ({ page, workspace }) => {
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  const actions = page.getByRole('group', { name: 'Configuration actions', exact: true })
  await expect(context).toHaveValue('200000')
  await save(workspace, 'model_context_window = 250000\n')
  await context.fill('300000')
  await expect(page.getByRole('alert')).toContainText('changed')
  await expect(actions.getByText('Unsaved changes', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Check again', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Reload latest configuration', exact: true }).press('Enter')
  await expect(context).toHaveValue('250000')
  await expect(page.getByRole('alert')).toHaveCount(0)
  await expect(actions).toContainText('All changes saved')
  await expect(actions).toBeFocused()
})

test('a reset that could not be checked is checked again as a reset', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await save(workspace, 'model_context_window = 200000\nproject_doc_max_bytes = 32768\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  await expect(context).toHaveValue('200000')
  await page.route('**/api/settings/coding-agents/preview', route => route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } }))
  await page.getByRole('button', { name: 'Restore engine defaults', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('The disk is asleep.')
  await page.getByRole('button', { name: 'config.toml', exact: true }).click()
  await expect(page.getByText('The document has not been checked yet.', { exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Settings', exact: true }).click()
  await page.unroute('**/api/settings/coding-agents/preview')
  const checked = page.waitForRequest('**/api/settings/coding-agents/preview')
  await page.getByRole('button', { name: 'Check again', exact: true }).click()
  expect((await checked).postDataJSON().reset).toBe(true)
  await expect(page.getByRole('alert')).toHaveCount(0)
  await expect(context).toHaveValue('')
})

test('a check that could not run does not ask to fix the value', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  const actions = page.getByRole('group', { name: 'Configuration actions', exact: true })
  await expect(context).toHaveValue('200000')
  await page.route('**/api/settings/coding-agents/preview', route => route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } }))
  await context.fill('300000')
  await expect(page.getByRole('alert')).toContainText('The disk is asleep.')
  await expect(actions.getByText('Unsaved changes', { exact: true })).toBeVisible()
  // A connection that drops says nothing itself; what it kept from being checked is not saved as if it had been.
  await page.unroute('**/api/settings/coding-agents/preview')
  await page.route('**/api/settings/coding-agents/preview', route => route.abort('connectionfailed'))
  await context.fill('310000')
  await expect(page.getByRole('alert')).not.toContainText('The disk is asleep.')
  await expect(page.getByRole('alert')).toContainText(/\w/)
  await expect(actions.getByRole('button', { name: 'Save configuration', exact: true })).toBeDisabled()
  await page.unroute('**/api/settings/coding-agents/preview')
  await page.getByRole('button', { name: 'Check again', exact: true }).press('Enter')
  await expect(page.getByRole('alert')).toHaveCount(0)
  await expect(actions).toBeFocused()
  await expect(actions).not.toHaveCSS('outline-style', 'none')
  await expect(actions.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  await context.fill('0')
  await expect(actions.getByText('Unsaved changes, to fix first', { exact: true })).toBeVisible()
})

test('a change whose discard fails is checked again and saved whole', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  await expect(context).toHaveValue('200000')
  let failing = true
  await page.route('**/api/settings/coding-agents/read', route => failing ? route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } }) : route.continue())
  const checked = page.waitForRequest('**/api/settings/coding-agents/preview')
  await context.fill('300000')
  const actions = page.getByRole('group', { name: 'Configuration actions', exact: true })
  await actions.getByRole('button', { name: 'Discard', exact: true }).press('Enter')
  await expect(page.getByRole('alert')).toContainText('The disk is asleep.')
  expect((await checked).postDataJSON().changes).toEqual([{ path: '/model_context_window', value: '300000' }])
  await expect(context).toHaveValue('300000')
  const saving = actions.getByRole('button', { name: 'Save configuration', exact: true })
  await expect(saving).toBeEnabled()
  await saving.click()
  await expect(actions).toContainText('All changes saved')
  failing = false
  await page.reload()
  await expect(context).toHaveValue('300000')
})

test('a choice that could not be checked stays the one shown', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const detail = page.getByLabel('Response detail', { exact: true })
  await expect(detail).toHaveValue('')
  await page.route('**/api/settings/coding-agents/preview', route => route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } }))
  await detail.selectOption('high')
  await expect(page.getByRole('alert')).toContainText('The disk is asleep.')
  await expect(detail).toHaveValue('high')
  await page.unroute('**/api/settings/coding-agents/preview')
  await page.getByRole('button', { name: 'Check again', exact: true }).click()
  await expect(page.getByRole('alert')).toHaveCount(0)
  await expect(detail).toHaveValue('high')
})

test('the save shortcut waits for a discard to finish', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  await expect(context).toHaveValue('200000')
  await context.fill('300000')
  const actions = page.getByRole('group', { name: 'Configuration actions', exact: true })
  await expect(actions.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  const answer = Promise.withResolvers<void>()
  let saves = 0
  await page.route('**/api/settings/coding-agents/read', async (route) => {
    await answer.promise
    await route.continue()
  })
  await page.route('**/api/settings/coding-agents', (route) => {
    if (route.request().method() === 'PUT')
      saves++
    return route.continue()
  })
  try {
    const reading = page.waitForRequest('**/api/settings/coding-agents/read')
    await actions.getByRole('button', { name: 'Discard', exact: true }).click()
    await reading
    await page.keyboard.press('ControlOrMeta+s')
  }
  finally {
    answer.resolve()
  }

  await expect(context).toHaveValue('200000')
  await expect(actions).toContainText('All changes saved')
  expect(saves).toBe(0)
})

test('a reset whose discard fails stays a reset', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  await expect(context).toHaveValue('200000')
  await page.route('**/api/settings/coding-agents/read', route => route.fulfill({ status: 503, json: { error: 'The disk is asleep.' } }))
  const answer = Promise.withResolvers<void>()
  const resets: boolean[] = []
  await page.route('**/api/settings/coding-agents/preview', async (route) => {
    resets.push(route.request().postDataJSON().reset)
    if (resets.length === 1)
      await answer.promise
    await route.continue()
  })
  const actions = page.getByRole('group', { name: 'Configuration actions', exact: true })
  try {
    await page.getByRole('button', { name: 'Restore engine defaults', exact: true }).click()
    await actions.getByRole('button', { name: 'Discard', exact: true }).click()
    await expect(page.getByRole('alert')).toContainText('The disk is asleep.')
    await expect(context).toHaveValue('')
    expect(resets).toEqual([true, true])
  }
  finally {
    answer.resolve()
  }

  await expect(actions.getByText('Unsaved changes', { exact: true })).toBeVisible()
})

test('agent customizations reset to live installation values without pinning unrelated settings', async ({ page, workspace }) => {
  await save(workspace, 'model_context_window = 200000\nmodel_auto_compact_token_limit = 180000\n')
  const agent = await workspace.api('/api/agents', 'POST', {
    name: 'Configuration inheritance',
    provider: 'codex',
    model: '',
    reasoning: '',
  })
  await page.goto(workspacePath(`/agents/${agent.id}/configuration/codex`))
  const context = page.getByLabel('Context window', { exact: true })
  await expect(context).toHaveValue('200000')
  await context.fill('1000000')
  await page.getByRole('button', { name: 'Save configuration', exact: true }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await save(workspace, 'model_context_window = 1000000\nmodel_auto_compact_token_limit = 350000\n')
  await page.reload()
  await expect(context).toHaveValue('1000000')
  await expect(page.getByLabel('Automatic compaction threshold', { exact: true })).toHaveValue('350000')
  await page.getByRole('button', { name: 'Use installation value', exact: true }).click()
  await expect(context).toHaveValue('1000000')
  await page.getByRole('button', { name: 'Save configuration', exact: true }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await save(workspace, 'model_context_window = 500000\n')
  await page.reload()
  await expect(context).toHaveValue('500000')
})

test('invalid fields remain editable and unsaved text survives a cancelled navigation', async ({ page, workspace }) => {
  await save(workspace, '')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  await context.fill('0')
  await expect(page.getByRole('alert')).toContainText('positive whole number')
  await expect(context).toBeEnabled()
  await context.fill('1000000')
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  await page.getByRole('link', { name: 'Back to installation settings', exact: true }).click()
  await page.getByRole('button', { name: 'Keep editing', exact: true }).click()
  await expect(context).toHaveValue('1000000')
  await page.getByRole('button', { name: 'config.toml', exact: true }).click()
  const raw = page.getByRole('textbox', { name: 'Native configuration', exact: true })
  await raw.fill('model_context_window = [')
  await expect(page.getByRole('alert')).toContainText('Invalid TOML')
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeDisabled()
  await raw.fill('model_context_window = 900000\n')
  await page.getByRole('button', { name: 'Save configuration', exact: true }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
})

test('a validation message keeps the focused setting reachable', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await save(workspace, 'model_context_window = 200000\ntool_output_token_limit = 4000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  await page.getByLabel('Context window', { exact: true }).fill('1000000')
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  const field = page.getByLabel('Tool output limit', { exact: true })
  await expect(field).toHaveValue('4000')
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  await field.focus()
  await field.evaluate((element) => {
    const scrollport = element.closest('.page')!
    const bottom = scrollport.getBoundingClientRect().top + scrollport.clientTop + scrollport.clientHeight
    scrollport.scrollTop += element.getBoundingClientRect().bottom - bottom + 8
  })
  await expectUncovered(field)

  await field.press('ControlOrMeta+a')
  await field.press('0')
  await expect(page.getByRole('alert')).toContainText('Tool output limit: enter a positive whole number.')
  await expect(field).toBeFocused()
  await expectUncovered(field)
})

test('resizing preserves reading in a partially visible wrapped setting', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  const instructions = Array.from({ length: 50 }, (_, index) => `Line ${index + 1} of developer instructions`).join('\n')
  await save(workspace, `developer_instructions = """\n${instructions}\n"""\n`)
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const field = page.locator('textarea[id$="/developer_instructions"]')
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  await field.focus()
  await field.evaluate((element: HTMLTextAreaElement) => {
    element.setSelectionRange(0, 0)
    element.scrollTop = Number.parseFloat(getComputedStyle(element).lineHeight) * 10
    const scrollport = element.closest('.page')!
    const bottom = scrollport.getBoundingClientRect().top + scrollport.clientTop + scrollport.clientHeight
    scrollport.scrollTop += element.getBoundingClientRect().top - bottom + 78
  })
  const settleLayout = () => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  const readingPosition = () => field.evaluate((element: HTMLTextAreaElement) => ({
    outer: element.closest('.page')!.scrollTop,
    inner: element.scrollTop,
    caret: element.selectionStart,
  }))
  await settleLayout()
  const before = await readingPosition()
  expect(before.inner).toBeGreaterThan(0)

  await page.setViewportSize({ width: 360, height: 615 })
  await settleLayout()
  await expect(field).toBeFocused()
  expect(await readingPosition()).toEqual(before)
})

test('reset all replaces invalid form drafts and can save the engine defaults', async ({ page, workspace }) => {
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const context = page.getByLabel('Context window', { exact: true })
  const compaction = page.getByLabel('Automatic compaction threshold', { exact: true })
  await compaction.fill('800000')
  await context.fill('0')
  await expect(page.getByRole('alert')).toContainText('positive whole number')
  await page.getByRole('button', { name: 'Restore engine defaults', exact: true }).click()
  await expect(context).toHaveValue('')
  await expect(compaction).toHaveValue('')
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  await page.getByRole('button', { name: 'Save configuration', exact: true }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await expect.poll(async () => (await read(workspace)).document.trim()).toBe('')
})

isolatedWorkspaceTest('Claude and OpenCode use their native JSON editors and reject unsupported options', async ({ page, workspace }) => {
  await save(workspace, '{"language":"French","spinnerTipsEnabled":false}\n', 'claude')
  await page.goto(workspacePath('/settings/coding-agents/claude'))
  await expect(page.getByLabel('Response language', { exact: true })).toHaveValue('French')
  await page.getByLabel('Response language', { exact: true }).fill('English')
  await page.getByRole('button', { name: 'Save configuration', exact: true }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await save(workspace, '{\n // Workspace preference\n "snapshot": false,\n "formatter": {},\n}\n', 'opencode')
  await page.goto(workspacePath('/settings/coding-agents/opencode'))
  await page.getByRole('button', { name: 'opencode.jsonc', exact: true }).click()
  const raw = page.getByRole('textbox', { name: 'Native configuration', exact: true })
  await expect(raw).toHaveValue(/Workspace preference/)
  await raw.fill('{"compaction":{"auto":true}}')
  await page.getByRole('button', { name: 'Save configuration', exact: true }).click()
  await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
  await raw.fill('{"compaction":{"background":true}}')
  await expect(page.getByRole('alert')).toContainText('not supported')
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeDisabled()
})

isolatedWorkspaceTest('an existing conversation displays and launches the changed defaults on its next message', async ({ page, workspace }) => {
  const main = (await workspace.api('/api/agents')).find((agent: { name: string }) => agent.name === 'Main agent')
  const agent = await workspace.api('/api/agents', 'POST', {
    name: 'Live native defaults',
    model: '',
    reasoning: '',
    access: main.access,
  })
  await save(workspace, 'model = "fixture-fast"\nmodel_context_window = 200000\n')
  const chat = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: crypto.randomUUID(), text: 'First native preferences' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
  await save(workspace, 'model = "fixture-deep"\nmodel_context_window = 1000000\n')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.focus()
  await expect(page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })).toHaveAccessibleName(/Deep thinker/)
  await composer.fill('Use the updated preferences')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(async () => {
    const current = await workspace.api(`/api/chats/${chat.id}`)
    return { model: current.execution?.snapshot.agent.model, document: current.execution?.snapshot.nativeConfiguration?.document }
  }).toEqual({ model: 'fixture-deep', document: expect.stringContaining('model_context_window = 1000000') })
})

test('the same focused save action stays reachable when a short window puts it in the form scroll', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const field = page.getByLabel('Context window', { exact: true })
  await field.fill('1000000')
  const mainContent = page.getByRole('main')
  await expect(mainContent).toHaveCount(1)
  const button = mainContent.getByRole('button', { name: 'Save configuration', exact: true })
  await expect(button).toBeEnabled()
  await button.focus()
  await expect(button).toBeFocused()
  expect(await button.evaluate(element => element.closest('.page') === null)).toBe(true)
  const editor = mainContent.locator('.page')
  const readingPosition = await editor.evaluate((element) => {
    element.scrollTop = 500
    return element.scrollTop
  })
  expect(readingPosition).toBeGreaterThan(0)
  await page.setViewportSize({ width: 360, height: 100 })
  await expect.poll(() => button.evaluate(element => element.closest('.page') !== null)).toBe(true)
  await expect(button).toBeFocused()
  await expectUncovered(button)
  await page.setViewportSize({ width: 360, height: 640 })
  await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)
  await expect(button).toBeFocused()
  await expectUncovered(button)
  await expect.poll(() => editor.evaluate(element => element.scrollTop)).toBe(readingPosition)

  await page.setViewportSize({ width: 360, height: 100 })
  await expect.poll(() => button.evaluate(element => element.closest('.page') !== null)).toBe(true)
  await expect(button).toBeFocused()
  await expectUncovered(button)
  const laterPosition = await editor.evaluate((element) => {
    element.scrollTop = 800
    return element.scrollTop
  })
  expect(laterPosition).toBeGreaterThan(readingPosition)
  await page.setViewportSize({ width: 360, height: 640 })
  await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)
  await expect(button).toBeFocused()
  await expect.poll(() => editor.evaluate(element => element.scrollTop)).toBe(laterPosition)

  await page.setViewportSize({ width: 360, height: 100 })
  await expect.poll(() => button.evaluate(element => element.closest('.page') !== null)).toBe(true)
  await expectUncovered(button)
  const extraScroll = await editor.evaluate(async (element) => {
    const remaining = element.scrollHeight - element.clientHeight - element.scrollTop
    if (remaining < 1)
      return 0
    const scrolled = new Promise<void>((resolve) => {
      element.addEventListener('scroll', () => resolve(), { once: true })
    })
    element.scrollTop = element.scrollHeight
    await scrolled
    return remaining
  })
  expect(extraScroll).toBeGreaterThan(0)
  await page.setViewportSize({ width: 360, height: 640 })
  await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)
  await expect(button).toBeFocused()
  await expect.poll(() => editor.evaluate(element => element.scrollHeight - element.clientHeight - element.scrollTop)).toBeLessThan(1)

  const actions = [button, mainContent.getByRole('button', { name: 'Discard', exact: true })]
  for (const width of [240, 200]) {
    await page.setViewportSize({ width, height: 640 })
    for (const action of actions) {
      await expect.poll(() => action.evaluate((element) => {
        const { left, right } = element.getBoundingClientRect()
        return left >= 0 && right <= document.documentElement.clientWidth
      })).toBe(true)
      await expectUncovered(action)
    }
  }

  // Wider, the actions take fewer lines and leave the form its room until the window is shorter.
  for (const [width, height] of [[320, 180], [200, 192]] as const) {
    await button.focus()
    await page.setViewportSize({ width, height })
    await expect.poll(() => button.evaluate(element => element.closest('.page') !== null)).toBe(true)
    await expect(button).toBeFocused()
    await expectUncovered(button)

    await field.focus()
    await field.scrollIntoViewIfNeeded()
    await expect.poll(() => field.evaluate((element) => {
      const scroller = element.closest('.page')!.getBoundingClientRect()
      const bounds = element.getBoundingClientRect()
      return bounds.top >= scroller.top && bounds.bottom <= scroller.bottom
    })).toBe(true)
    await expectUncovered(field)

    await button.focus()
    await page.setViewportSize({ width, height: 640 })
    await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)
    await expect(button).toBeFocused()
  }
})

for (const [width, scrollFirst] of [[360, false], [200, false], [360, true], [200, true]] as const) {
  const action = scrollFirst ? 'scrolling then switching' : 'switching'
  test(`${action} between compact save actions preserves the editor position at ${width}px`, async ({ page, workspace }) => {
    await page.setViewportSize({ width, height: 640 })
    await save(workspace, 'model_context_window = 200000\n')
    await page.goto(workspacePath('/settings/coding-agents/codex'))
    await page.getByLabel('Context window', { exact: true }).fill('1000000')
    const editor = page.getByRole('main').locator('.page')
    const saveButton = page.getByRole('button', { name: 'Save configuration', exact: true })
    const discard = page.getByRole('button', { name: 'Discard', exact: true })
    await expect(saveButton).toBeEnabled()
    await saveButton.focus()
    await expect(saveButton).toBeFocused()
    await editor.evaluate((element) => {
      element.scrollTop = 500
    })

    await page.setViewportSize({ width, height: 100 })
    await expect.poll(() => saveButton.evaluate(element => element.closest('.page') !== null)).toBe(true)
    await expect(saveButton).toBeFocused()
    await expectUncovered(saveButton)
    if (scrollFirst) {
      await editor.evaluate(async (element) => {
        const scrolled = new Promise<void>((resolve) => {
          element.addEventListener('scroll', () => resolve(), { once: true })
        })
        element.scrollTop = 800
        await scrolled
      })
    }

    await page.keyboard.press('Shift+Tab')
    await expect(discard).toBeFocused()
    await expectUncovered(discard)

    await page.setViewportSize({ width, height: 640 })
    await expect.poll(() => discard.evaluate(element => element.closest('.page') === null)).toBe(true)
    await expect(discard).toBeFocused()
    await expect.poll(() => editor.evaluate(element => element.scrollTop)).toBe(scrollFirst ? 800 : 500)
  })
}

for (const [width, compactHeight, fieldTop] of [[360, 150, null], [200, 190, 36]] as const) {
  test(`a focused setting stays visible when the save row moves at ${width}px`, async ({ page, workspace }) => {
    await page.setViewportSize({ width, height: compactHeight })
    await save(workspace, 'model_context_window = 200000\n')
    await page.goto(workspacePath('/settings/coding-agents/codex'))
    const field = page.getByLabel('Context window', { exact: true })
    const button = page.getByRole('button', { name: 'Save configuration', exact: true })
    await field.fill('1000000')
    await expect(button).toBeEnabled()
    await page.evaluate(async () => {
      await document.fonts.ready
    })
    await expect.poll(() => button.evaluate(element => element.closest('.page') !== null)).toBe(true)
    await field.focus()
    await field.evaluate((element, top) => {
      const scrollport = element.closest('.page')!
      const bounds = element.getBoundingClientRect()
      scrollport.scrollTop += top === null
        ? bounds.bottom - scrollport.getBoundingClientRect().bottom + 2
        : bounds.top - top
    }, fieldTop)
    await expectUncovered(field)

    await page.setViewportSize({ width, height: 230 })
    await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)
    await expect(field).toBeFocused()
    await expectUncovered(field)

    await page.setViewportSize({ width, height: compactHeight })
    await expect.poll(() => button.evaluate(element => element.closest('.page') !== null)).toBe(true)
    const scrollport = page.getByRole('main').locator('.page')
    await scrollport.evaluate((element) => {
      element.scrollTop = 0
    })
    await expect.poll(() => field.evaluate(element => element.getBoundingClientRect().top)).toBeGreaterThan(compactHeight)
    await page.setViewportSize({ width, height: 230 })
    await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)
    await expect(field).toBeFocused()
    await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBe(0)
  })
}

test('a slightly clipped focused setting stays in view after resizing', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const field = page.getByLabel('Context window', { exact: true })
  await field.fill('1000000')
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  await field.focus()
  await field.evaluate(async (control) => {
    const scrollport = control.closest('.page')!
    const scrolled = new Promise<void>((resolve) => {
      scrollport.addEventListener('scroll', () => resolve(), { once: true })
    })
    scrollport.scrollTop += control.getBoundingClientRect().bottom - scrollport.getBoundingClientRect().bottom - 2
    await scrolled
  })
  await expectUncovered(field)

  await page.setViewportSize({ width: 360, height: 580 })
  await expect(field).toBeFocused()
  await expectUncovered(field)
})

for (const [name, focusOffscreen] of [
  ['with no control focused', false],
  ['with an offscreen control focused', true],
] as const) {
  test(`narrowing the configuration keeps the reading position in view ${name}`, async ({ page, workspace }) => {
    await page.setViewportSize({ width: 360, height: 640 })
    await save(workspace, 'model_context_window = 200000\n')
    await page.goto(workspacePath('/settings/coding-agents/codex'))
    await page.getByLabel('Context window', { exact: true }).fill('1000000')
    await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
    await page.evaluate(async () => {
      await document.fonts.ready
    })
    const focused = focusOffscreen ? page.getByRole('button', { name: 'Settings', exact: true }) : page.locator('body')
    if (focusOffscreen) {
      await focused.focus()
    }
    else {
      await page.evaluate(() => {
        if (document.activeElement instanceof HTMLElement)
          document.activeElement.blur()
      })
    }

    const field = page.getByLabel(focusOffscreen ? 'Web search' : 'Automatic compaction threshold', { exact: true })
    await field.evaluate(async (control) => {
      const scrollport = control.closest('.page')!
      const bounds = control.getBoundingClientRect()
      const scrolled = new Promise<void>((resolve) => {
        scrollport.addEventListener('scroll', () => resolve(), { once: true })
      })
      scrollport.scrollTop += bounds.top + bounds.height / 2 - 265
      await scrolled
    })
    await expect(focused).toBeFocused()
    if (focusOffscreen)
      await expect(focused).not.toBeInViewport()
    await expectUncovered(field)

    await page.setViewportSize({ width: 200, height: 640 })
    await expect(focused).toBeFocused()
    await expectUncovered(field)
  })
}

test('a focused setting survives scroll anchoring when the editor narrows', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const field = page.getByLabel('Context window', { exact: true })
  await field.fill('1000000')
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  await field.focus()
  await field.evaluate(async (control) => {
    const scrollport = control.closest('.page')!
    const scrolled = new Promise<void>((resolve) => {
      scrollport.addEventListener('scroll', () => resolve(), { once: true })
    })
    scrollport.scrollTop += control.getBoundingClientRect().bottom - scrollport.getBoundingClientRect().bottom + 70
    await scrolled
  })
  await expectUncovered(field)

  await page.setViewportSize({ width: 240, height: 640 })
  await expect(field).toBeFocused()
  await expectUncovered(field)
})

for (const label of ['Automatic compaction threshold', 'Web search']) {
  test(`${label} stays reachable when the editor gets wider and shorter`, async ({ page, workspace }) => {
    await page.setViewportSize({ width: 240, height: 640 })
    await save(workspace, 'model_context_window = 200000\n')
    await page.goto(workspacePath('/settings/coding-agents/codex'))
    await page.getByLabel('Context window', { exact: true }).fill('1000000')
    await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
    await page.evaluate(async () => {
      await document.fonts.ready
    })
    const field = page.getByLabel(label, { exact: true })
    await field.focus()
    await field.evaluate(async (control) => {
      const scrollport = control.closest('.page')!
      const bounds = control.getBoundingClientRect()
      const scrolled = new Promise<void>((resolve) => {
        scrollport.addEventListener('scroll', () => resolve(), { once: true })
      })
      scrollport.scrollTop += bounds.top + bounds.height / 2 - scrollport.getBoundingClientRect().bottom + 6
      await scrolled
    })
    await expectUncovered(field)

    await page.setViewportSize({ width: 360, height: 380 })
    await expect(field).toBeFocused()
    await expectUncovered(field)
  })
}

test('a focused native editor stays accessible when the save actions wrap', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  await page.getByRole('button', { name: 'config.toml', exact: true }).click()
  const raw = page.getByRole('textbox', { name: 'Native configuration', exact: true })
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  await raw.evaluate(async (control) => {
    const editor = control as HTMLTextAreaElement
    const scrollport = editor.closest('.page')!
    editor.focus({ preventScroll: true })
    editor.setSelectionRange(0, 0)
    const scrolled = new Promise<void>((resolve) => {
      scrollport.addEventListener('scroll', () => resolve(), { once: true })
    })
    scrollport.scrollTop += editor.getBoundingClientRect().top - 360
    await scrolled
  })
  const firstLineInView = () => raw.evaluate((control) => {
    const bounds = control.getBoundingClientRect()
    return control.contains(document.elementFromPoint(bounds.left + 40, bounds.top + 35))
  })
  await expect.poll(firstLineInView).toBe(true)

  await page.setViewportSize({ width: 240, height: 640 })
  await expect(raw).toBeFocused()
  await expect.poll(firstLineInView).toBe(true)
})

for (const {
  name,
  startHeight,
  editorTop,
  rowIndex,
  lines,
  editorScroll,
  endViewport,
  keepReadingPosition,
} of [
    {
      name: 'when it fits after resize',
      startHeight: 900,
      editorTop: 160,
      rowIndex: 12,
      lines: 17,
      editorScroll: 0,
      endViewport: { width: 360, height: 540 },
    },
    {
      name: 'when it exceeds the resized scrollport',
      startHeight: 640,
      editorTop: 40,
      rowIndex: 6,
      lines: 17,
      editorScroll: 0,
      endViewport: { width: 200, height: 450 },
    },
    {
      name: 'after scrolling within its text',
      startHeight: 640,
      editorTop: 160,
      rowIndex: 36,
      lines: 60,
      editorScroll: 576,
      endViewport: { width: 240, height: 640 },
    },
    {
      name: 'without moving an already visible line in a clipped editor',
      startHeight: 640,
      editorTop: -200,
      rowIndex: 12,
      lines: 60,
      editorScroll: 0,
      endViewport: { width: 360, height: 580 },
      keepReadingPosition: true,
    },
  ]) {
  test(`the native editor keeps a focused line visible ${name}`, async ({ page }) => {
    await page.setViewportSize({ width: 360, height: startHeight })
    await page.goto(workspacePath('/settings/coding-agents/codex'))
    await page.getByRole('button', { name: 'config.toml', exact: true }).click()
    const raw = page.getByRole('textbox', { name: 'Native configuration', exact: true })
    const comments = Array.from({ length: lines }, (_, index) => `# comment ${index}`).join('\n')
    await raw.fill(`${comments}\nmodel_context_window = 200000\n`)
    await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
    await page.evaluate(async () => {
      await document.fonts.ready
    })
    const clickPoint = await raw.evaluate(async (control, { top, line, textScroll }) => {
      const editor = control as HTMLTextAreaElement
      const scrollport = editor.closest('.page')!
      scrollport.scrollTop += editor.getBoundingClientRect().top - top
      editor.scrollTop = textScroll
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      const bounds = editor.getBoundingClientRect()
      const style = getComputedStyle(editor)
      return {
        x: bounds.left + Number.parseFloat(style.paddingLeft) + 10,
        y: bounds.top + Number.parseFloat(style.paddingTop) + (line + 0.5) * Number.parseFloat(style.lineHeight) - editor.scrollTop,
      }
    }, { top: editorTop, line: rowIndex, textScroll: editorScroll })
    await page.mouse.click(clickPoint.x, clickPoint.y)
    const caretLine = () => raw.evaluate((control) => {
      const editor = control as HTMLTextAreaElement
      const rowIndex = editor.value.slice(0, editor.selectionStart).split('\n').length - 1
      const bounds = editor.getBoundingClientRect()
      const style = getComputedStyle(editor)
      const x = bounds.left + Number.parseFloat(style.paddingLeft) + 10
      const y = bounds.top + Number.parseFloat(style.paddingTop) + (rowIndex + 0.5) * Number.parseFloat(style.lineHeight) - editor.scrollTop
      return { rowIndex, visible: editor.contains(document.elementFromPoint(x, y)) }
    })
    await expect.poll(caretLine).toEqual({ rowIndex, visible: true })
    const readingPosition = () => raw.evaluate(control => control.closest('.page')!.scrollTop)
    const before = keepReadingPosition ? await readingPosition() : undefined

    await page.setViewportSize(endViewport)
    await expect(raw).toBeFocused()
    await expect.poll(caretLine).toEqual({ rowIndex, visible: true })
    if (before !== undefined) {
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
      expect(await readingPosition()).toBe(before)
    }
  })
}

test('resizing keeps the native editor reading position when its caret is offscreen', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  await page.getByRole('button', { name: 'config.toml', exact: true }).click()
  const raw = page.getByRole('textbox', { name: 'Native configuration', exact: true })
  const comments = Array.from({ length: 17 }, (_, index) => `# comment ${index}`).join('\n')
  await raw.fill(`${comments}\nmodel_context_window = 200000\n`)
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  const readingPosition = await raw.evaluate(async (control) => {
    const editor = control as HTMLTextAreaElement
    const scrollport = editor.closest('.page')!
    editor.focus({ preventScroll: true })
    editor.setSelectionRange(0, 0)
    editor.scrollTop = 0
    scrollport.scrollTop += editor.getBoundingClientRect().top + 200
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    return scrollport.scrollTop
  })
  await expect.poll(() => raw.evaluate(control => control.getBoundingClientRect().top)).toBeLessThan(-150)

  await page.setViewportSize({ width: 360, height: 580 })
  await expect(raw).toBeFocused()
  await expect.poll(() => raw.evaluate(control => control.closest('.page')!.scrollTop)).toBe(readingPosition)
})

test.describe('native editor horizontal scrolling', () => {
  for (const caretIsVisible of [false, true]) {
    test(`resizing preserves the native editor when its caret is ${caretIsVisible ? 'visible' : 'offscreen'} after horizontal scrolling`, async ({ page }) => {
      await page.setViewportSize({ width: 360, height: 640 })
      await page.goto(workspacePath('/settings/coding-agents/codex'))
      await page.getByRole('button', { name: 'config.toml', exact: true }).click()
      const raw = page.getByRole('textbox', { name: 'Native configuration', exact: true })
      await raw.fill(`# ${'x'.repeat(220)}\nmodel_context_window = 200000\n`)
      await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeEnabled()
      await page.evaluate(async () => {
        await document.fonts.ready
      })
      const point = await raw.evaluate(async (control) => {
        const scrollport = control.closest('.page')!
        control.scrollLeft = 0
        control.scrollTop = 0
        scrollport.scrollTop += control.getBoundingClientRect().top - 375
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
        const bounds = control.getBoundingClientRect()
        return { x: bounds.left + 35, y: bounds.top + 30 }
      })
      await page.mouse.click(point.x, point.y)
      await raw.evaluate(control => control.scrollTo({ left: 700, behavior: 'instant' }))
      await expect.poll(() => raw.evaluate(control => control.scrollLeft)).toBe(700)
      if (caretIsVisible)
        await page.mouse.click(point.x + 100, point.y)

      const state = () => raw.evaluate((control) => {
        const editor = control as HTMLTextAreaElement
        return {
          scrollTop: editor.closest('.page')!.scrollTop,
          scrollLeft: editor.scrollLeft,
          selection: editor.selectionStart,
        }
      })
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
      const before = await state()
      expect(before.scrollLeft).toBe(700)
      if (caretIsVisible)
        expect(before.selection).toBeGreaterThan(12)
      else
        expect(before.selection).toBeLessThan(12)

      await page.setViewportSize({ width: 360, height: 425 })
      await expect(raw).toBeFocused()
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
      const after = await state()
      expect(after).toMatchObject({ scrollLeft: before.scrollLeft, selection: before.selection })
      if (caretIsVisible) {
        expect(after.scrollTop).toBeGreaterThan(before.scrollTop)
        const firstLineInView = await raw.evaluate((control) => {
          const bounds = control.getBoundingClientRect()
          return control.contains(document.elementFromPoint(bounds.left + 135, bounds.top + 30))
        })
        expect(firstLineInView).toBe(true)
      }
      else {
        expect(after.scrollTop).toBe(before.scrollTop)
      }
    })
  }
})

test('a focused Save button stays visible when compact actions wrap', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 360, height: 100 })
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  await page.getByLabel('Context window', { exact: true }).fill('1000000')
  const button = page.getByRole('button', { name: 'Save configuration', exact: true })
  await expect(button).toBeEnabled()
  await button.focus()
  await expectUncovered(button)

  await page.setViewportSize({ width: 260, height: 100 })
  await expect.poll(() => button.evaluate(element => element.closest('.page') !== null)).toBe(true)
  await expect(button).toBeFocused()
  await expectUncovered(button)
})

test('a focused setting stays visible when a detached action row wraps', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 360, height: 400 })
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const field = page.getByLabel('Context window', { exact: true })
  await field.fill('1000000')
  const button = page.getByRole('button', { name: 'Save configuration', exact: true })
  await expect(button).toBeEnabled()
  await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  await field.focus()
  await field.evaluate((element) => {
    const scrollport = element.closest('.page')!
    const bounds = element.getBoundingClientRect()
    scrollport.scrollTop += bounds.top + bounds.height / 2 - 250
  })
  await expectUncovered(field)

  await page.setViewportSize({ width: 240, height: 400 })
  await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)
  await expect(field).toBeFocused()
  await expectUncovered(field)
})

test('narrow settings and managed fields fit the editor width', async ({ page, workspace }) => {
  await save(workspace, 'model_context_window = 200000\n')
  const agent = await workspace.api('/api/agents', 'POST', {
    name: 'UnbrokenAgentName'.repeat(6).slice(0, 100),
    provider: 'codex',
    model: '',
    reasoning: '',
  })
  const button = page.getByRole('button', { name: 'Save configuration', exact: true })
  const managed = page.getByText('Managed by Cairn', { exact: true })
  const scrollport = page.getByRole('main').locator('.page')

  for (const route of ['/settings/coding-agents/codex', `/agents/${agent.id}/configuration/codex`]) {
    await page.setViewportSize({ width: 240, height: 640 })
    await page.goto(workspacePath(route))
    await page.getByLabel('Context window', { exact: true }).fill('1000000')
    await expect(button).toBeEnabled()
    await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)

    for (const width of [240, 200]) {
      await page.setViewportSize({ width, height: 640 })
      await expect.poll(() => scrollport.evaluate(element => element.scrollWidth - element.clientWidth)).toBe(0)
      await managed.click()
      await expect.poll(() => scrollport.evaluate(element => element.scrollWidth - element.clientWidth)).toBe(0)
      await expectUncovered(button)
      await managed.click()
    }
  }
})

test.describe('detached configuration keyboard actions', () => {
  test.use({ viewport: { width: 900, height: 720 }, isMobile: false, hasTouch: false })

  for (const { startsDetached, origin } of [
    { startsDetached: true, origin: 'draft status' },
    { startsDetached: false, origin: 'draft status' },
    { startsDetached: true, origin: 'actions padding' },
    { startsDetached: false, origin: 'actions padding' },
  ]) {
    test(`Tab from ${origin} follows the actions ${startsDetached ? 'into the editor' : 'below the editor'}`, async ({ page }) => {
      const tall = { width: 360, height: 640 }
      const short = { width: 240, height: 180 }
      await page.setViewportSize(startsDetached ? tall : short)
      await page.goto(workspacePath('/settings/coding-agents/codex'))
      await page.getByLabel('Context window', { exact: true }).fill('1000000')
      const status = page.getByText('Unsaved changes', { exact: true })
      const actions = page.getByRole('group', { name: 'Configuration actions', exact: true })
      const discard = page.getByRole('button', { name: 'Discard', exact: true })
      const saveAction = page.getByRole('button', { name: 'Save configuration', exact: true })
      const isDetached = () => actions.evaluate(element => element.closest('.page') === null)
      await expect(saveAction).toBeEnabled()
      await expect.poll(isDetached).toBe(startsDetached)
      if (origin === 'draft status')
        await status.click()
      else
        await actions.click({ position: { x: 8, y: 8 } })

      await page.setViewportSize(startsDetached ? short : tall)
      await expect.poll(isDetached).toBe(!startsDetached)
      await page.keyboard.press('Tab')
      await expect(discard).toBeFocused()
      await page.keyboard.press('Tab')
      await expect(saveAction).toBeFocused()
    })
  }

  test('PageDown scrolls after clicking status and saving', async ({ page, workspace }) => {
    await save(workspace, 'model_context_window = 200000\n')
    await page.goto(workspacePath('/settings/coding-agents/codex'))
    await page.getByLabel('Context window', { exact: true }).fill('1000000')
    const button = page.getByRole('button', { name: 'Save configuration', exact: true })
    const scrollport = page.getByRole('main').locator('.page')
    await expect(button).toBeEnabled()
    await expect.poll(() => button.evaluate(element => element.closest('.page') === null)).toBe(true)

    await scrollport.evaluate((element) => {
      element.scrollTop = 500
    })
    const status = page.getByText('Unsaved changes', { exact: true })
    await status.click()
    await page.keyboard.press('Tab')
    await expect(page.getByRole('button', { name: 'Discard', exact: true })).toBeFocused()
    await page.keyboard.press('Tab')
    await expect(button).toBeFocused()
    await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBe(500)

    await status.click()
    await page.keyboard.press('PageDown')
    await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(500)

    await scrollport.evaluate((element) => {
      element.scrollTop = 500
    })
    await page.keyboard.press('Space')
    await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(500)

    await scrollport.evaluate((element) => {
      element.scrollTop = 500
    })
    await button.click()
    await expect(page.getByText('All changes saved', { exact: true })).toBeVisible()
    await page.keyboard.press('PageDown')
    await expect.poll(() => scrollport.evaluate(element => element.scrollTop)).toBeGreaterThan(500)
  })
})

isolatedWorkspaceTest('configuration navigation keeps the same scrollport mounted', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await page.goto(workspacePath('/settings/installation'))
  const link = page.getByRole('link', { name: 'Codex config.toml', exact: true })
  const scroller = page.locator('.page')
  const scrollport = await scroller.elementHandle()
  const sameScrollport = () => scroller.evaluate((element, original) => element === original, scrollport)

  await link.click()
  await expect(page.getByRole('heading', { name: 'Codex configuration', exact: true })).toBeVisible()
  expect(await sameScrollport()).toBe(true)

  await page.goBack()
  await expect(link).toBeAttached()
  expect(await sameScrollport()).toBe(true)
})

test('pressing the exposed part of a setting reset at the scroll edge activates it', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 360, height: 640 })
  await save(workspace, 'model_context_window = 200000\n')
  await page.goto(workspacePath('/settings/coding-agents/codex'))
  const field = page.getByLabel('Context window', { exact: true })
  const reset = field.locator('..').getByRole('button', { name: 'Use engine default', exact: true })
  await expect(reset).toBeEnabled()
  await expect(page.getByRole('button', { name: 'Save configuration', exact: true })).toBeVisible()
  await page.evaluate(async () => {
    await document.fonts.ready
  })
  const point = await reset.evaluate(async (element) => {
    const scroller = element.closest('.page')!
    const before = element.getBoundingClientRect()
    scroller.scrollTop += before.top + before.height / 2 - scroller.getBoundingClientRect().bottom
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    const bounds = element.getBoundingClientRect()
    const clip = scroller.getBoundingClientRect()
    return {
      x: bounds.left + bounds.width / 2,
      y: (bounds.top + clip.bottom) / 2,
      clipped: bounds.top < clip.bottom && bounds.bottom > clip.bottom,
    }
  })
  expect(point.clipped).toBe(true)
  expect(await reset.evaluate((element, { x, y }) => element.contains(document.elementFromPoint(x, y)), point)).toBe(true)
  await page.mouse.move(point.x, point.y)
  await page.mouse.down()
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  expect(await reset.evaluate((element, { x, y }) => element.contains(document.elementFromPoint(x, y)), point)).toBe(true)
  await page.mouse.up()
  await expect(field).toHaveValue('')
})

isolatedWorkspaceTest.describe('desktop configuration actions', () => {
  isolatedWorkspaceTest.use({ viewport: { width: 900, height: 720 }, isMobile: false, hasTouch: false })

  isolatedWorkspaceTest('macOS Firefox scroll shortcuts work from the detached save row', async ({ page, workspace }) => {
    await page.addInitScript(() => Object.defineProperties(navigator, {
      platform: { value: 'MacIntel' },
      vendor: { value: '' },
    }))
    await save(workspace, 'model_context_window = 200000\n')
    await page.goto(workspacePath('/settings/coding-agents/codex'))
    await page.getByLabel('Context window', { exact: true }).fill('1000000')
    const actions = page.locator('#coding-configuration-actions')
    const button = actions.getByRole('button', { name: 'Save configuration', exact: true })
    await expect(button).toBeEnabled()
    await button.focus()
    const scroller = page.locator('.page')
    const scrollTop = () => scroller.evaluate(element => element.scrollTop)
    const bottom = await scroller.evaluate(element => element.scrollHeight - element.clientHeight)
    await scroller.evaluate(element => element.scrollTo(0, 500))

    await page.keyboard.press('Alt+ArrowDown')
    await expect.poll(scrollTop).toBeGreaterThan(500)
    expect(await scrollTop()).toBeLessThan(bottom)
    await page.keyboard.press('Meta+ArrowDown')
    await expect.poll(scrollTop).toBe(bottom)
    await page.keyboard.press('Meta+ArrowUp')
    await expect.poll(scrollTop).toBe(0)
    await expect(button).toBeFocused()
  })

  isolatedWorkspaceTest('wheel and navigation keys scroll the editor from the save row', async ({ page, workspace, browserName }) => {
    await save(workspace, 'model_context_window = 200000\n')
    const agent = await workspace.api('/api/agents', 'POST', {
      name: 'Configuration navigation',
      provider: 'codex',
      model: '',
      reasoning: '',
    })

    for (const [path, value] of [
      ['/settings/coding-agents/codex', '1000000'],
      [`/agents/${agent.id}/configuration/codex`, '900000'],
    ] as const) {
      await page.goto(workspacePath(path))
      await page.getByLabel('Context window', { exact: true }).fill(value)
      const actions = page.getByRole('main').getByRole('group', { name: 'Configuration actions', exact: true })
      const button = actions.getByRole('button', { name: 'Save configuration', exact: true })
      await expect(button).toBeEnabled()
      const scroller = page.locator('.page')
      const scrollTop = () => scroller.evaluate(element => element.scrollTop)
      const scrollToMiddle = () => scroller.evaluate(element => element.scrollTo(0, 500))

      await scrollToMiddle()
      await button.hover()
      await page.mouse.wheel(0, 164)
      await expect.poll(scrollTop).toBeGreaterThan(500)

      await scrollToMiddle()
      await page.keyboard.down('Shift')
      try {
        await page.mouse.wheel(0, 164)
        if (browserName === 'webkit') {
          await expect.poll(scrollTop).toBeGreaterThan(500)
        }
        else {
          await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
          expect(await scrollTop()).toBe(500)
        }
      }
      finally {
        await page.keyboard.up('Shift')
      }

      await button.focus()
      const downKeys = ['PageDown', 'ArrowDown']
      if (browserName !== 'firefox')
        downKeys.push('Alt+ArrowDown')
      if (browserName === 'webkit')
        downKeys.push('Meta+ArrowDown', 'Control+ArrowDown', 'Shift+ArrowDown', 'Control+Shift+ArrowDown')
      if (browserName === 'firefox')
        downKeys.push('Control+ArrowDown', 'Shift+PageDown')
      for (const key of downKeys) {
        await scrollToMiddle()
        await page.keyboard.press(key)
        await expect.poll(scrollTop).toBeGreaterThan(500)
        await expect(button).toBeFocused()
      }

      const boundaryModifier = browserName === 'chromium' ? 'Control+' : ''
      await page.keyboard.press(`${boundaryModifier}Home`)
      await expect.poll(scrollTop).toBe(0)
      await page.keyboard.press(`${boundaryModifier}End`)
      await expect.poll(scrollTop).toBeGreaterThan(500)

      await scrollToMiddle()
      const reservedKey = { chromium: 'Meta+ArrowDown', webkit: 'Control+Home', firefox: 'Alt+ArrowDown' }[browserName]
      await page.keyboard.press(reservedKey)
      expect(await scrollTop()).toBe(500)

      await page.keyboard.press('Enter')
      const saved = actions.getByText('All changes saved', { exact: true })
      await expect(saved).toBeVisible()

      await scrollToMiddle()
      await page.keyboard.press('PageDown')
      await expect.poll(scrollTop).toBeGreaterThan(500)

      await saved.click()
      for (const key of ['PageDown', 'ArrowDown', 'Space']) {
        await scrollToMiddle()
        await page.keyboard.press(key)
        await expect.poll(scrollTop).toBeGreaterThan(500)
      }

      const bottom = await scroller.evaluate(element => element.scrollHeight - element.clientHeight)
      await page.keyboard.press('End')
      await expect.poll(scrollTop).toBe(bottom)

      await scrollToMiddle()
      await page.keyboard.press('Shift+Space')
      await expect.poll(scrollTop).toBeLessThan(500)
    }
  })
})

isolatedWorkspaceTest.describe('touch configuration actions', () => {
  isolatedWorkspaceTest.use({ viewport: { width: 360, height: 640 }, isMobile: true, hasTouch: true })
  isolatedWorkspaceTest.skip(({ browserName }) => browserName !== 'chromium', 'Native swipe injection uses Chromium CDP.')

  isolatedWorkspaceTest('a touch can stop a flick or continue into a drag without activating an action', async ({ page, workspace }) => {
    await save(workspace, 'model_context_window = 200000\n')
    await page.goto(workspacePath('/settings/coding-agents/codex'))
    const field = page.getByLabel('Context window', { exact: true })
    const actions = page.getByRole('main').getByRole('group', { name: 'Configuration actions', exact: true })
    const scroller = page.locator('.page')
    const scrollTop = () => scroller.evaluate(element => element.scrollTop)
    const input = await page.context().newCDPSession(page)
    const start = 500
    const flick = 144

    async function swipe(x: number, y: number, distance: number, drift = 0) {
      await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] })
      if (drift)
        await input.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x + drift, y: y - 7 }] })
      for (let offset = 18; offset <= distance; offset += 18)
        await input.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x + drift, y: y - offset }] })
      await input.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    }

    async function startFlick(button: Locator, drift = 0) {
      await scroller.evaluate((element, value) => element.scrollTo(0, value), start)
      const bounds = (await button.boundingBox())!
      const x = bounds.x + bounds.width / 2
      const y = bounds.y + bounds.height / 2
      await swipe(x, y, flick, drift)
      await page.waitForFunction(value => document.querySelector('.page')!.scrollTop > value, start + flick + 10)
      return { x, y }
    }

    // A flick lasts 150 to 280 ms: on a busy machine it ends before the next touch, which is then an
    // ordinary tap. Its frames stay at its first 50 ms until the returned function is called.
    async function holdFlick() {
      const native = await scroller.evaluateHandle((element, end) => {
        const requestFrame = window.requestAnimationFrame
        let limit = 0
        window.requestAnimationFrame = (callback) => {
          if (!limit && element.scrollTop >= end)
            limit = performance.now() + 50
          return requestFrame.call(window, now => callback(limit ? Math.min(now, limit) : now))
        }

        return requestFrame
      }, start + flick)
      return () => native.evaluate((requestFrame) => {
        window.requestAnimationFrame = requestFrame
      })
    }

    for (const name of ['Discard', 'Save configuration']) {
      await field.fill('1000000')
      const button = actions.getByRole('button', { name, exact: true })
      await expect(button).toBeEnabled()
      const releaseFlick = await holdFlick()
      const { x, y } = await startFlick(button, 12)
      await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] })
      await input.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x, y: y - 10 }] })
      await input.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
      await releaseFlick()
      await expect(button).toBeEnabled()
      await expect(field).toHaveValue('1000000')
      await expect(actions).toContainText('Unsaved changes')

      await button.tap()
      await expect(actions).toContainText('All changes saved')
      await expect(field).toHaveValue(name === 'Discard' ? '200000' : '1000000')
    }

    await field.fill('1100000')
    await startFlick(actions.getByRole('button', { name: 'Discard', exact: true }))
    const midway = await scrollTop()
    await swipe(340, 440, 108)
    await expect.poll(scrollTop).toBeGreaterThan(midway + 60)
    await expect(field).toHaveValue('1100000')
  })
})
