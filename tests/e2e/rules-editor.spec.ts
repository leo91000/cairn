import {
  expect,
  signIn,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectNewConversationFocusHandoff } from './navigation'
import { rulesFixture } from './rules-fixture'

test('JavaScript produces a checked rule, runs on real events and reopens byte for byte', async ({ page, workspace }, info) => {
  const { agent, instanceId } = await rulesFixture(workspace)
  await page.goto(workspacePath(`/rules/new?agent=${agent.id}&instance=${instanceId}`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(new RegExp(agent.id))
  await expect(editor).toHaveValue(new RegExp(instanceId))
  const create = page.getByRole('button', { name: 'Create rule', exact: true })
  await editor.fill('return rule({')
  await expect(page.getByText(/Invalid JavaScript/)).toBeVisible()
  await expect(create).toBeDisabled()
  const code = `// Remember the last sender in support.
const channel = "support"

return rule({
  name: "Support reminders",
  executionAgentId: "${agent.id}",
  trigger: plugin("${instanceId}", "message"),
  steps: [
    when("support", compare(cel("payload.channel"), "equals", channel), [
      storeValue("remember", "sender", cel("payload.author")),
    ]),
  ],
})`
  await editor.fill(code.replace('storeValue("remember"', 'storeValue("support"'))
  await expect(page.getByText(/\/steps\/0\/then\/0\/id/)).toBeVisible()
  await expect(create).toBeDisabled()
  await editor.fill(code)
  await expect(create).toBeEnabled()
  await page.screenshot({ path: info.outputPath('javascript-editor.png') })
  await create.click()
  await expect(page.getByRole('heading', { name: 'Support reminders', exact: true })).toBeVisible()
  const entry = (await workspace.api('/api/hook-rules')).rules.find((r: any) => r.name === 'Support reminders')
  const path = `/api/hook-rules/${entry.id}`
  expect((await workspace.api(path)).definition.code).toBe(code)
  workspace.service.emitHook(instanceId, 'message', { channel: 'support', author: 'alice', content: 'check' }, 'js-rule')
  await expect.poll(async () => (await workspace.api(`${path}/triggerings`)).triggerings[0]?.status, { timeout: 20000 }).toBe('completed')
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(editor).toHaveValue(code)
  await editor.fill(code.replace('cel("payload.author")', 'template("From {{payload.author}}")'))
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(path)).version).toBe(2)
  expect((await workspace.api(`${path}/versions`)).versions[1].definition.code).toBe(code)
})

test('legacy rules remain editable without losing nested typed values', async ({ page, workspace }) => {
  const { definition } = await rulesFixture(workspace)
  const original = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: false })
  await page.goto(workspacePath(`/rules/${original.id}/edit`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(/^return rule\(/)
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  const path = `/api/hook-rules/${original.id}`
  await expect.poll(async () => (await workspace.api(path)).version).toBe(2)
  const saved = (await workspace.api(path)).definition
  expect(saved.steps).toEqual(original.definition.steps)
  expect(saved.limits).toEqual(original.definition.limits)
})

test('large legacy lists compile and save without changing their values', async ({ page, workspace }) => {
  const { definition } = await rulesFixture(workspace)
  const steps = [1, 2, 3].map(id => ({
    type: 'action',
    id: `remember${id}`,
    action: {
      type: 'storeValue',
      scope: 'rule',
      name: `list${id}`,
      value: { type: 'literal', value: { ['__proto__']: Array.from({ length: 8000 }).fill(0) } },
    },
  }))
  const original = await workspace.api('/api/hook-rules', 'POST', { definition: { ...definition, steps }, enabled: false })
  await page.goto(workspacePath(`/rules/${original.id}/edit`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(/^return rule\(/)
  expect(await editor.inputValue()).toContain('["__proto__"]')
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  const path = `/api/hook-rules/${original.id}`
  await expect.poll(async () => (await workspace.api(path)).version).toBe(2)
  expect((await workspace.api(path)).definition.steps).toEqual(steps)
})

test('the editor prevents lossy legacy integer conversions', async ({ page, workspace }) => {
  const { definition } = await rulesFixture(workspace)
  const steps = [{
    type: 'action',
    id: 'remember',
    action: {
      type: 'storeValue',
      scope: 'rule',
      name: 'old',
      value: { type: 'literal', value: Number.MAX_SAFE_INTEGER + 1 },
    },
  }]
  const original = await workspace.api('/api/hook-rules', 'POST', { definition: { ...definition, steps }, enabled: false })
  await page.goto(workspacePath(`/rules/${original.id}/edit`))
  await signIn(page)
  await expect(page.getByText(/outside JavaScript’s safe range/)).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save version' })).toBeDisabled()
  await expect(page.getByRole('textbox', { name: 'Rule code' })).toHaveCount(0)
})

test('New conversation returns focus to an unsaved Rule field or opens the composer', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 844 })
  await page.goto(workspacePath('/rules/new'))
  await signIn(page)
  const name = page.getByRole('textbox', { name: 'Rule code', exact: true })
  await name.fill('Unsaved rule')
  await expectNewConversationFocusHandoff(page, name)
})

test('discarding a new Rule draft continues the keyboard navigation', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 844 })
  await page.goto(workspacePath('/rules/new'))
  await signIn(page)
  await page.getByRole('textbox', { name: 'Rule code', exact: true }).fill('Unsaved rule')

  await page.keyboard.press('Control+k')
  const palette = page.getByRole('dialog', { name: 'Search and commands' })
  await palette.getByRole('combobox').fill('rules')
  await expect(palette.getByRole('option', { selected: true })).toContainText('Go to Rules')
  await page.keyboard.press('Enter')

  const discard = page.getByRole('dialog', { name: 'Discard your unsaved changes?' })
  await discard.getByRole('button', { name: 'Discard changes', exact: true }).press('Enter')
  await expect(page).toHaveURL(workspacePath('/rules'))
  await expect(page.getByRole('heading', { name: 'Rules', level: 1, exact: true })).toBeFocused()
})

