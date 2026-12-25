import { renderedTextContrast } from '../fixtures/text-contrast'
import {
  expect,
  expectSingleScroll,
  signIn,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { rulesFixture } from './rules-fixture'
import { runSchedule, scheduleDefinition } from './schedule-fixture'

test('the selected rule preserves an expanded version and its disclosure focus across layouts', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 641, height: 900 })
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
  await workspace.api(`/api/hook-rules/${rule.id}`, 'PUT', {
    ruleId: rule.id,
    revision: rule.revision,
    definition: { ...rule.definition, description: 'A new version with the same steps' },
  })
  const url = workspacePath(`/rules?rule=${rule.id}`)
  await page.goto(url)
  await signIn(page)

  const inline = page.getByRole('region', { name: 'Selected rule', exact: true })
  const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
  const versions = (detail: typeof inline, number: number) => detail.getByRole('region', { name: 'Versions', exact: true })
    .locator(':scope > article')
    .filter({ hasText: `Version ${number} ·` })
  await inline.getByRole('button', { name: 'Versions', exact: true }).press('Enter')
  await versions(inline, 1).getByText('View this version’s code', { exact: true }).press('Enter')
  await expect(versions(inline, 1).getByText(/Use the structured API to preserve numeric types/)).toBeVisible()
  await expect(versions(inline, 1).getByText('Acknowledge the message', { exact: false })).toBeVisible()

  for (const [width, detail] of [[640, sheet], [641, inline]] as const) {
    await page.setViewportSize({ width, height: 900 })
    const original = versions(detail, 1)
    await expect(original.getByText('Acknowledge the message', { exact: false })).toBeVisible()
    await expect(original.getByText('Hide this version’s code', { exact: true })).toBeFocused()
    await expect(versions(detail, 2).getByText('View this version’s code', { exact: true })).toBeVisible()
    await expect(page).toHaveURL(url)
  }
})

test('the selected rule keeps an open confirmation focused across layouts', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 641, height: 900 })
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)

  const pane = page.locator('section[aria-label="Selected rule"]')
  const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
  const confirmation = page.getByRole('dialog', { name: 'Delete this rule?', exact: true })
  const cancel = confirmation.getByRole('button', { name: 'Keep the rule', exact: true })
  const more = (detail: typeof pane) => detail.getByRole('button', { name: `More for ${rule.definition.name}`, exact: true })
  await more(pane).press('Enter')
  await page.getByRole('menuitem', { name: 'Delete', exact: true }).press('Enter')
  await cancel.focus()

  for (const width of [640, 641, 640]) {
    await page.setViewportSize({ width, height: 900 })
    if (width === 641)
      await expect(pane).toBeVisible()
    else
      await expect(pane).toBeHidden()
    await expect(cancel).toBeFocused()
  }

  await cancel.press('Enter')
  await expect(more(sheet)).toBeFocused()
})

test('the selected rule keeps keyboard focus across both detail layouts', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
  const rulesUrl = workspacePath('/rules')
  await page.goto(rulesUrl)
  await signIn(page)
  await page.getByRole('link', { name: rule.definition.name, exact: true }).press('Enter')
  await expect(page).toHaveURL(workspacePath(`/rules?rule=${rule.id}`))

  const inline = page.getByRole('region', { name: 'Selected rule', exact: true })
  const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
  const inlineVersions = inline.getByRole('button', { name: 'Versions', exact: true })
  const sheetVersions = sheet.getByRole('button', { name: 'Versions', exact: true })
  await inlineVersions.press('Enter')
  await expect(inlineVersions).toHaveAttribute('aria-pressed', 'true')
  await expect(inlineVersions).toBeFocused()

  await page.setViewportSize({ width: 640, height: 900 })
  await expect(sheet).toBeVisible()
  await expect(sheetVersions).toHaveAttribute('aria-pressed', 'true')
  await expect(sheetVersions).toBeFocused()

  await page.setViewportSize({ width: 641, height: 900 })
  await expect(sheet).toHaveCount(0)
  await expect(inlineVersions).toHaveAttribute('aria-pressed', 'true')
  await expect(inlineVersions).toBeFocused()

  // Without a rule, the same words keep looking the list up in both layouts.
  await page.goto(rulesUrl)
  const search = page.getByRole('searchbox', { name: 'Find a rule', exact: true })
  await search.fill('support')
  await page.setViewportSize({ width: 640, height: 900 })
  await expect(sheet).toHaveCount(0)
  await expect(search).toBeFocused()
  await expect(search).toHaveValue('support')
  await page.setViewportSize({ width: 641, height: 900 })
  await expect(search).toBeFocused()
  await expect(search).toHaveValue('support')
})

