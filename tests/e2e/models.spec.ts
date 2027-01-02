import type { Page } from '@playwright/test'
import type { Workspace } from './fixtures'
import {
  createAgent,
  expect,
  expectSingleScroll,
  grantFullAccess,
  initializeRepository,
  isolatedWorkspaceTest,
  openAgentSection,
  signIn,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectHelp } from './help'

async function openAgentModelEditor(page: Page, workspace: Workspace, name: string) {
  initializeRepository(workspace.projectPath)
  await signIn(page, '/')
  await expect(page.locator('.shell')).toBeVisible()
  await page.goto(workspacePath('/agents'))
  await page.getByRole('link', { name: 'New agent', exact: true }).click()
  await page.getByLabel('Name', { exact: true }).fill(name)
  await grantFullAccess(page)
  await openAgentSection(page, 'Model')
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  const menu = page.getByRole('dialog', { name: 'Agent & model' })
  return { picker, menu }
}

async function sendRunningTurn(page: Page, workspace: Workspace, prompt: string) {
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill(prompt)
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
  const chatKey = new URL(page.url()).pathname.split('/').at(-1)!
  const chatId = (await workspace.api(`/api/chats/${chatKey}`)).id
  await expect.poll(() => workspace.service.chats.detail(chatId).execution?.status, { timeout: 30000 }).toBe('running')
  return chatId
}

test('connected Grok cards select the exact account without opening ACP', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const catalog = {
    connected: true,
    checkedAt: Date.now(),
    stale: false,
    error: '',
  }
  const models = ['Work', 'Personal'].map((name, index) => ({
    model: `e7fe8bd2-52fc-4ed1-bf96-ef58d79bd90${index}/grok-build[default]`,
    displayName: `${name} · grok-build[default]`,
    description: 'xAI Grok Build · Grok account sign-in',
    hidden: false,
    serviceTiers: [],
  }))
  await page.route('**/acp/model-availability', route => route.fulfill({ json: catalog }))
  await page.route('**/acp/models', route => route.fulfill({ json: { ...catalog, models } }))
  const { picker, menu } = await openAgentModelEditor(page, workspace, 'Grok account')
  await picker.click()
  await menu.getByRole('button', { name: 'Grok Build Personal' }).click()
  await expect(menu.getByRole('radio', { name: models[1].displayName })).toHaveAttribute('aria-checked', 'true')
  await expect(picker).toHaveAccessibleName(/Grok Build · Personal/)
})