test('browser history between Rule editors keeps the draft or focuses the earlier editor', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 844 })
  const { definition } = await rulesFixture(workspace)
  const first = await workspace.api('/api/hook-rules', 'POST', { definition: { ...definition, name: 'Earlier rule' }, enabled: false })
  await workspace.api('/api/hook-rules', 'POST', { definition: { ...definition, name: 'Later rule' }, enabled: false })
  const firstUrl = workspacePath(`/rules/${first.id}/edit`)
  await page.goto(firstUrl)
  await signIn(page)
  const name = page.getByRole('textbox', { name: 'Rule code', exact: true })
  await expect(name).toHaveValue(/Earlier rule/)
  const back = page.getByRole('link', { name: 'Back to the rules', exact: true })
  await back.click()

  await page.getByRole('button', { name: 'Open Later rule', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Selected rule' }).getByRole('heading', { name: 'Later rule', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(name).toHaveValue(/Later rule/)
  await name.fill('Unsaved version')
  const dialog = page.getByRole('dialog', { name: 'Discard your unsaved changes?' })

  await page.evaluate(() => history.go(-2))
  await dialog.getByRole('button', { name: 'Keep editing' }).press('Enter')
  await expect(name).toHaveValue('Unsaved version')
  await expect(name).toBeFocused()

  await page.evaluate(() => history.go(-2))
  await dialog.getByRole('button', { name: 'Discard changes' }).press('Enter')
  await expect(page).toHaveURL(firstUrl)
  await expect(page.getByRole('heading', { name: 'Earlier rule', exact: true })).toBeFocused()
})

test('a committed creation with an unavailable response keeps later edits for a new version', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const before = new Set((await workspace.api('/api/hook-rules')).rules.map((rule: any) => rule.id))
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  const starter = await editor.inputValue()
  let unavailable = true
  let createdId = ''
  await page.route('**/api/hook-rules', async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    const response = await route.fetch()
    const created = await response.json()
    createdId = created.id
    if (unavailable)
      return route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Creation response unavailable' }) })
    return route.fulfill({ response })
  })
  await editor.fill(starter.replace('My rule', 'First definition'))
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Creation response unavailable' })).toBeVisible()
  expect((await workspace.api(`/api/hook-rules/${createdId}`)).definition.name).toBe('First definition')
  await editor.fill(starter.replace('My rule', 'Latest draft'))
  unavailable = false
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(editor).toHaveValue(/Latest draft/)
  await expect(page.getByText('Your save succeeded. Your later edits are preserved', { exact: false })).toBeVisible()
  expect((await workspace.api('/api/hook-rules')).rules.filter((rule: any) => !before.has(rule.id))).toHaveLength(1)
  await page.getByRole('button', { name: 'Save my draft as the next version', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Latest draft', exact: true })).toBeVisible()
  const saved = await workspace.api(`/api/hook-rules/${createdId}`)
  expect(saved.version).toBe(2)
  expect(saved.definition.name).toBe('Latest draft')
})

test('a rule budget notification link opens its actual rule detail', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: false })
  await page.goto(workspacePath('/rules'))
  await signIn(page)
  await page.goto(workspacePath(`/?rule=${rule.id}`))
  await expect(page).toHaveURL(new RegExp(`/rules\\?rule=${rule.id}$`))
  await expect(page.getByRole('heading', { name: fixture.definition.name, exact: true })).toBeVisible()
})

test('retrying a committed replacement recovers its version without a duplicate write', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: false })
  await useRelayForHttpMocks(page)
  let unavailable = true
  await page.route(`**/api/hook-rules/${rule.id}`, async (route) => {
    if (route.request().method() !== 'PUT')
      return route.continue()
    const response = await route.fetch()
    if (unavailable)
      return route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Replacement response unavailable' }) })
    return route.fulfill({ response })
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await editor.fill((await editor.inputValue()).replace('Support messages', 'Recovered replacement'))
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Replacement response unavailable' })).toBeVisible()
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  unavailable = false
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Recovered replacement', exact: true })).toBeVisible()
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
})