test('dismissing a compact rule sheet returns focus to the list', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 641, height: 900 })
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)

  const inline = page.getByRole('region', { name: 'Selected rule', exact: true })
  const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
  const row = page.getByRole('button', { name: `Open ${rule.definition.name}`, exact: true })

  await inline.getByRole('button', { name: 'Versions', exact: true }).press('Enter')
  await page.setViewportSize({ width: 640, height: 900 })
  await expect(sheet.getByRole('button', { name: 'Versions', exact: true })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(sheet).toBeHidden()
  await expect(row).toBeFocused()

  await row.click()
  await sheet.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(sheet).toBeHidden()
  await expect(row).toBeFocused()

  await row.press('Enter')
  await sheet.getByRole('button', { name: `More for ${rule.definition.name}`, exact: true }).press('Enter')
  await page.getByRole('menuitem', { name: 'Delete', exact: true }).press('Enter')
  await page.getByRole('dialog', { name: 'Delete this rule?', exact: true })
    .getByRole('button', { name: 'Delete the rule', exact: true })
    .press('Enter')
  await expect(sheet).toBeHidden()
  await expect(page.getByRole('heading', { name: 'Rules', exact: true })).toBeFocused()
})

test('active and stopped rule labels meet AA contrast in both themes', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  const fixture = await rulesFixture(workspace)
  const active = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
  const disabled = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Disabled support rule' }, enabled: false })
  await page.goto(workspacePath(`/rules?rule=${disabled.id}`))
  await signIn(page)
  const detail = page.getByRole('region', { name: 'Selected rule', exact: true }).locator('header')
  const list = page.getByRole('region', { name: 'Rule list', exact: true })

  for (const [rule, label] of [[disabled, 'Disabled'], [active, 'Active'], [active, 'Paused by the owner']] as const) {
    await list.getByRole('link', { name: rule.definition.name, exact: true }).press('Enter')
    await expect(detail.getByRole('heading', { name: rule.definition.name, exact: true })).toBeVisible()
    if (label === 'Paused by the owner') {
      await page.getByRole('button', { name: `More for ${rule.definition.name}`, exact: true }).press('Enter')
      await page.getByRole('menuitem', { name: 'Emergency pause', exact: true }).press('Enter')
    }

    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme })
      // The list says when a running rule runs rather than that it is active.
      for (const container of label === 'Active' ? [detail] : [detail, list]) {
        const status = container.getByText(label, { exact: true })
        await expect(status).toBeVisible()
        await expect.poll(() => renderedTextContrast(status), { message: `${label} in ${colorScheme} appearance` }).toBeGreaterThanOrEqual(4.5)
      }
    }
  }
})

test('a clock overlap links the working conversation in history and warns after three skips', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await workspace.api('/api/chats')
  const agent = workspace.service.agent({ name: 'Scheduler' })
  const definition = scheduleDefinition('Daily review', agent.id, 'Review work. fixture:chat-hang')
  const hour = (new Date().getUTCHours() + 6) % 24
  definition.trigger = { type: 'clock', cron: `0 ${hour} * * *`, timezone: 'UTC' }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition })
  const chat = await runSchedule(workspace, rule)
  for (let i = 0; i < 3; i++)
    await workspace.api(`/api/hook-rules/${rule.id}/run`, 'POST', { ruleId: rule.id })
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).repeatedOverlap?.conversationId).toBe(chat.id)

  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)
  await expect(page.getByRole('region', { name: 'Rule list' }).getByText('Repeated overlaps')).toBeVisible()
  await expect(page.locator(`[data-rule-row="${rule.id}"]`)).toHaveAccessibleDescription(/Repeated overlaps/)
  await expect(page.getByText(/same conversation is still working/)).toBeVisible()
  // Three launches were skipped: they are named, and counted apart from the only run.
  await expect(page.getByRole('img', { name: '1 run, 3 skipped in the last 30 days', exact: true })).toBeVisible()
  if (page.viewportSize()!.width > 640)
    await expect(page.getByRole('region', { name: 'Rule list' }).getByRole('link', { name: /^This week/ })).toHaveText(/^\s*This week\s*1 run\s*$/)
  await page.getByRole('button', { name: 'History', exact: true }).click()
  const history = page.getByRole('region', { name: 'History', exact: true })
  await expect(history.getByText(/No launch. A conversation/)).toHaveCount(3)
  await history.getByRole('link', { name: 'View working conversation' }).first().click()
  await expect(page).toHaveURL(workspacePath(`/chats/${chat.id}`))
  await expect(page.getByRole('textbox', { name: 'Message' })).toBeVisible()
})