test('selects live models and supported reasoning for agents and queued chat turns', async ({ page, workspace }, testInfo) => {
  test.setTimeout(60000)
  const { picker, menu } = await openAgentModelEditor(page, workspace, 'Model explorer')
  const reasoning = menu.getByRole('radiogroup', { name: 'Reasoning' })
  const effort = (name: string) => reasoning.getByRole('radio', { name, exact: true })
  // An untouched draft follows installation/model defaults without pinning an effort.
  await expect(picker).toHaveAccessibleName('Agent, model, reasoning and speed: Codex · Quick coder · Low reasoning')
  await picker.click()
  await expect(menu.getByRole('radio', { name: 'Deep thinker', exact: true })).toBeVisible()
  await expect(menu.getByRole('radio', { name: 'Quick coder', exact: true })).toHaveCount(1)
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.screenshot({ path: testInfo.outputPath('models-agent-desktop-light.png'), animations: 'disabled' })
  await menu.getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await expect(effort('High')).toHaveCount(0)
  await effort('Ultra').click()
  await menu.getByRole('radio', { name: 'Quick coder', exact: true }).click()
  await expect(effort('Low')).toHaveAttribute('aria-checked', 'true')
  await expect(reasoning.getByRole('radio')).toHaveText(['Low', 'High'])
  await expect(menu.getByRole('switch', { name: 'Follow Codex default', exact: true })).toHaveAttribute('aria-checked', 'true')
  await expect(effort('Ultra')).toHaveCount(0)
  await menu.getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await effort('Ultra').click()
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName('Agent, model, reasoning and speed: Codex · Deep thinker · Ultra reasoning')
  await createAgent(page)
  const agent = workspace.service.store.list('agents').find(agent => agent.name === 'Model explorer')!
  expect(agent.model).toBe('fixture-deep')
  expect(agent.reasoning).toBe('ultra')
  await page.getByRole('link', { name: /^New task for/ }).click()
  await picker.click()
  await expect(menu.getByRole('radio', { name: 'Deep thinker', exact: true })).toHaveCount(1)
  await expect(effort('Ultra')).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('radio', { name: 'Quick coder', exact: true }).click()
  await effort('High').click()
  await page.keyboard.press('Escape')
  const chatId = await sendRunningTurn(page, workspace, 'Review the layout. fixture:chat-hang')
  expect(workspace.service.chats.detail(chatId).execution?.snapshot.agent).toMatchObject({ model: 'fixture-fast', reasoning: 'high' })
  await picker.click()
  await menu.getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await effort('Ultra').click()
  await page.keyboard.press('Escape')
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Investigate the keyboard shortcuts')
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Deep thinker · Ultra reasoning$/)
  await picker.click()
  await expect(effort('Ultra')).toHaveAttribute('aria-checked', 'true')
  await effort('Medium').click()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  // Choosing the selected model's default effort stores "" and executes at that model's default ("medium").
  await expect.poll(() => workspace.service.chats.detail(chatId).messages.find(m => m.status === 'queued')).toMatchObject({ model: 'fixture-deep', reasoning: '' })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect(page.getByText('Agent saved', { exact: true })).not.toBeVisible()
  await expectSingleScroll(page)
  await picker.click()
  await expect(effort('Ultra')).toBeInViewport()
  await page.screenshot({ path: testInfo.outputPath('models-chat-mobile-dark.png'), animations: 'disabled' })
  await page.keyboard.press('Escape')
  await page.setViewportSize({ width: 320, height: 600 })
  await expectSingleScroll(page)
  // With an empty field during a reply, the composer's round action stops the agent.
  await expect(page.getByRole('button', { name: 'Stop response', exact: true })).toBeInViewport()
  await workspace.api(`/api/chats/${chatId}/messages`, 'POST', { id: crypto.randomUUID(), text: 'finish now', mode: 'steer' })
  await expect.poll(() => workspace.service.chats.detail(chatId).execution?.summary).toContain('Investigate the keyboard shortcuts')
  expect(workspace.service.chats.detail(chatId).execution?.snapshot.agent).toMatchObject({ model: 'fixture-deep', reasoning: '' })
})

