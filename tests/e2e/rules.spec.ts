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
import { scheduleDefinition } from './schedule-fixture'

for (const selection of ['manual', 'automatic'] as const) {
  test(`the ${selection} rule selection preserves an expanded version and its disclosure focus across layouts`, async ({ page, workspace }) => {
    await page.setViewportSize({ width: 1181, height: 900 })
    const fixture = await rulesFixture(workspace)
    const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
    await workspace.api(`/api/hook-rules/${rule.id}`, 'PUT', {
      ruleId: rule.id,
      revision: rule.revision,
      definition: { ...rule.definition, description: 'A new version with the same flow' },
    })
    const url = workspacePath(selection === 'manual' ? `/rules?rule=${rule.id}` : '/rules')
    await page.goto(url)
    await signIn(page)

    const inline = page.getByRole('region', { name: 'Selected rule', exact: true })
    const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
    const versions = (detail: typeof inline, number: number) => detail.getByRole('region', { name: 'Versions', exact: true })
      .locator(':scope > article')
      .filter({ hasText: `Version ${number} ·` })
    await inline.getByRole('button', { name: 'Versions', exact: true }).press('Enter')
    await versions(inline, 1).getByText('View this version’s flow', { exact: true }).press('Enter')
    await expect(versions(inline, 1).getByText('Acknowledge the message', { exact: true })).toBeVisible()

    for (const [width, detail] of [[1180, sheet], [1181, inline]] as const) {
      await page.setViewportSize({ width, height: 900 })
      const original = versions(detail, 1)
      await expect(original.getByText('Acknowledge the message', { exact: true })).toBeVisible()
      await expect(original.getByText('Hide this version’s flow', { exact: true })).toBeFocused()
      await expect(versions(detail, 2).getByText('View this version’s flow', { exact: true })).toBeVisible()
      await expect(page).toHaveURL(url)
    }
  })

  test(`the ${selection} rule selection keeps an expanded version's zoom and graph focus across layouts`, async ({ page, workspace }) => {
    await page.setViewportSize({ width: 1181, height: 900 })
    const fixture = await rulesFixture(workspace)
    const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
    const url = workspacePath(selection === 'manual' ? `/rules?rule=${rule.id}` : '/rules')
    await page.goto(url)
    await signIn(page)

    const inline = page.getByRole('region', { name: 'Selected rule', exact: true })
    const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
    const version = (detail: typeof inline) => detail.getByRole('region', { name: 'Versions', exact: true }).locator(':scope > article')
    const zoomLabel = (detail: typeof inline) => version(detail).getByText(/^\d+%$/)
    const zoomIn = (detail: typeof inline) => version(detail).getByRole('button', { name: 'Zoom in', exact: true })

    await inline.getByRole('button', { name: 'Versions', exact: true }).press('Enter')
    await version(inline).getByText('View this version’s flow', { exact: true }).press('Enter')
    const initialZoom = (await zoomLabel(inline).textContent())!
    await zoomIn(inline).press('Enter')
    await zoomIn(inline).press('Enter')
    await expect(zoomLabel(inline)).not.toHaveText(initialZoom)
    const zoom = (await zoomLabel(inline).textContent())!
    await expect(zoomIn(inline)).toBeFocused()

    for (const [width, detail] of [[1180, sheet], [1181, inline]] as const) {
      await page.setViewportSize({ width, height: 900 })
      await expect(zoomLabel(detail)).toHaveText(zoom)
      await expect(zoomIn(detail)).toBeFocused()
      await expect(page).toHaveURL(url)
    }
  })

  test(`the ${selection} rule selection keeps an open confirmation focused across layouts`, async ({ page, workspace }) => {
    await page.setViewportSize({ width: 1181, height: 900 })
    const fixture = await rulesFixture(workspace)
    const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
    await page.goto(workspacePath(selection === 'manual' ? `/rules?rule=${rule.id}` : '/rules'))
    await signIn(page)

    const pane = page.locator('section[aria-label="Selected rule"]')
    const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
    const confirmation = page.getByRole('dialog', { name: 'Delete this rule?', exact: true })
    const cancel = confirmation.getByRole('button', { name: 'Keep the rule', exact: true })
    await pane.getByRole('button', { name: 'Delete', exact: true }).press('Enter')
    await cancel.focus()

    for (const width of [1180, 1181, 1180]) {
      await page.setViewportSize({ width, height: 900 })
      if (width === 1181)
        await expect(pane).toBeVisible()
      else
        await expect(pane).toBeHidden()
      await expect(cancel).toBeFocused()
    }

    await cancel.press('Enter')
    await expect(sheet.getByRole('button', { name: 'Delete', exact: true })).toBeFocused()
  })

  test(`the ${selection} rule selection keeps keyboard focus across both detail layouts`, async ({ page, workspace }) => {
    await page.setViewportSize({ width: 1440, height: 900 })
    const fixture = await rulesFixture(workspace)
    const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
    const rulesUrl = workspacePath('/rules')
    await page.goto(rulesUrl)
    await signIn(page)
    if (selection === 'manual') {
      await page.getByRole('button', { name: `Open ${rule.definition.name}`, exact: true }).press('Enter')
      await expect(page).toHaveURL(workspacePath(`/rules?rule=${rule.id}`))
    }
    else {
      await expect(page).toHaveURL(rulesUrl)
    }

    const inline = page.getByRole('region', { name: 'Selected rule', exact: true })
    const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
    const inlineVersions = inline.getByRole('button', { name: 'Versions', exact: true })
    const sheetVersions = sheet.getByRole('button', { name: 'Versions', exact: true })
    await inlineVersions.press('Enter')
    await expect(inlineVersions).toHaveAttribute('aria-pressed', 'true')
    await expect(inlineVersions).toBeFocused()

    await page.setViewportSize({ width: 1180, height: 900 })
    await expect(sheet).toBeVisible()
    await expect(sheetVersions).toHaveAttribute('aria-pressed', 'true')
    await expect(sheetVersions).toBeFocused()

    await page.setViewportSize({ width: 1181, height: 900 })
    await expect(sheet).toHaveCount(0)
    await expect(inlineVersions).toHaveAttribute('aria-pressed', 'true')
    await expect(inlineVersions).toBeFocused()

    if (selection === 'automatic') {
      await expect(page).toHaveURL(rulesUrl)
      await page.setViewportSize({ width: 1440, height: 900 })
      const search = page.getByRole('textbox', { name: 'Search rules' })
      await search.focus()
      await page.setViewportSize({ width: 1180, height: 900 })
      await expect(inline).toHaveCount(0)
      await expect(sheet).toHaveCount(0)
      await expect(search).toBeFocused()

      await page.setViewportSize({ width: 1181, height: 900 })
      await expect(inlineVersions).toHaveAttribute('aria-pressed', 'true')
      await expect(search).toBeFocused()
    }
  })
}