test('rules show the actual saved code, creator controls and real triggering history', async ({ page, workspace }, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 1280 })
  const pageErrors: string[] = []
  page.on('pageerror', error => pageErrors.push(error.message))
  test.setTimeout(60000)
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
  workspace.service.emitHook(fixture.instanceId, 'message', {
    channel: 'support',
    author: 'alice',
    content: 'Could you help with this request?',
    migratedConversation: { slug: 'plugin-link', title: 'Plugin-supplied link' },
  }, 'review-event')
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]?.status, { timeout: 20000 }).toBe('completed')
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)
  await expect(page.getByRole('heading', { name: 'Support messages', exact: true })).toBeVisible()
  await expect(page.getByText('Acknowledge the message', { exact: false }).first()).toBeVisible()
  await page.getByRole('button', { name: 'History', exact: true }).click()
  await page.getByRole('button', { name: /Completed.*1 action/ }).click()
  await page.getByText('Result', { exact: true }).click()
  await expect(page.locator('details[open] pre').filter({ hasText: 'Received: Could you help with this request?' })).toBeVisible()
  await expect(page.getByRole('link', { name: /Plugin-supplied link/ })).toHaveCount(0)
  await page.screenshot({ path: testInfo.outputPath('rules-history.png') })
  const generated = page.getByText(/Copying this code can turn 1\.0 into 1/).first()
  await page.getByRole('button', { name: 'Code', exact: true }).click()
  await expect(generated).toBeVisible()
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(page.getByRole('textbox', { name: 'Rule code' })).toHaveValue(/Support messages/)
  await expect(generated).toBeVisible()
  await expect(page.getByRole('button', { name: /^Save version \d+$/ })).toBeEnabled()
  await page.screenshot({ path: testInfo.outputPath('rules-editor-page.png'), animations: 'disabled' })
  expect(pageErrors).toEqual([])
  await expectSingleScroll(page)
})

test('agent scopes preserve server key relationships and clearing reloads the list', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const target = workspace.service.agent({ name: 'Conversation target' })
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Key-directed conversation' }, enabled: false })
  const other = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Unrelated rule' }, enabled: false })
  const summaries = (await workspace.api('/api/hook-rules')).rules
  const requests: string[] = []
  await useRelayForHttpMocks(page)
  // The server can include a rule whose creator has a key bound to this agent,
  // even though the execution and started-agent IDs do not mention it.
  await page.route('**/hook-rules?*', async (route) => {
    const query = new URL(route.request().url()).searchParams
    requests.push(query.toString())
    await route.fulfill({ json: { rules: summaries.filter((entry: any) => entry.id === rule.id) } })
  })
  await page.goto(workspacePath(`/rules?agent=${target.id}`))
  await signIn(page)
  await expect(page.getByRole('region', { name: 'Rule list' }).getByText(rule.definition.name, { exact: true })).toBeVisible()
  expect(requests).toContain(`agentId=${target.id}`)
  await expect(page.getByRole('region', { name: 'Rule list' }).getByText(other.definition.name, { exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Show all rules', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Rule list' }).getByText(other.definition.name, { exact: true })).toBeVisible()
})