test('keeps the Codex speed across models, for agents and queued chat turns', async ({ page, workspace }, testInfo) => {
  test.setTimeout(60000)
  const { picker, menu } = await openAgentModelEditor(page, workspace, 'Speed explorer')
  const speeds = menu.getByRole('radiogroup', { name: 'Speed' })
  const speed = (name: string) => speeds.getByRole('radio', { name, exact: true })
  await picker.click()
  await expect(speeds.getByRole('radio')).toHaveText(['Standard', 'Fast'])
  await expect(speed('Standard')).toHaveAttribute('aria-checked', 'true')
  await speed('Fast').click()
  // Codex's own words for the speed's usage, and where OpenAI explains the rates.
  await expect(menu.getByText('1.5x speed, increased usage')).toBeVisible()
  await expect(menu.getByRole('link', { name: 'How speed uses your plan' })).toHaveAttribute('href', 'https://learn.chatgpt.com/docs/agent-configuration/speed')
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.screenshot({ path: testInfo.outputPath('speed-agent-desktop-light.png'), animations: 'disabled' })
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName('Agent, model, reasoning and speed: Codex · Quick coder · Low reasoning · Fast speed')
  await createAgent(page)
  const agent = workspace.service.store.list('agents').find(agent => agent.name === 'Speed explorer')!
  expect(agent.speed).toBe('priority')

  await page.getByRole('link', { name: /^New task for/ }).click()
  await picker.click()
  await expect(speeds.getByRole('radio')).toHaveText(['Standard', 'Fast'])
  await expect(speed('Fast')).toHaveAttribute('aria-checked', 'true')
  // Another model keeps the speed but never claims one it does not offer.
  await menu.getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await expect(menu.getByText('Codex’s catalog doesn’t list Fast for this model', { exact: false })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(picker).toHaveAccessibleName('Agent, model, reasoning and speed: Codex · Deep thinker · Medium reasoning')
  await picker.click()
  await speed('Standard').click()
  await page.keyboard.press('Escape')
  const chatId = await sendRunningTurn(page, workspace, 'Review the speed. fixture:chat-hang')
  expect(workspace.service.chats.detail(chatId).execution?.snapshot.agent).toMatchObject({ model: 'fixture-deep', speed: 'standard' })

  // A queued message keeps its own speed, shown in the queue and restored when edited.
  await picker.click()
  await menu.getByRole('radio', { name: 'Quick coder', exact: true }).click()
  await speed('Fast').click()
  await page.keyboard.press('Escape')
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Then go faster')
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  // A faster speed is a request: the turn says how it runs.
  await expect(page.getByTestId('queued-message')).toContainText('Fast speed requested')
  await expect.poll(() => workspace.service.chats.detail(chatId).messages.find(m => m.status === 'queued')).toMatchObject({ model: 'fixture-fast', speed: 'priority' })
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Quick coder · Low reasoning · Fast speed$/)
  await picker.click()
  await expect(speed('Fast')).toHaveAttribute('aria-checked', 'true')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect(speed('Fast')).toBeInViewport()
  await page.screenshot({ path: testInfo.outputPath('speed-chat-mobile-dark.png'), animations: 'disabled' })
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await workspace.api(`/api/chats/${chatId}/messages`, 'POST', { id: crypto.randomUUID(), text: 'finish now', mode: 'steer' })
  await expect.poll(() => workspace.service.chats.detail(chatId).execution?.summary, { timeout: 30000 }).toContain('Then go faster')
  expect(workspace.service.chats.detail(chatId).execution?.snapshot.agent).toMatchObject({ model: 'fixture-fast', speed: 'priority' })
  // Codex and the cached catalog both list Fast: the turn says it asks for it.
  await expect(page.getByText('Selected speed requested for this turn')).toBeVisible({ timeout: 30000 })

  // Codex's own list has no Fast for Deep thinker: the turn asks for Standard and says so.
  await expect.poll(() => workspace.service.chats.detail(chatId).execution?.status, { timeout: 30000 }).toBe('succeeded')
  await picker.click()
  await menu.getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await page.keyboard.press('Escape')
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Now think deeply')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByText('This turn runs at Standard speed')).toBeVisible({ timeout: 30000 })
  await expect(page.getByText('Codex doesn’t list the selected speed for this model here, so Cairn asks for Standard')).toBeVisible()
  expect(workspace.service.chats.detail(chatId).execution?.snapshot.agent).toMatchObject({ model: 'fixture-deep', speed: 'priority' })
})