test('dismissing a compact rule sheet returns focus to the list', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1181, height: 900 })
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: true })
  await page.goto(workspacePath('/rules'))
  await signIn(page)

  const inline = page.getByRole('region', { name: 'Selected rule', exact: true })
  const sheet = page.getByRole('dialog', { name: rule.definition.name, exact: true })
  const row = page.getByRole('button', { name: `Open ${rule.definition.name}`, exact: true })

  await inline.getByRole('button', { name: 'Versions', exact: true }).press('Enter')
  await page.setViewportSize({ width: 1180, height: 900 })
  await expect(sheet.getByRole('button', { name: 'Versions', exact: true })).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(sheet).toBeHidden()
  await expect(row).toBeFocused()

  await row.click()
  await sheet.getByRole('button', { name: 'Close', exact: true }).click()
  await expect(sheet).toBeHidden()
  await expect(row).toBeFocused()

  await row.press('Enter')
  await sheet.getByRole('button', { name: 'Delete', exact: true }).press('Enter')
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
    await list.getByRole('button', { name: `Open ${rule.definition.name}`, exact: true }).press('Enter')
    if (label === 'Paused by the owner')
      await page.getByRole('button', { name: 'Emergency pause', exact: true }).press('Enter')

    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme })
      for (const container of [detail, list]) {
        const status = container.getByText(label, { exact: true })
        await expect(status).toBeVisible()
        await expect.poll(() => renderedTextContrast(status), { message: `${label} in ${colorScheme} appearance` }).toBeGreaterThanOrEqual(4.5)
      }
    }
  }
})