test('polling responses begun before a confirmed pause cannot restore the old state', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Ordered pause' }, enabled: true })
  await useRelayForHttpMocks(page)
  await page.clock.install()
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)
  const more = page.getByRole('button', { name: 'More for Ordered pause', exact: true })
  await expect(more).toBeVisible()
  let release!: () => void
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  let detailHeld = false
  let listHeld = false
  let completed = 0
  await page.route('**/hook-rules**', async (route) => {
    const url = new URL(route.request().url())
    const detail = url.pathname.endsWith(`/hook-rules/${rule.id}`)
    const list = url.pathname.endsWith('/hook-rules')
    if (route.request().method() !== 'GET' || (!detail && !list) || (detail ? detailHeld : listHeld)) {
      await route.continue()
      return
    }

    const response = await route.fetch()
    if (detail)
      detailHeld = true
    else
      listHeld = true
    await held
    await route.fulfill({ response })
    completed++
  })
  try {
    await page.clock.fastForward(10001)
    await expect.poll(() => detailHeld && listHeld).toBe(true)
    await more.click()
    await page.getByRole('menuitem', { name: 'Emergency pause', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Resume', exact: true })).toBeVisible()
    release()
    await expect.poll(() => completed).toBe(2)
    await expect(page.getByRole('button', { name: 'Resume', exact: true })).toBeVisible()
    await expect(page.getByRole('region', { name: 'Rule list' }).getByText('Paused by the owner', { exact: true })).toBeVisible()
  }
  finally {
    release()
  }
})

test('creator controls persist pauses, versions and disabled duplicates', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Control checks' }, enabled: true })
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)
  const more = page.getByRole('button', { name: 'More for Control checks', exact: true })
  await more.click()
  await page.getByRole('menuitem', { name: 'Emergency pause', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).blocks.map((block: any) => block.kind)).toContain('emergencyPaused')
  await page.getByRole('button', { name: 'Resume', exact: true }).click()
  await page.getByRole('article', { name: 'Control checks' }).getByRole('switch', { name: 'Enable Control checks', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).blocks.map((block: any) => block.kind)).toContain('disabled')
  await page.getByRole('button', { name: 'Versions', exact: true }).click()
  await page.getByText('View this version’s code', { exact: true }).click()
  await expect(page.getByText('Acknowledge the message', { exact: false }).first()).toBeVisible()
  await more.click()
  await page.getByRole('menuitem', { name: 'Duplicate', exact: true }).click()
  await expect.poll(async () => (await workspace.api('/api/hook-rules')).rules.filter((entry: any) => entry.name.startsWith('Control checks')).length).toBe(2)
  const copies = (await workspace.api('/api/hook-rules')).rules.filter((entry: any) => entry.name.startsWith('Control checks') && entry.id !== rule.id)
  expect(copies[0].blocks.map((block: any) => block.kind)).toContain('disabled')
})

test('an expanded active triggering updates when its wait finishes', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition = {
    ...fixture.definition,
    name: 'Wait and remember',
    steps: [
      { type: 'action', id: 'pause', action: { type: 'wait', seconds: { type: 'literal', value: 12 } } },
      {
        type: 'action',
        id: 'remember',
        action: {
          type: 'storeValue',
          scope: 'rule',
          name: 'last',
          value: { type: 'literal', value: 'done' },
        },
      },
    ],
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  workspace.service.emitHook(fixture.instanceId, 'message', { author: 'alice', channel: 'support', content: 'Wait for this event' }, 'wait-and-remember')
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]?.status).toBe('waiting')
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)
  await page.getByRole('button', { name: 'History', exact: true }).click()
  await page.getByRole('button', { name: /^Waiting/ }).click()
  await expect(page.getByRole('button', { name: /^Completed.*2 actions/ })).toBeVisible({ timeout: 25000 })
  await expect(page.getByText('done', { exact: false }).first()).toBeAttached()
})

test('a state-only revision change preserves the draft and a newer version requires a choice', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Concurrent editing' }, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await editor.fill((await editor.inputValue()).replace('Concurrent editing', 'My preserved draft'))
  await workspace.api(`/api/hook-rules/${rule.id}/emergency-pause`, 'POST', { ruleId: rule.id, paused: true })
  await page.getByRole('button', { name: /^Save version \d+$/ }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).definition.name).toBe('My preserved draft')
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await editor.fill((await editor.inputValue()).replace('My preserved draft', 'Keep my newer draft'))
  const current = await workspace.api(`/api/hook-rules/${rule.id}`)
  await workspace.api(`/api/hook-rules/${rule.id}`, 'PUT', { ruleId: rule.id, revision: current.revision, definition: { ...fixture.definition, name: 'A concurrently saved version' } })
  await page.getByRole('button', { name: /^Save version \d+$/ }).click()
  await expect(page.getByText('Your draft is preserved.', { exact: false })).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Rule code' })).toHaveValue(/Keep my newer draft/)
  await page.getByRole('button', { name: 'Save my draft as the next version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).definition.name).toBe('Keep my newer draft')
})