// A fresh installation, so accounts other journeys of this worker connected cannot offer agents.
isolatedWorkspaceTest('points coding agents without an account to Connections instead of offering them', async ({ page, workspace }) => {
  isolatedWorkspaceTest.setTimeout(90000)
  await useRelayForHttpMocks(page)
  const labels = {
    codex: 'Codex',
    claude: 'Claude Code',
    opencode: 'OpenCode',
    antigravity: 'Antigravity',
  }
  const unconnected = async () => {
    const providers = Object.keys(labels) as (keyof typeof labels)[]
    const catalogs = await Promise.all(providers.map(provider => workspace.api(`/api/${provider}/models`)))
    return providers.filter((provider, index) => provider !== 'codex' && catalogs[index].connected === false).map(provider => labels[provider])
  }

  await signIn(page, '/chats')
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  const menu = page.getByRole('dialog', { name: 'Agent & model' })

  async function openConnections(name: string) {
    const [tab] = await Promise.all([
      page.context().waitForEvent('page'),
      menu.getByRole('link', { name, exact: true }).click(),
    ])
    await expect(tab).toHaveURL(/\/connections$/)
    await tab.close()
    await expect(menu).toHaveCount(0)
  }

  const hidden = await unconnected()
  expect(hidden).toEqual(expect.arrayContaining(['OpenCode', 'Antigravity']))
  const releaseDiscovery = Promise.withResolvers<void>()
  await page.route(/\/api\/antigravity\/model-availability$/, async (route) => {
    await releaseDiscovery.promise
    await route.continue()
  }, { times: 1 })
  await page.setViewportSize({ width: 360, height: 740 })
  try {
    await picker.click()
    await expect(menu.getByRole('radio', { name: 'Antigravity', exact: true })).toBeDisabled()
  }
  finally {
    releaseDiscovery.resolve()
  }

  await expect(menu.getByRole('radio', { name: 'Codex', exact: true })).toHaveAttribute('aria-checked', 'true')
  for (const label of Object.values(labels).filter(label => label !== 'Codex'))
    await expect(menu.getByRole('radio', { name: label, exact: true })).toHaveCount(hidden.includes(label) ? 0 : 1)
  const hiddenNames = menu.getByText(hidden.join(', '), { exact: true })
  await expect(hiddenNames).toBeVisible()
  expect(await hiddenNames.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
  await openConnections('Connect more →')
  await expect(page).toHaveURL(workspacePath('/chats'))

  // The refresh control also discovers an account connected while the picker stays open.
  await picker.click()
  await expect(menu.getByRole('radio', { name: 'Antigravity', exact: true })).toHaveCount(0)
  const { account } = await workspace.api('/api/accounts', 'POST', {
    provider: 'antigravity',
    name: 'Picker Gemini key',
    modelProvider: 'gemini',
    apiKey: 'synthetic-picker-gemini-key',
  })
  await menu.getByRole('button', { name: 'Refresh models', exact: true }).click()
  const antigravityInventory = /\/api\/antigravity\/models$/
  const releaseInventory = Promise.withResolvers<void>()
  await page.route(antigravityInventory, async (route) => {
    await releaseInventory.promise
    await route.continue()
  }, { times: 1 })
  try {
    const inventoryStarted = page.waitForRequest(antigravityInventory)
    await menu.getByRole('radio', { name: 'Antigravity', exact: true }).click()
    await inventoryStarted
    await expect(menu.getByRole('radio', { name: 'Antigravity', exact: true })).toHaveAttribute('aria-checked', 'true')
    await menu.getByRole('button', { name: 'Search models' }).click()
    const search = menu.getByRole('searchbox')
    await search.fill('gemini')
    const custom = menu.getByLabel('Model name', { exact: true })
    await custom.pressSequentially('gemini-custom-model')
    await expect(custom).toBeFocused()
    await expect(custom).toHaveValue('gemini-custom-model')
    await search.clear()
  }
  finally {
    releaseInventory.resolve()
  }

  await expect(menu.getByRole('radio', { name: 'Gemini 4 Neon', exact: true })).toBeVisible()
  await expect(menu.getByRole('radio', { name: 'gemini-custom-model', exact: true })).toHaveAttribute('aria-checked', 'true')

  await expect(menu.getByText(hidden.filter(label => label !== 'Antigravity').join(', '), { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')

  expect((await workspace.api('/api/codex/models')).connected).toBe(true)
  await page.goto(workspacePath('/agents'))
  await page.getByRole('link', { name: 'New agent', exact: true }).click()
  await page.getByLabel('Name', { exact: true }).fill('Picker Antigravity helper')
  const create = page.getByRole('button', { name: 'Create agent', exact: true })
  const createAttempts: { id: string, provider: string }[] = []
  await page.route('**/api/agents', async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    const input = route.request().postDataJSON()
    createAttempts.push({ id: input.creationId, provider: input.settings.provider })
    if (createAttempts.length === 1)
      return route.fulfill({ status: 503, json: { error: 'Creation response lost before the write' } })
    await route.continue()
  })
  await page.route(/\/api\/codex\/model-availability$/, route => route.fulfill({ status: 503, json: { error: 'Discovery unavailable' } }), { times: 1 })
  await create.click()
  await expect(page.getByRole('region', { name: 'Unsaved changes' }).getByRole('alert')).toContainText('Couldn’t check the Codex connection.')
  expect(createAttempts).toHaveLength(0)
  await create.click()
  await expect(page.getByRole('alert').filter({ hasText: 'Could not confirm whether the agent was saved.' })).toBeVisible()
  expect(createAttempts).toHaveLength(1)

  await workspace.setLegacyCodexLogin(false)
  expect((await workspace.api('/api/codex/models')).connected).toBe(false)
  await create.click()
  await expect(page.getByRole('region', { name: 'Unsaved changes' }).getByRole('alert')).toContainText('Connect Codex in Connections or choose another coding agent.')
  await expect(page).toHaveURL(/\/agents\/new(?:\?|$)/)
  expect(createAttempts).toHaveLength(1)
  await openAgentSection(page, 'Model')
  await picker.click()
  await expect(menu.getByText('Codex needs a connection')).toBeVisible()
  await expect(menu.getByRole('radio', { name: 'Codex', exact: true })).toHaveCount(0)
  const antigravity = menu.getByRole('radio', { name: 'Antigravity', exact: true })
  // The earlier chat populated a cache. Don't select from it before the new
  // inventory establishes the destination's defaults, even with Codex offline.
  const resumeSearch = Promise.withResolvers<void>()
  await page.route(antigravityInventory, async (route) => {
    await resumeSearch.promise
    await route.continue()
  }, { times: 1 })
  const neon = menu.getByRole('button', { name: 'Gemini 4 Neon Antigravity' })
  try {
    await menu.getByRole('button', { name: 'Search models' }).click()
    await menu.getByRole('searchbox').fill('Neon')
    await expect(menu.getByText('Searching connected agents…')).toBeVisible()
    await expect(neon).toHaveCount(0)
    await expect(menu.getByRole('radiogroup', { name: 'Model', exact: true })).toHaveCount(0)
  }
  finally {
    resumeSearch.resolve()
  }

  await neon.click()
  await expect(menu.getByRole('radio', { name: 'Gemini 4 Neon', exact: true })).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('switch', { name: 'Follow Antigravity default', exact: true }).click()
  await menu.getByRole('radiogroup', { name: 'Reasoning' }).getByRole('radio', { name: 'Extra high', exact: true }).click()
  await page.keyboard.press('Escape')
  const agentId = await createAgent(page)
  expect(createAttempts).toEqual([{ id: agentId, provider: 'codex' }, { id: agentId, provider: 'antigravity' }])
  await workspace.setLegacyCodexLogin(true)
  const held = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${held.id}/pause`, 'POST', { paused: true })
  const messageId = crypto.randomUUID()
  await workspace.api(`/api/chats/${held.id}/messages`, 'POST', {
    id: messageId,
    provider: 'antigravity',
    model: 'gemini-4-neon',
    reasoning: 'high',
    text: 'Keep this queued message.',
    mode: 'queue',
  })
  await page.getByRole('link', { name: /^New task for/ }).click()

  // A disconnected saved choice keeps its selection and shows the reconnection action.
  await workspace.api(`/api/accounts/${account.id}`, 'DELETE')
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Keep this draft.')
  await picker.click()
  await expect(antigravity).toHaveAttribute('aria-checked', 'true')
  await expect(menu.getByText('The next turn needs a connection.')).toBeVisible()
  await expect(menu.getByRole('radiogroup', { name: 'Model', exact: true })).toHaveCount(0)
  await openConnections('Open Connections →')
  await expect(composer).toHaveValue('Keep this draft.')

  // A queued message can name a different agent from the conversation's default.
  await page.goto(workspacePath(`/chats/${held.id}`))
  await page.getByRole('button', { name: /^Queued message options/ }).click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await picker.click()
  await menu.getByRole('radio', { name: 'Codex', exact: true }).click()
  await menu.getByRole('radiogroup', { name: 'Reasoning' }).getByRole('radio', { name: 'High', exact: true }).click()
  await antigravity.click()
  await expect(menu.getByText('gemini-4-neon', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(picker).toHaveAccessibleName(/Antigravity · gemini-4-neon · High reasoning$/)
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(composer).toHaveValue('')
  const queued = (await workspace.api(`/api/chats/${held.id}`)).messages.find((message: { id: string }) => message.id === messageId)
  expect(queued).toMatchObject({ provider: 'antigravity', model: 'gemini-4-neon', reasoning: 'high' })

  // In agent settings, returning to the disconnected engine restores its explicit model and effort.
  await page.goto(workspacePath(`/agents/${agentId}`))
  await openAgentSection(page, 'Model')
  await picker.click()
  await menu.getByRole('radio', { name: 'Codex', exact: true }).click()
  await antigravity.click()
  await expect(menu.getByText('gemini-4-neon', { exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(picker).toHaveAccessibleName(/Antigravity · gemini-4-neon · Extra high reasoning$/)
})

test('searches connected agents and keeps model settings outside the filtered list', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const model = {
    hidden: false,
    description: '',
    supportedReasoningEfforts: [{ reasoningEffort: 'high', description: '' }],
    defaultReasoningEffort: 'high',
  }
  const catalog = {
    connected: true,
    checkedAt: Date.now(),
    stale: false,
    error: '',
  }
  const claudeModel = {
    ...model,
    defaultReasoningEffort: 'medium',
    supportedReasoningEfforts: ['low', 'medium', 'high', 'xhigh', 'max'].map(reasoningEffort => ({ reasoningEffort, description: '' })),
  }
  await page.route('**/claude/model-availability', route => route.fulfill({ json: catalog }))
  await page.route('**/claude/models', route => route.fulfill({
    json: {
      ...catalog,
      stale: true,
      error: 'One connection could not be refreshed',
      models: [
        {
          ...claudeModel,
          model: 'default',
          displayName: 'Opus',
          resolvedModel: 'claude-opus-5-6[1m]',
          isDefault: true,
        },
        {
          ...claudeModel,
          model: 'opus[1m]',
          displayName: 'Opus',
          resolvedModel: 'claude-opus-5-6[1m]',
          isDefault: false,
        },
        {
          ...claudeModel,
          model: 'sonnet',
          resolvedModel: 'claude-sonnet-5-6',
          displayName: 'Sonnet',
          isDefault: false,
        },
        {
          ...model,
          model: 'sonnet-hidden',
          resolvedModel: 'claude-sonnet-5-6',
          displayName: 'Sonnet hidden',
          isDefault: false,
          hidden: true,
        },
      ],
    },
  }))
  await page.route('**/codex/models', route => route.fulfill({
    json: {
      ...catalog,
      models: [
        {
          ...model,
          model: 'quick',
          displayName: 'Quick',
          isDefault: true,
          serviceTiers: [
            { id: 'priority', name: 'Fast', description: '' },
            {
              id: 'ultrafast',
              name: 'Ultra Fast',
              description: '',
              limited: true,
            },
          ],
        },
        {
          ...model,
          model: 'slow',
          displayName: 'Slow',
          isDefault: false,
          serviceTiers: [],
        },
        ...Array.from({ length: 14 }, (_, index) => ({
          ...model,
          model: `extra-${index}`,
          displayName: `Extra ${index}`,
          isDefault: false,
          serviceTiers: [],
        })),
      ],
    },
  }))
  await signIn(page, '/agents/new')
  await openAgentSection(page, 'Model')
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await picker.click()
  const menu = page.getByRole('dialog', { name: 'Agent & model' })
  const speeds = menu.getByRole('radiogroup', { name: 'Speed' })
  await expect(speeds.getByRole('radio')).toHaveText(['Standard', 'Fast', 'Ultra Fast'])
  const ultra = speeds.getByRole('radio', { name: 'Ultra Fast' })
  await ultra.click()
  await expect(menu.getByText('Not confirmed by every Codex account')).toBeVisible()
  await expectHelp(menu, 'Speed', 'Not every Codex account confirms it')
  await menu.getByRole('radio', { name: 'Slow' }).click()
  await expect(ultra).toBeDisabled()
  await menu.getByRole('radio', { name: 'Quick' }).click()
  await expect(ultra).toBeEnabled()
  await expect(ultra).toHaveAttribute('aria-checked', 'true')
  await menu.getByRole('radio', { name: 'Extra 13' }).click()
  const search = menu.getByRole('searchbox')
  await search.fill('codex')
  await expect(menu.getByRole('radio', { name: 'Quick' })).toBeInViewport()
  await search.press('Enter')
  await expect(ultra).toHaveAttribute('aria-checked', 'true')
  await search.fill('claude sonnet-5-6')
  await expect(menu.getByRole('radio', { name: 'Quick' })).toHaveCount(0)
  await expect(ultra).toBeInViewport()
  await expect(menu.getByText('Some model results may be missing.')).toBeVisible()
  await expect(menu.getByText('Sonnet hidden')).toHaveCount(0)
  await menu.getByRole('button', { name: 'Sonnet Claude Code' }).click()
  await expect(menu.getByRole('radio', { name: 'Sonnet', exact: true })).toHaveAttribute('aria-checked', 'true')
  await expect(speeds).toHaveCount(0)
  await menu.getByRole('button', { name: 'Search models' }).click()
  await search.fill('opus[1m] opus-5-6')
  await expect(menu.getByRole('radio', { name: 'Opus', exact: true })).toHaveCount(1)
  await menu.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(picker).toHaveAccessibleName(/Claude Code · Sonnet · Medium reasoning/)
})