test('rules show the actual saved tree, creator controls and real triggering history', async ({ page, workspace }, testInfo) => {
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
  await expect(page.getByText('Acknowledge the message', { exact: true }).first()).toBeVisible()
  await page.getByRole('button', { name: 'History', exact: true }).click()
  await page.getByRole('button', { name: /Completed.*1 action/ }).click()
  await page.getByText('Result', { exact: true }).click()
  await expect(page.locator('details[open] pre').filter({ hasText: 'Received: Could you help with this request?' })).toBeVisible()
  await expect(page.getByRole('link', { name: /Plugin-supplied link/ })).toHaveCount(0)
  await page.screenshot({ path: testInfo.outputPath('rules-history.png') })
  await page.getByRole('button', { name: 'Flow', exact: true }).click()
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(page.getByRole('textbox', { name: 'Rule name' })).toHaveValue('Support messages')
  await expect(page.getByRole('button', { name: 'Save version', exact: true })).toBeEnabled()
  const graph = page.locator('.rule-graph')
  await expect(graph.locator('.graph-link-split')).toHaveCount(1)
  await expect(graph.locator('.graph-link-merge')).toHaveCount(1)
  await expect(graph.locator('.node-card .branches')).toHaveCount(0)
  const originalWidth = (await graph.locator('.node-card').first().boundingBox())!.width
  await graph.getByRole('button', { name: 'Zoom out', exact: true }).click()
  await expect.poll(async () => (await graph.locator('.node-card').first().boundingBox())!.width).toBeLessThan(originalWidth)
  await graph.getByRole('button', { name: 'Fit', exact: true }).click()
  await expect(graph.getByText('End', { exact: true })).toBeVisible()
  await graph.screenshot({ path: testInfo.outputPath('rules-editor.png'), animations: 'disabled' })
  await page.screenshot({ path: testInfo.outputPath('rules-editor-page.png'), animations: 'disabled' })
  await page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true }).click()
  await expect(page.getByRole('complementary', { name: 'Step', exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('rules-node-settings.png'), animations: 'disabled' })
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
  await expect(page.getByRole('button', { name: 'Emergency pause', exact: true })).toBeVisible()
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
    await page.getByRole('button', { name: 'Emergency pause', exact: true }).click()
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

test('the visual editor inserts branches and edits structured conditions without JSON', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const fixture = await rulesFixture(workspace)
  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}&instance=${fixture.instanceId}`))
  await signIn(page)
  await page.getByRole('textbox', { name: 'Rule name' }).fill('A visual support rule')
  const graph = page.locator('.rule-graph')

  async function expectUnscaledMenu() {
    const menu = page.getByRole('menu', { name: 'Add a step', exact: true })
    const popup = menu.locator('..')
    await expect.poll(async () => (await popup.boundingBox())?.width).toBe(320)
    const box = (await popup.boundingBox())!
    const position = await popup.evaluate(element => ({ left: Number.parseFloat((element as HTMLElement).style.left), top: Number.parseFloat((element as HTMLElement).style.top) }))
    expect(Math.abs(box.x - position.left)).toBeLessThan(1)
    expect(Math.abs(box.y - position.top)).toBeLessThan(1)
    expect(box.x).toBeGreaterThanOrEqual(8)
    expect(box.x + box.width).toBeLessThanOrEqual(page.viewportSize()!.width - 7)
    expect(box.y + box.height).toBeLessThanOrEqual(page.viewportSize()!.height - 7)
  }

  for (let index = 0; index < 3; index++)
    await graph.getByRole('button', { name: 'Zoom out', exact: true }).click()
  await page.getByRole('button', { name: 'Add the first step', exact: true }).click()
  await expectUnscaledMenu()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('button', { name: 'Add the first step', exact: true })).toBeFocused()
  await page.getByRole('button', { name: 'Add the first step', exact: true }).click()
  await expect.poll(() => page.getByRole('menu').evaluate(element => (element.closest('[popover]') ?? element).getBoundingClientRect().bottom)).toBeLessThanOrEqual((page.viewportSize()?.height ?? 0) + 1)
  await page.getByRole('menuitem', { name: /If \/ otherwise/ }).click()
  await expect(page.getByRole('heading', { name: 'If / otherwise', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Add a condition', exact: true }).click()
  await page.getByRole('menuitem', { name: /The author is one/ }).click()
  await page.getByRole('button', { name: 'Choose people…', exact: true }).click()
  await page.getByRole('button', { name: 'Alice', exact: true }).click()
  await expect(page.getByText('Alice', { exact: true }).first()).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Rule name' })).toHaveValue('A visual support rule')
  await expect(page.locator('textarea[aria-label*="JSON"]')).toHaveCount(0)
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  for (let index = 0; index < 7; index++)
    await graph.getByRole('button', { name: 'Zoom in', exact: true }).click()
  await page.getByRole('region', { name: 'When it holds', exact: true }).getByRole('button', { name: 'Add the first step', exact: true }).click()
  await expectUnscaledMenu()
  await page.getByRole('menuitem', { name: /Remember a value/ }).click()
  await page.getByRole('textbox', { name: 'Name', exact: true }).fill('lastAuthor')
  await page.getByRole('textbox', { name: 'Value', exact: true }).fill('Saved {{payload.author}}')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'A visual support rule', exact: true })).toBeVisible()
  const saved = (await workspace.api('/api/hook-rules')).rules.find((rule: any) => rule.name === 'A visual support rule')
  const detail = await workspace.api(`/api/hook-rules/${saved.id}`)
  expect(detail.definition.steps[0].then[0].action).toMatchObject({ type: 'storeValue', name: 'lastAuthor', value: { type: 'template', text: 'Saved {{payload.author}}' } })
})

test('creator controls persist pauses, versions and disabled duplicates', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Control checks' }, enabled: true })
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)
  await page.getByRole('button', { name: 'Emergency pause', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).blocks.map((block: any) => block.kind)).toContain('emergencyPaused')
  await page.getByRole('button', { name: 'Resume', exact: true }).click()
  await page.getByRole('button', { name: 'Disable', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).blocks.map((block: any) => block.kind)).toContain('disabled')
  await page.getByRole('button', { name: 'Versions', exact: true }).click()
  await page.getByText('View this version’s flow', { exact: true }).click()
  await expect(page.getByText('Acknowledge the message', { exact: true }).first()).toBeVisible()
  await page.getByRole('button', { name: 'Duplicate', exact: true }).click()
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
  await page.getByRole('textbox', { name: 'Rule name' }).fill('My preserved draft')
  await workspace.api(`/api/hook-rules/${rule.id}/emergency-pause`, 'POST', { ruleId: rule.id, paused: true })
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).definition.name).toBe('My preserved draft')
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await page.getByRole('textbox', { name: 'Rule name' }).fill('Keep my newer draft')
  const current = await workspace.api(`/api/hook-rules/${rule.id}`)
  await workspace.api(`/api/hook-rules/${rule.id}`, 'PUT', { ruleId: rule.id, revision: current.revision, definition: { ...current.definition, name: 'A concurrently saved version' } })
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect(page.getByText('Your draft is preserved.', { exact: false })).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Rule name' })).toHaveValue('Keep my newer draft')
  await page.getByRole('button', { name: 'Save my draft as the next version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).definition.name).toBe('Keep my newer draft')
})

test('inserting a variable into a fixed value saves a template rather than raw expression text', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      name: 'Fixed value insertion',
      steps: [{
        type: 'action',
        id: 'remember',
        action: {
          type: 'storeValue',
          scope: 'rule',
          name: 'last',
          value: { type: 'literal', value: '' },
        },
      }],
    },
    enabled: true,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit Remember last', exact: true }).click()
  await page.getByRole('button', { name: 'Insert a variable into Value', exact: true }).click()
  await page.getByRole('button').filter({ has: page.getByText('author', { exact: true }) }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].action.value).toEqual({ type: 'template', text: '{{payload.author}}' })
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
    await expect(member.getByRole('button', { name: 'Disable', exact: true })).toHaveCount(0)
    await expect(member.getByRole('button', { name: 'Emergency pause', exact: true })).toHaveCount(0)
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
    await member.getByRole('textbox', { name: 'Rule name', exact: true }).fill('Member resource choices')
    await member.getByRole('button', { name: 'Add the first step', exact: true }).click()
    await member.getByRole('menuitem', { name: /If \/ otherwise/ }).click()
    await member.getByRole('button', { name: 'Add a condition', exact: true }).click()
    await member.getByRole('menuitem', { name: /The author is one/ }).click()
    await member.getByRole('button', { name: 'Choose people…', exact: true }).click()
    await member.getByRole('button', { name: 'Alice', exact: true }).click()
    await member.getByRole('button', { name: 'Close the step', exact: true }).click()
    await member.getByRole('region', { name: 'When it holds', exact: true }).getByRole('button', { name: 'Add the first step', exact: true }).click()
    await member.getByRole('menuitem', { name: /Call a plugin tool/ }).click()
    await member.getByRole('button', { name: 'Choose a resource…', exact: true }).click()
    await member.getByRole('button', { name: '#support', exact: true }).click()
    await member.getByRole('textbox', { name: 'Message', exact: true }).fill('From the member')
    await member.getByRole('button', { name: 'Close the step', exact: true }).click()
    await member.getByRole('button', { name: 'Create rule', exact: true }).click()
    await expect(member.getByRole('heading', { name: 'Member resource choices', exact: true })).toBeVisible()
    const created = (await workspace.api('/api/hook-rules')).rules.find((item: any) => item.name === 'Member resource choices')
    const createdDetail = await workspace.api(`/api/hook-rules/${created.id}`)
    expect(createdDetail.creatorAccountId).toBe(accountId)
    expect(createdDetail.definition.steps[0].condition.conditions[0].people).toEqual([{ resourceType: 'person', id: 'alice' }])
    expect(createdDetail.definition.steps[0].then[0].action.input.channel).toEqual({ type: 'literal', value: 'support' })
    await member.goto(workspacePath(`/rules/${created.id}/edit`))
    await member.getByRole('button', { name: `Edit ${createdDetail.definition.steps[0].id}`, exact: true }).click()
    await expect(member.getByText('Alice', { exact: true })).toBeVisible()
  }
  finally {
    await context.close()
  }
})

test('a fixed wait can be changed into a validated formula in the visual editor', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Formula wait', steps: [{ type: 'action', id: 'pause', action: { type: 'wait', seconds: { type: 'literal', value: 600 } } }] }, enabled: false })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: /^Edit Wait/ }).click()
  await expect(page.getByRole('button', { name: 'Use a formula', exact: true })).toBeInViewport()
  await page.getByRole('button', { name: 'Use a formula', exact: true }).click()
  await page.getByRole('textbox', { name: 'Seconds to wait', exact: true }).fill('900')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].action.seconds).toEqual({ type: 'formula', expression: '900' })
})

test('numeric and boolean field comparisons save typed values and act on matching events', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition = {
    ...fixture.definition,
    name: 'Typed comparisons',
    steps: [{
      type: 'if',
      id: 'typed',
      condition: {
        type: 'all',
        conditions: [
          {
            type: 'compare',
            left: { type: 'formula', expression: 'payload.count' },
            operator: 'greaterThan',
            right: { type: 'template', text: '' },
          },
          {
            type: 'compare',
            left: { type: 'formula', expression: 'payload.approved' },
            operator: 'equals',
            right: { type: 'template', text: '' },
          },
        ],
      },
      then: [{
        type: 'action',
        id: 'remember',
        action: {
          type: 'storeValue',
          scope: 'rule',
          name: 'matched',
          value: { type: 'literal', value: true },
        },
      }],
      otherwise: [],
    }],
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit typed', exact: true }).click()
  await page.getByRole('button', { name: 'Insert a variable into Field', exact: true }).first().click()
  await page.getByRole('dialog', { name: 'Variables for Field', exact: true }).getByRole('button').filter({ has: page.getByText('count', { exact: true }) }).click()
  const numericValue = page.getByRole('textbox', { name: 'Value', exact: true }).first()
  await numericValue.fill('')
  await numericValue.pressSequentially('1.5')
  await expect(numericValue).toHaveValue('1.5')
  await page.getByRole('button', { name: 'Insert a variable into Field', exact: true }).nth(1).click()
  await page.getByRole('dialog', { name: 'Variables for Field', exact: true }).getByRole('button').filter({ has: page.getByText('approved', { exact: true }) }).click()
  await page.getByRole('button', { name: 'Yes', exact: true }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].condition.conditions.map((condition: any) => condition.right)).toEqual([{ type: 'literal', value: 1.5 }, { type: 'literal', value: true }])
  workspace.service.emitHook(fixture.instanceId, 'message', {
    author: 'alice',
    channel: 'support',
    count: 8,
    approved: true,
  }, 'typed-comparison-event')
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]?.status).toBe('completed')
})

test('the formula picker exposes catalog functions and event metadata', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      name: 'Function discovery',
      steps: [{
        type: 'action',
        id: 'remember',
        action: {
          type: 'storeValue',
          scope: 'rule',
          name: 'last',
          value: { type: 'template', text: '' },
        },
      }],
    },
    enabled: false,
  })
  const catalog = await workspace.api('/api/hook-rules/catalog')
  const fn = catalog.functions.find((item: any) => item.name === 'truncate')
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit Remember last', exact: true }).click()
  await page.getByRole('button', { name: 'Insert a variable into Value', exact: true }).click()
  await expect(page.getByText('event.id', { exact: true })).toBeAttached()
  await page.getByRole('textbox', { name: 'Search variables', exact: true }).fill('truncate')
  await expect(page.getByText(fn.description, { exact: true })).toBeVisible()
  await expect(page.getByText(fn.example, { exact: true })).toBeVisible()
  await page.getByRole('button').filter({ has: page.getByText(fn.signature, { exact: true }) }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].action.value).toEqual({ type: 'template', text: `{{${fn.example}}}` })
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
  await expect(page.getByText('Check failed', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save version', exact: true })).toBeDisabled()
  await expect(page.getByRole('textbox', { name: 'Rule name', exact: true })).toHaveValue('Recover validation')
  await page.getByRole('button', { name: 'Retry validation', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Save version', exact: true })).toBeEnabled()
})

test('optional object inputs stay unchanged when their title is clicked and can be removed', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, name: 'Optional field removal' }, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true }).click()
  await page.getByRole('button', { name: 'Options', exact: true }).click()
  await page.getByText('Notify the channel', { exact: true }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].then[0].action.input.options).toEqual({ type: 'literal', value: {} })
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true }).click()
  await page.getByRole('button', { name: 'Remove Options', exact: true }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(3)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].then[0].action.input).not.toHaveProperty('options')
})

test('the step menu hides plugin actions when the execution agent has no tool', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const agent = workspace.service.agent({ name: 'Without plugin tools' })
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      name: 'No tools available',
      trigger: { type: 'cairn', hook: 'replyReady' },
      executionAgentId: agent.id,
      steps: [{
        type: 'action',
        id: 'remember',
        action: {
          type: 'storeValue',
          scope: 'rule',
          name: 'last',
          value: { type: 'literal', value: true },
        },
      }],
    },
    enabled: false,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Add a step here', exact: true }).first().click()
  await expect(page.getByRole('menuitem', { name: /Call a plugin tool/ })).toHaveCount(0)
})

test('a free object input accepts structured JSON and persists its types', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition: any = structuredClone(fixture.definition)
  definition.steps[0].then[0].action.input.body = { type: 'literal', value: {} }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: false })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true }).click()
  const field = page.getByRole('textbox', { name: 'Body (JSON object)', exact: true })
  await field.fill('{invalid')
  await expect(page.getByText('Enter a valid JSON object.', { exact: true })).toBeVisible()
  await field.fill('{"to":["a@example.test"],"count":5}')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].then[0].action.input.body).toEqual({ type: 'literal', value: { to: ['a@example.test'], count: 5 } })
})

test('removing a selected resource clears the actual tool input', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: false })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true }).click()
  await page.getByRole('button', { name: 'Remove #support', exact: true }).click()
  await expect(page.getByRole('textbox', { name: 'Channel', exact: true })).toHaveValue('')
  await page.getByRole('textbox', { name: 'Channel', exact: true }).fill('general')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].then[0].action.input.channel).toEqual({ type: 'literal', value: 'general' })
})

test('agenda separates upcoming, event and stopped rules, filters dates and toggles an event', async ({ page, workspace }, testInfo) => {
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
  await page.setViewportSize({ width: 1440, height: 900 })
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