test('a member sees shared rule metadata and locked history, with only permitted controls', async ({ page, browser, workspace }, info) => {
  test.setTimeout(120000)
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Shared private history' }, enabled: true })
  workspace.service.emitHook(fixture.instanceId, 'message', { author: 'alice', channel: 'support', content: 'PRIVATE EVENT FOR THE CREATOR' }, 'member-private-event')
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]?.status).toBe('completed')
  await page.goto(workspacePath('/rules'))
  await signIn(page)
  const owner = await (await page.request.get(`${workspace.url}/api/account/session`)).json()
  const email = `rule-member-${crypto.randomUUID()}@example.test`
  const invitation = await page.request.post(`${workspace.url}/api/installations/${workspace.installationId}/sharing/invitations`, { headers: { 'origin': workspace.url, 'x-csrf-token': owner.csrf }, data: { email } })
  expect(invitation.ok()).toBe(true)
  const context = await browser.newContext({
    viewport: page.viewportSize(),
    isMobile: info.project.use.isMobile,
    hasTouch: info.project.use.hasTouch,
    serviceWorkers: 'block',
  })
  const member = await context.newPage()
  try {
    await member.goto(workspace.url)
    await member.getByLabel('Email address', { exact: true }).fill(email)
    await member.getByRole('button', { name: 'Send code', exact: true }).click()
    await expect.poll(() => workspace.emailProof().code).not.toBe('')
    await member.getByLabel('Email code', { exact: true }).fill(workspace.emailProof().code)
    await member.getByRole('button', { name: 'Sign in', exact: true }).click()
    await member.getByRole('button', { name: 'Accept invitation', exact: true }).click()
    await expect(member).toHaveURL(`${workspace.url}/installations/${workspace.installationSlug}/`)
    await member.waitForLoadState('load')
    await expect(member.getByRole('status', { name: 'Installation availability', exact: true })).toBeVisible()
    const session = await (await member.request.get(`${workspace.url}/api/account/session`)).json()
    await member.goto(workspacePath(`/rules?rule=${rule.id}`))
    await expect(member.getByRole('heading', { name: 'Shared private history', exact: true })).toBeVisible()
    await expect(member.getByRole('button', { name: 'Edit', exact: true })).toHaveCount(0)
    await expect(member.getByRole('switch')).toHaveCount(0)
    await expect(member.getByRole('button', { name: /^More for/ })).toHaveCount(0)
    await member.getByRole('button', { name: 'History', exact: true }).click()
    await member.getByRole('button', { name: /^Completed/ }).click()
    await expect(member.getByText('Its event and actions are visible', { exact: false })).toBeVisible()
    await expect(member.getByText('PRIVATE EVENT FOR THE CREATOR', { exact: false })).toHaveCount(0)
    const accountId = session.account.id
    await workspace.api(`/api/agents/${fixture.agent.id}/accounts/${accountId}`, 'PUT', { agentId: fixture.agent.id, accountId })
    await member.reload()
    await member.getByRole('button', { name: 'History', exact: true }).click()
    await member.getByRole('button', { name: /^Completed/ }).click()
    await member.locator('summary').filter({ hasText: 'Event ·' }).click()
    await expect(member.locator('details[open] pre').filter({ hasText: 'PRIVATE EVENT FOR THE CREATOR' })).toBeVisible()
    await expect(member.getByRole('button', { name: 'Edit', exact: true })).toHaveCount(0)
    await member.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}&instance=${fixture.instanceId}`))
    await member.getByRole('button', { name: 'Use legacy builder' }).click()
    const source = `return rule(${JSON.stringify({ ...fixture.definition, name: 'Member code' })})`
    await member.getByRole('textbox', { name: 'Rule code' }).fill(source)
    await member.getByRole('button', { name: 'Create rule', exact: true }).click()
    await expect(member.getByRole('heading', { name: 'Member code', exact: true })).toBeVisible()
    await member.getByRole('button', { name: 'Code', exact: true }).click()
    await expect(member.locator('pre').filter({ hasText: 'Member code' }).first()).toBeVisible()
  }
  finally {
    await context.close()
  }
})

test('failed validation is explicit and can be retried without losing the draft', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Recover validation' }, enabled: true })
  await useRelayForHttpMocks(page)
  let fail = true
  await page.route('**/hook-rules/validate', async (route) => {
    if (fail) {
      fail = false
      await route.fulfill({ status: 500, json: { error: 'Validation temporarily unavailable' } })
    }
    else {
      await route.continue()
    }
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await expect(page.getByText('Validation temporarily unavailable', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: /^Save version \d+$/ })).toBeDisabled()
  await expect(page.getByRole('textbox', { name: 'Rule code', exact: true })).toHaveValue(/Recover validation/)
  await page.getByRole('button', { name: 'Check', exact: true }).click()
  await expect(page.getByRole('button', { name: /^Save version \d+$/ })).toBeEnabled()
})

test('the phone agenda separates upcoming, event and stopped rules, filters dates and toggles an event', async ({ page, workspace }, testInfo) => {
  const fixture = await rulesFixture(workspace)
  const create = (name: string, trigger: object, enabled = true) => workspace.api('/api/hook-rules', 'POST', {
    definition: { ...scheduleDefinition(name, fixture.agent.id, 'Review work.'), trigger },
    enabled,
  })
  // Local noon keeps the two runs a calendar week apart across DST changes.
  const next = new Date()
  next.setHours(12, 0, 0, 0)
  next.setDate(next.getDate() + 2)
  const clock = { type: 'clock', at: next.getTime(), timezone: 'UTC' }
  const first = await create('Next review', clock)
  await create('Later review', { ...clock, at: next.setDate(next.getDate() + 7) })
  await create('Paused review', clock, false)
  const active = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/rules'))
  await signIn(page)

  const agenda = page.getByRole('region', { name: 'Upcoming', exact: true })
  const events = page.getByRole('region', { name: 'On event' })
  const stopped = page.getByRole('region', { name: 'Stopped', exact: true })
  await expect(agenda.locator('time')).toHaveCount(2)
  await expect(agenda.locator('time').first()).toHaveAttribute('datetime', new Date(first.nextRun).toISOString())
  await expect(stopped.getByText('Paused review')).toBeVisible()
  await expect(events.getByText(active.definition.name)).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('agenda.png') })
  await agenda.locator('button[aria-pressed=false]:enabled').first().click()
  await expect(agenda.getByText('Later review')).toHaveCount(0)
  await agenda.getByRole('button', { name: 'Next week' }).click()
  await expect(agenda.getByText('Later review')).toBeVisible()
  await expect(agenda.getByText('Next review')).toHaveCount(0)
  await agenda.getByRole('button', { name: 'All dates' }).click()
  await expect(agenda.locator('time')).toHaveCount(2)

  await events.getByRole('switch').click()
  await expect(stopped.getByText(active.definition.name)).toBeVisible()
  await stopped.getByRole('switch', { name: `Enable ${active.definition.name}` }).click()
  await expect(events.getByText(active.definition.name)).toBeVisible()
  await page.setViewportSize({ width: 360, height: 780 })
  await expectSingleScroll(page)
  await agenda.getByRole('button', { name: 'Open Next review' }).click()
  await expect(page.getByRole('dialog', { name: 'Next review' })).toBeVisible()
})

test('the week calendar shows real and planned runs, opens a rule and recovers from a failed read', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const next = new Date()
  next.setHours(12, 0, 0, 0)
  next.setDate(next.getDate() + 7)
  const definition = {
    ...scheduleDefinition('Next week review', fixture.agent.id, 'Review work.'),
    trigger: { type: 'clock', at: next.getTime(), timezone: 'UTC' },
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await runSchedule(workspace, rule)

  await useRelayForHttpMocks(page)
  let refused = false
  await page.route(/\/api\/hook-rules\/runs\?/, route => refused
    ? route.fulfill({ status: 503, json: { error: 'Runs are unavailable.' } })
    : route.fallback())
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/rules'))
  await signIn(page)

  const week = page.getByRole('region', { name: 'Week', exact: true })
  const entry = week.getByRole('link', { name: /Next week review/ })
  await expect(entry).toHaveCount(1)
  await week.getByRole('button', { name: 'Next week', exact: true }).click()
  await expect(entry).toHaveCount(1)
  await expect(entry.locator('time')).toHaveAttribute('datetime', next.toISOString())

  await entry.press('Enter')
  const detail = page.getByRole('region', { name: 'Selected rule', exact: true })
  await expect(detail.getByRole('heading', { name: 'Next week review', exact: true })).toBeVisible()
  await page.goBack()
  await expect(week).toBeVisible()
  await expect(week.locator(`[data-rule-entry="${rule.id}"]`)).toBeFocused()

  refused = true
  await week.getByRole('button', { name: 'Next week', exact: true }).click()
  await expect(week.getByRole('alert')).toContainText('The runs could not be loaded.')
  refused = false
  await week.getByRole('button', { name: 'Try again', exact: true }).press('Enter')
  await expect(week.getByRole('alert')).toHaveCount(0)
  await expect(week.getByRole('heading', { level: 2 })).toBeFocused()
  await expect(week.getByRole('status')).toContainText('No run to show and nothing planned this week.')
  await week.getByRole('button', { name: 'Today', exact: true }).click()
  await expect(entry).toHaveCount(1)

  // From another hour of the same week, it leads back too.
  await page.setViewportSize({ width: 1440, height: 480 })
  await week.getByRole('button', { name: 'Today', exact: true }).click()
  const pane = week.locator('[data-rule-calendar]')
  const place = await pane.evaluate(element => element.scrollTop)
  await pane.evaluate(element => element.scrollTop = element.scrollTop > 60 ? 0 : element.scrollHeight)
  expect(await pane.evaluate(element => element.scrollTop)).not.toBe(place)
  await week.getByRole('button', { name: 'Today', exact: true }).click()
  await expect.poll(() => pane.evaluate(element => element.scrollTop)).toBe(place)
  await page.setViewportSize({ width: 1440, height: 900 })

  // The list names this week: it leads there from any other one.
  const here = page.getByRole('region', { name: 'Rule list', exact: true }).getByRole('link', { name: /^This week/ })
  await expect(here).toHaveAttribute('aria-current', 'page')
  const title = await week.getByRole('heading', { level: 2 }).textContent()
  await week.getByRole('button', { name: 'Previous week', exact: true }).click()
  await expect(here).not.toHaveAttribute('aria-current')
  await here.click()
  await expect(week.getByRole('heading', { level: 2 })).toHaveText(title!.trim())
  await expect(here).toHaveAttribute('aria-current', 'page')
})

test('an installation not updated yet shows its rules without their runs', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition = scheduleDefinition('Morning review', fixture.agent.id, 'Review work.')
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await useRelayForHttpMocks(page)
  // It reads the path as a rule named "runs".
  await page.route(/\/api\/hook-rules\/runs\?/, route => route.fulfill({ status: 400, json: { error: 'UUID parsing failed' } }))
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/rules'))
  await signIn(page)

  const week = page.getByRole('region', { name: 'Week', exact: true })
  await expect(week.getByText('This installation needs an update to show its runs.', { exact: false })).toBeVisible()
  await expect(week.getByRole('alert')).toHaveCount(0)
  await page.locator(`[data-rule-row="${rule.id}"]`).click()
  await expect(page.getByRole('heading', { name: 'What happens', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Last 30 days', exact: true })).toHaveCount(0)
})

test('slash finds a rule, then the arrows and Enter open it', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  for (const name of ['Morning triage', 'Weekly audit'])
    await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition(name, fixture.agent.id, 'Work.'), enabled: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath('/rules'))
  await signIn(page)

  const list = page.getByRole('region', { name: 'Rule list', exact: true })
  await expect(list.getByRole('link', { name: 'Morning triage', exact: true })).toBeVisible()
  await page.keyboard.press('/')
  await expect(list.getByRole('searchbox')).toBeFocused()
  await page.keyboard.type('audit')
  await expect(list.getByRole('link', { name: 'Morning triage', exact: true })).toHaveCount(0)
  const audit = list.getByRole('link', { name: 'Weekly audit', exact: true })
  for (let step = 0; step < 2 && !(await audit.evaluate(link => link === document.activeElement)); step++)
    await page.keyboard.press('ArrowDown')
  await expect(audit).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('region', { name: 'Selected rule', exact: true }).getByRole('heading', { name: 'Weekly audit', exact: true })).toBeVisible()
  await expect(audit).toHaveAttribute('aria-current', 'page')

  // Words for the main agent stay while a rule is read, and leave once they are given.
  const wish = page.getByRole('textbox', { name: 'Describe a rule', exact: true })
  await list.getByRole('link', { name: /^This week/ }).click()
  await wish.fill('Every Friday, write the notes')
  await list.getByRole('searchbox').fill('')
  await audit.click()
  await expect(wish).toHaveCount(0)
  await list.getByRole('link', { name: /^This week/ }).click()
  await expect(wish).toHaveValue('Every Friday, write the notes')
  await wish.press('Enter')
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Create a rule: Every Friday, write the notes')
  await page.goBack()
  await expect(wish).toHaveValue('')
})

test('narrow windows keep the hours of the week and every section of a rule in sight', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition('Morning triage', fixture.agent.id, 'Work.'), enabled: true })
  await page.setViewportSize({ width: 700, height: 800 })
  await page.goto(workspacePath('/rules'))
  await signIn(page)

  const pane = page.locator('[data-rule-calendar]')
  const week = page.getByRole('region', { name: 'Week', exact: true })
  await expect(week.getByRole('link', { name: /Morning triage/ }).first()).toBeVisible()
  await pane.evaluate((element) => {
    element.scrollLeft = element.scrollWidth
  })
  const [frame, hour] = await Promise.all([pane.boundingBox(), pane.getByText('10:00', { exact: true }).boundingBox()])
  expect(hour!.x).toBeGreaterThanOrEqual(frame!.x)
  expect(hour!.x + hour!.width).toBeLessThan(frame!.x + 60)

  await page.setViewportSize({ width: 641, height: 800 })
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  const detail = page.getByRole('region', { name: 'Selected rule', exact: true })
  await expect(detail.getByRole('button', { name: 'Versions', exact: true })).toBeVisible()
  expect(await detail.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
})

test('a link to a rule that is gone says so instead of loading for ever', async ({ page, workspace }) => {
  await rulesFixture(workspace)
  await useRelayForHttpMocks(page)
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath(`/rules?rule=${crypto.randomUUID()}`))
  await signIn(page)
  const alert = page.getByRole('main').getByRole('alert')
  await expect(alert).toContainText('Rule not found')
  await page.waitForResponse(response => new URL(response.url()).pathname.endsWith('/api/hook-rules') && response.ok(), { timeout: 20000 })
  await expect(alert).toContainText('Rule not found')
  await expect(page.getByText('Loading the rule…', { exact: true })).toHaveCount(0)
})

test('showing the rest of a long rule goes on from its next step', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition = {
    ...scheduleDefinition('Long rule', fixture.agent.id, 'Work.'),
    steps: Array.from({ length: 45 }, (_, index) => ({
      id: `value_${index}`,
      type: 'action',
      action: {
        type: 'storeValue',
        scope: 'rule',
        name: `value${index}`,
        value: { type: 'literal', value: index },
      },
    })),
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: false })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)
  await page.getByRole('button', { name: 'Show 5 more steps', exact: true }).press('Enter')
  await expect(page.getByRole('listitem').filter({ hasText: 'value40' })).toBeFocused()
})

test('Discard returns to the version the draft was last put over, not to an older one', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'First name' }, enabled: true })
  await useRelayForHttpMocks(page)
  let refused = false
  await page.route(`**/api/hook-rules/${rule.id}`, route => refused && route.request().method() === 'PUT'
    ? route.fulfill({ status: 503, json: { error: 'Saving is unavailable.' } })
    : route.fallback())
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await editor.fill((await editor.inputValue()).replace('First name', 'My draft'))
  await workspace.api(`/api/hook-rules/${rule.id}`, 'PUT', { ruleId: rule.id, revision: rule.revision, definition: { ...fixture.definition, name: 'Their version' } })
  await page.getByRole('button', { name: 'Save version 2', exact: true }).click()
  await expect(page.getByText('Your draft is preserved.', { exact: false })).toBeVisible()
  // Leaving the draft is one of the choices of the conflict, which ends with it.
  await expect(page.getByRole('button', { name: 'Discard', exact: true })).toHaveCount(0)

  refused = true
  await page.getByRole('button', { name: 'Save my draft as the next version', exact: true }).click()
  await expect(page.getByText('Saving is unavailable.', { exact: true })).toBeVisible()
  await expect(editor).toHaveValue(/My draft/)
  await page.getByRole('button', { name: 'Discard', exact: true }).click()
  await page.getByRole('dialog', { name: 'Discard your unsaved changes?' }).getByRole('button', { name: 'Discard changes', exact: true }).click()
  await expect(editor).toHaveValue(/Their version/)
  await expect(editor).not.toHaveValue(/First name|My draft/)
  await expect(page.getByText('Version 2', { exact: true })).toBeVisible()
})
