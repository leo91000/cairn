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
  await page.getByRole('button', { name: 'Use legacy builder' }).click()
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(new RegExp(agent.id))
  await expect(editor).toHaveValue(new RegExp(instanceId))
  const actions = page.locator('details').filter({ has: page.locator('summary', { hasText: /^Actions / }) })
  await actions.locator('summary').click()
  await expect(actions.locator('pre')).toContainText('"inputSchema"')
  await expect(actions.locator('pre')).toContainText('"startAgent"')
  await actions.locator('summary').click()
  const limits = page.locator('details').filter({ has: page.locator('summary', { hasText: 'Limits' }) })
  await limits.locator('summary').click()
  await expect(limits.locator('pre')).toContainText('"maxTriggeringsPerHour"')
  await limits.locator('summary').click()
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
      storeValue("literal", "color", { __v_isRef: true, value: "red" }),
    ]),
  ],
})`
  await editor.fill(code.replace('storeValue("remember"', 'storeValue("support"'))
  await expect(page.getByText(/\/steps\/0\/then\/0\/id/)).toBeVisible()
  await expect(create).toBeDisabled()
  await editor.fill(code)
  await expect(create).toBeEnabled()
  const mirror = page.locator('.rule-editor pre[aria-hidden="true"]')
  await expect(mirror.locator('.hljs-keyword').first()).toHaveText('const')
  await expect(mirror.locator('.hljs-comment')).toHaveText('// Remember the last sender in support.')
  expect(await mirror.textContent()).toBe(code)
  await editor.scrollIntoViewIfNeeded()
  await page.screenshot({ path: info.outputPath('javascript-editor.png') })
  await create.click()
  await expect(page.getByRole('heading', { name: 'Support reminders', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Code', exact: true }).click()
  const entry = (await workspace.api('/api/hook-rules')).rules.find((r: any) => r.name === 'Support reminders')
  const path = `/api/hook-rules/${entry.id}`
  const { code: saved, ...compiled } = (await workspace.api(path)).definition
  expect(saved).toBe(code)
  const source = page.locator('pre').filter({ has: page.locator('.hljs-comment') })
  await expect(source.locator('.hljs-string').first()).toHaveText('"support"')
  expect(await source.textContent()).toBe(code)
  await source.scrollIntoViewIfNeeded()
  await page.screenshot({ path: info.outputPath('javascript-view.png') })
  expect(compiled.steps[0].then[1].action.value.value).toEqual({ __v_isRef: true, value: 'red' })
  await page.getByText('Saved compiled rule', { exact: true }).click()
  const snapshot = page.locator('details[open] > pre').filter({ hasText: 'payload.author' })
  await expect(snapshot).toBeVisible()
  await expect(snapshot.locator('.hljs-attr').first()).toBeVisible()
  expect(JSON.parse(await snapshot.textContent() ?? '')).toEqual(compiled)
  workspace.service.emitHook(instanceId, 'message', { channel: 'support', author: 'alice', content: 'check' }, 'js-rule')
  await expect.poll(async () => (await workspace.api(`${path}/triggerings`)).triggerings[0]?.status, { timeout: 20000 }).toBe('completed')
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(editor).toHaveValue(code)
  await editor.fill(code.replace('cel("payload.author")', 'template("From {{payload.author}}")'))
  await page.getByRole('button', { name: /^Save version \d+$/ }).click()
  await expect.poll(async () => (await workspace.api(path)).version).toBe(2)
  expect((await workspace.api(`${path}/versions`)).versions[1].definition.code).toBe(code)
  await page.getByRole('button', { name: 'Versions', exact: true }).click()
  const original = page.getByRole('region', { name: 'Versions', exact: true }).locator(':scope > article').filter({ hasText: 'Version 1 ·' })
  await original.getByText('View this version’s code', { exact: true }).click()
  await expect(original.locator('.hljs-keyword').first()).toHaveText('const')
  await original.getByText('Saved compiled rule', { exact: true }).click()
  expect(JSON.parse(await original.locator('details details pre').textContent() ?? '')).toEqual(compiled)
})

test('highlighting follows native editing, scroll and composition', async ({ page, workspace }) => {
  await rulesFixture(workspace)
  await page.goto(workspacePath('/rules/new'))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  const mirror = page.locator('.rule-editor pre[aria-hidden="true"]')
  const draft = `// <b>literal</b> & ⏰\n${'\tconst item = 123\n'.repeat(90)}${'x'.repeat(500)}`
  await editor.fill(draft)
  await expect(editor).toHaveCSS('outline-style', 'solid')
  await expect(editor).toHaveCSS('outline-offset', '-2px')
  await expect(mirror.locator('b')).toHaveCount(0)
  expect(await mirror.textContent()).toBe(draft)
  const metrics = (element: Element) => {
    const css = getComputedStyle(element)
    return [css.fontFamily, css.fontSize, css.lineHeight, css.tabSize, css.padding, css.letterSpacing]
  }

  expect(await editor.evaluate(metrics)).toEqual(await mirror.evaluate(metrics))
  await editor.evaluate((field) => {
    field.scrollTop = 90
    field.scrollLeft = 120
  })
  await expect.poll(() => mirror.evaluate((pre) => {
    const rect = pre.getBoundingClientRect()
    const field = pre.nextElementSibling!.getBoundingClientRect()
    return [Math.round(field.x - rect.x), Math.round(field.y - rect.y)]
  })).toEqual([120, 90])
  await editor.dispatchEvent('compositionstart')
  await expect(mirror).toHaveCount(0)
  await editor.dispatchEvent('compositionend')
  await expect(mirror).toHaveCount(1)
  await editor.dispatchEvent('compositionstart')
  await editor.dispatchEvent('change')
  await expect(mirror).toHaveCount(1)
  await editor.fill('const n = 1')
  await editor.evaluate((field: HTMLTextAreaElement) => field.setSelectionRange(6, 7))
  await editor.press('x')
  await expect(mirror).toHaveText('const x = 1')
  await editor.press('End')
  await editor.press('2')
  await expect(mirror.locator('.hljs-number')).toHaveText('12')
  await editor.press('Control+z')
  await expect(editor).toHaveValue('const x = 1')
})

test('highlighting keeps native text for dense, null-containing and oversized drafts', async ({ page, workspace }) => {
  await rulesFixture(workspace)
  await page.goto(workspacePath('/rules/new'))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  const mirror = page.locator('.rule-editor pre[aria-hidden="true"]')

  // Check the actual click target near the right edge at fractional zoom.
  await editor.evaluate((field) => {
    field.parentElement!.style.zoom = '0.9'
  })
  const highlighted = `const values = [${'1000000000,'.repeat(21)}]; // END`
  await editor.fill(highlighted)
  await editor.scrollIntoViewIfNeeded()
  await editor.evaluate((field) => {
    field.scrollLeft = field.scrollWidth
  })
  await expect.poll(() => mirror.evaluate((pre) => {
    const field = pre.nextElementSibling!
    const shift = new DOMMatrixReadOnly(getComputedStyle(pre).transform).m41
    return Math.abs(shift + field.scrollLeft)
  })).toBeLessThan(1)
  const end = await mirror.locator('.hljs-comment').evaluate((comment) => {
    const range = document.createRange()
    range.selectNodeContents(comment)
    range.setStart(comment.firstChild!, 3)
    const rect = range.getBoundingClientRect()
    return { x: rect.x, y: rect.y + rect.height / 2 }
  })
  await page.mouse.click(end.x + 1, end.y)
  expect(await editor.evaluate((field: HTMLTextAreaElement) => field.selectionStart)).toBe(highlighted.length - 3)

  // Both the 255-character case and the much longer generated line drifted.
  for (const count of [115, 2500]) {
    const dense = `const values = [${'1,'.repeat(count)}]; // END`
    await editor.fill(dense)
    await editor.evaluate((field: HTMLTextAreaElement) => {
      field.setSelectionRange(field.value.length - 3, field.value.length)
      field.scrollLeft = field.scrollWidth
    })
    expect(await editor.evaluate((field: HTMLTextAreaElement) =>
      field.value.slice(field.selectionStart, field.selectionEnd))).toBe('END')
    await expect(mirror).toHaveCount(0)
    expect(await editor.evaluate(el => getComputedStyle(el).color)).not.toBe('rgba(0, 0, 0, 0)')
  }

  const literal = 'const value = \'x\0y\''
  await editor.fill(literal)
  await expect(editor).toHaveValue(literal)
  await expect(mirror).toHaveCount(0)
  await editor.fill('const n = 2')
  await expect(mirror.locator('.hljs-number')).toHaveText('2')

  const large = `//${'x'.repeat(247)}\n`.repeat(257)
  await editor.fill(large)
  await expect(mirror).toHaveCount(0)
  await expect(editor).toHaveValue(large)
  expect(await editor.evaluate(el => getComputedStyle(el).color)).not.toBe('rgba(0, 0, 0, 0)')
})

test('a stale agent or plugin selection cannot silently enable a fallback', async ({ page, workspace }) => {
  await rulesFixture(workspace)
  await page.goto(workspacePath('/rules/new?agent=missing&instance=stale'))
  await signIn(page)
  await page.getByRole('button', { name: 'Use legacy builder' }).click()
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(/requested agent is unavailable/)
  expect(await editor.inputValue()).toContain('const agent = ""')
  expect(await editor.inputValue()).toContain('plugin("stale", "")')
  await expect(page.getByRole('button', { name: 'Create rule', exact: true })).toBeDisabled()
})

test('loads older versions by cursor without replacing newer versions', async ({ page, workspace }) => {
  const { definition } = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: false })
  const path = `/api/hook-rules/${rule.id}/versions`
  const [version] = (await workspace.api(path)).versions
  const code = 'const value = \'x\0y\''
  const windows = '// Windows\r\nreturn rule({})'
  const older = { ...version, definition: { ...version.definition, code } }
  const newer = { ...version, version: 2, definition: { ...version.definition, code: windows } }
  await useRelayForHttpMocks(page)
  await page.route(`**${path}*`, async (route) => {
    const cursor = new URL(route.request().url()).searchParams.get('cursor')
    const json = cursor === '1' ? { versions: [older] } : { versions: [newer], nextCursor: '1' }
    await route.fulfill({ json })
  })
  await page.goto(workspacePath(`/rules?rule=${rule.id}`))
  await signIn(page)
  await page.getByRole('button', { name: 'Versions', exact: true }).click()
  const more = page.getByRole('button', { name: 'Load older versions' })
  await more.click()
  await expect(more).toHaveCount(0)
  await expect(page.getByText('Version 2', { exact: false })).toBeVisible()
  await expect(page.getByText('Version 1', { exact: false }).filter({ hasText: 'saved' })).toBeVisible()
  const versions = page.getByRole('region', { name: 'Versions', exact: true }).locator(':scope > article')
  for (const [index, source] of [windows, code].entries()) {
    const article = versions.nth(index)
    await article.getByText('View this version’s code', { exact: true }).click()
    expect(await article.locator('pre').first().textContent()).toBe(source)
  }
})

test('legacy rules remain editable without losing nested typed values', async ({ page, workspace }) => {
  const { definition } = await rulesFixture(workspace)
  const original = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: false })
  await page.goto(workspacePath(`/rules/${original.id}/edit`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(/^return rule\(/)
  await page.getByRole('button', { name: /^Save version \d+$/ }).click()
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
  await page.getByRole('button', { name: /^Save version \d+$/ }).click()
  const path = `/api/hook-rules/${original.id}`
  await expect.poll(async () => (await workspace.api(path)).version).toBe(2)
  expect((await workspace.api(path)).definition.steps).toEqual(steps)
})

test('Clock rules can save decimals expanded by browser JSON serialization', async ({ page, workspace }) => {
  const { agent } = await rulesFixture(workspace)
  await page.goto(workspacePath(`/rules/new?agent=${agent.id}`))
  await signIn(page)
  await page.getByRole('button', { name: 'Use legacy builder' }).click()
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await editor.fill(`return rule({
    name: "Small decimals",
    executionAgentId: "${agent.id}",
    trigger: clock("0 9 * * *"),
    steps: Array.from({ length: 20 }, (_, i) =>
      storeValue("s" + i, "data" + i, Array(3100).fill(1e-6))),
  })`)
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Small decimals', exact: true })).toBeVisible()
  const entry = (await workspace.api('/api/hook-rules')).rules.find((r: any) => r.name === 'Small decimals')
  const { definition } = await workspace.api(`/api/hook-rules/${entry.id}`)
  expect(JSON.stringify(definition).length).toBeGreaterThan(540_000)
  expect(definition.steps[19].action.value.value[3099]).toBe(1e-6)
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
  await expect(page.getByRole('button', { name: /^Save version \d+$/ })).toBeDisabled()
  await expect(page.getByRole('textbox', { name: 'Rule code' })).toHaveCount(0)
  await page.getByRole('link', { name: 'Back to the rules', exact: true }).click()
  await expect(page).toHaveURL(workspacePath(`/rules?rule=${original.id}`))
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

  await page.getByRole('link', { name: 'Later rule', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Selected rule' }).getByRole('heading', { name: 'Later rule', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(name).toHaveValue(/Later rule/)
  await name.fill('Unsaved version')
  const dialog = page.getByRole('dialog', { name: 'Discard your unsaved changes?' })

  await page.evaluate(() => history.go(-3))
  await dialog.getByRole('button', { name: 'Keep editing' }).press('Enter')
  await expect(name).toHaveValue('Unsaved version')
  await expect(name).toBeFocused()

  await page.evaluate(() => history.go(-3))
  await dialog.getByRole('button', { name: 'Discard changes' }).press('Enter')
  await expect(page).toHaveURL(firstUrl)
  await expect(page.getByRole('heading', { name: 'Earlier rule', exact: true })).toBeFocused()
})

test('retrying an uncommitted creation enables only the corrected rule', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}`))
  await signIn(page)
  await page.getByRole('button', { name: 'Use legacy builder' }).click()
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  const starter = await editor.inputValue()
  const create = page.getByRole('button', { name: 'Create rule', exact: true })
  const ids: string[] = []
  await page.route('**/api/hook-rules', async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    ids.push(route.request().postDataJSON().creationId)
    if (ids.length === 1)
      return route.fulfill({ status: 502, json: { error: 'Worker unavailable' } })
    return route.continue()
  })
  await editor.fill(starter.replace('My rule', 'Stale draft'))
  await create.click()
  await expect(page.getByRole('alert').filter({ hasText: 'Worker unavailable' })).toBeVisible()
  await editor.fill(starter.replace('My rule', 'Corrected draft'))
  await create.click()
  await expect(page.getByRole('heading', { name: 'Corrected draft', exact: true })).toBeVisible()
  expect(ids).toEqual([ids[0], ids[0]])
  const saved = await workspace.api(`/api/hook-rules/${ids[0]}`)
  expect(saved.version).toBe(1)
  expect(saved.definition.name).toBe('Corrected draft')
})

test('a committed creation with an unavailable response keeps later edits for a new version', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const before = new Set((await workspace.api('/api/hook-rules')).rules.map((rule: any) => rule.id))
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}`))
  await signIn(page)
  await page.getByRole('button', { name: 'Use legacy builder' }).click()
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
  const at = Date.now() + 10_000
  const once = starter.replace('clock("0 9 * * *", "UTC")', `once(${at})`)
  await editor.fill(once.replace('My rule', 'First definition'))
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Creation response unavailable' })).toBeVisible()
  const first = await workspace.api(`/api/hook-rules/${createdId}`)
  expect(first.definition.name).toBe('First definition')
  expect(first.definition.trigger.at).toBe(at)
  await expect.poll(() => Date.now(), { timeout: 15_000 }).toBeGreaterThan(at)
  await editor.fill(once.replace('My rule', 'Latest draft'))
  await expect(page.getByRole('button', { name: 'Create rule', exact: true })).toBeEnabled()
  unavailable = false
  const recoveredCheck = page.waitForRequest(request =>
    request.url().endsWith('/api/hook-rules/validate') && request.postDataJSON()?.ruleId === createdId)
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  expect((await recoveredCheck).postDataJSON().code).toContain('Latest draft')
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
  await page.getByRole('button', { name: /^Save version \d+$/ }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Replacement response unavailable' })).toBeVisible()
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  unavailable = false
  await page.getByRole('button', { name: /^Save version \d+$/ }).click()
  await expect(page.getByRole('heading', { name: 'Recovered replacement', exact: true })).toBeVisible()
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
})

test('the default handler uses real event data and saves its settings separately', async ({ page, workspace }) => {
  const { agent, instanceId } = await rulesFixture(workspace)
  await page.goto(workspacePath(`/rules/new?agent=${agent.id}&instance=${instanceId}`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(/await cairn.storeValue/)
  await editor.fill('await cairn.sto')
  await page.getByRole('button', { name: 'storeValue()', exact: true }).click()
  await expect(editor).toHaveValue('await cairn.storeValue()')
  await page.getByLabel('Name', { exact: true }).fill('Event handler')
  const code = 'if (payload.channel === "support") await cairn.storeValue("sender", payload.author)'
  await editor.fill(code)
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Event handler', exact: true })).toBeVisible()
  const rule = (await workspace.api('/api/hook-rules')).rules.find((r: any) => r.name === 'Event handler')
  const path = `/api/hook-rules/${rule.id}`
  expect((await workspace.api(path)).definition).toMatchObject({ code, handler: { tools: [] }, steps: [] })
  workspace.service.emitHook(instanceId, 'message', { channel: 'support', author: 'alice', content: 'check' }, 'handler')
  await expect.poll(async () => (await workspace.api(`${path}/triggerings`)).triggerings[0]?.status, { timeout: 20000 }).toBe('completed')
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(editor).toHaveValue(code)
  await expect(page.getByLabel('Name', { exact: true })).toHaveValue('Event handler')
})

test('a new rule is tried on recent events before it exists', async ({ page, workspace }, info) => {
  const { agent, instanceId } = await rulesFixture(workspace)
  workspace.service.emitHook(instanceId, 'message', { channel: 'support', author: 'bob', content: 'Lunch?' }, 'trial-bob')
  workspace.service.emitHook(instanceId, 'message', { channel: 'support', author: 'alice', content: 'The site is down' }, 'trial-alice')
  const conversations = (await workspace.api('/api/chats')).length
  await page.goto(workspacePath(`/rules/new?agent=${agent.id}&instance=${instanceId}`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(/await cairn.storeValue/)
  await page.getByLabel('Name', { exact: true }).fill('Triage')
  await editor.fill(`if (payload.author === 'alice') await cairn.startAgent({ prompt: 'Look at: ' + payload.content })`)
  const trial = page.getByRole('region', { name: 'Try it', exact: true })
  const attempt = trial.getByRole('button', { name: 'Try recent events', exact: true })
  await expect(attempt).toBeEnabled()
  await attempt.press('Enter')
  const results = trial.getByRole('list', { name: 'What it would do' }).locator(':scope > li')
  await expect(results.filter({ hasText: 'The site is down' })).toContainText('Start a conversation with Support assistant')
  await expect(results.filter({ hasText: 'Lunch?' })).toContainText('It would do nothing')
  const again = trial.getByRole('button', { name: 'Try again', exact: true })
  await expect(again).toBeFocused()
  await expect(trial.getByRole('status')).toHaveText('2 events tried')

  await results.filter({ hasText: 'The site is down' }).locator('summary').first().click()
  await expect(trial.getByText('Look at: The site is down', { exact: true })).toBeVisible()

  // A newer event takes the first place: the opened one does not hand it its details.
  workspace.service.emitHook(instanceId, 'message', { channel: 'support', author: 'alice', content: 'Still down' }, 'trial-later')
  await again.click()
  await expect(results).toHaveCount(3)
  await expect(trial.getByText(/^Look at:/).filter({ visible: true })).toHaveCount(0)
  await results.filter({ hasText: 'The site is down' }).locator('summary').first().click()
  await trial.scrollIntoViewIfNeeded()
  await page.screenshot({ path: info.outputPath('rule-trial.png') })
  expect((await workspace.api('/api/chats')).length).toBe(conversations)
  expect((await workspace.api('/api/hook-rules')).rules.some((rule: any) => rule.name === 'Triage')).toBe(false)

  // Another version of the code needs another try; one with a problem cannot be tried.
  await editor.fill(`await cairn.startAgent({ prompt: `)
  await expect(results).toHaveCount(0)
  await expect(attempt).toBeDisabled()
  await editor.fill(`if (payload.author === 'nobody') await cairn.startAgent({ prompt: 'Go' })`)
  await expect(attempt).toBeEnabled()
  await attempt.click()
  await expect(results.first()).toContainText('It would do nothing')

  // One that fails still tells what it would have done before.
  await editor.fill(`await cairn.startAgent({ prompt: 'Go' }); throw new Error('Nobody is on call')`)
  await expect(results).toHaveCount(0)
  await attempt.click()
  await expect(results.first()).toContainText('It would fail')
  await results.first().locator('summary').first().click()
  await expect(results.first()).toContainText('Nobody is on call')
  await expect(results.first()).toContainText('Start a conversation with Support assistant')
  await editor.fill(`if (payload.author === 'nobody') await cairn.startAgent({ prompt: 'Go' })`)
  await expect(results).toHaveCount(0)

  // Also from the page of a rule, a disabled one included.
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Triage', exact: true })).toBeVisible()
  await attempt.click()
  await expect(results.first()).toContainText('It would do nothing')
  await page.setViewportSize({ width: 390, height: 844 })
  await trial.scrollIntoViewIfNeeded()
  await page.screenshot({ path: info.outputPath('rule-trial-phone.png') })
})

test('the settings fields save with the code and Discard returns to the saved version', async ({ page, workspace }) => {
  const { agent, instanceId } = await rulesFixture(workspace)
  const code = 'await cairn.storeValue("sender", payload.author)'
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath(`/rules/new?agent=${agent.id}&instance=${instanceId}`))
  await signIn(page)
  const editor = page.getByRole('textbox', { name: 'Rule code' })
  await expect(editor).toHaveValue(/await cairn.storeValue/)
  await expect.poll(async () => (await editor.boundingBox())?.height).toBeGreaterThan(200)
  await editor.fill(code)
  await page.getByLabel('Name', { exact: true }).fill('Field settings')
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Field settings', exact: true })).toBeVisible()
  const rule = (await workspace.api('/api/hook-rules')).rules.find((r: any) => r.name === 'Field settings')

  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await expect(editor).toHaveValue(code)
  await expect(page.locator('[data-changed-lines]')).toHaveCount(0)
  await editor.fill(`// Keep the sender.\n${code}`)
  await expect(page.locator('[data-changed-lines]')).toHaveCount(1)
  await page.getByLabel('Runs an hour', { exact: true }).fill('7')
  await page.getByRole('button', { name: 'Discard', exact: true }).click()
  await page.getByRole('dialog', { name: 'Discard your unsaved changes?' }).getByRole('button', { name: 'Discard changes', exact: true }).click()
  await expect(editor).toHaveValue(code)
  await expect(page.getByLabel('Runs an hour', { exact: true })).not.toHaveValue('7')
  await expect(page.locator('[data-changed-lines]')).toHaveCount(0)

  await page.getByLabel('Runs an hour', { exact: true }).fill('')
  await expect(page.getByRole('alert')).toHaveText('Enter whole numbers for the hourly limits.')
  await expect(page.getByLabel('Runs an hour', { exact: true })).toHaveValue('')
  await expect(page.getByRole('button', { name: 'Save version 2', exact: true })).toBeDisabled()
  await page.getByLabel('Runs an hour', { exact: true }).fill('7')
  await page.getByRole('combobox', { name: 'When', exact: true }).selectOption('clock')
  // The schedule fields follow the trigger typed under Advanced, even back to a value they wrote.
  const cron = page.getByLabel('Cron (five fields)', { exact: true })
  const trigger = page.getByLabel('Trigger (JSON)', { exact: true })
  await cron.fill('0 10 * * *')
  await page.getByText('Advanced', { exact: true }).click()
  const written = await trigger.inputValue()
  expect(written).toContain('0 10 * * *')
  await trigger.fill(written.replace('0 10', '0 1'))
  await expect(cron).toHaveValue('0 1 * * *')
  // A schedule may leave its time zone to the installation's default.
  await trigger.fill('{"type":"clock","cron":"0 8 * * *"}')
  await expect(cron).toHaveValue('0 8 * * *')
  await expect(page.getByRole('textbox', { name: /time zone/i })).toHaveValue('Europe/Paris')
  await trigger.fill(written)
  await expect(cron).toHaveValue('0 10 * * *')
  await page.getByRole('button', { name: 'Save version 2', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).definition).toMatchObject({
    code,
    trigger: { type: 'clock', cron: '0 10 * * *' },
    limits: { triggeringsPerHour: 7 },
  })
})

test('a request the reader takes back stays until a conversation receives it', async ({ page, workspace }) => {
  const { definition } = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...definition,
      name: 'Kept request',
      description: 'First line.\nSecond line.',
      code: 'await cairn.storeValue("a", 1)',
      handler: { tools: [] },
      steps: [],
    },
    enabled: true,
  })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  const description = page.getByLabel('Description', { exact: true })
  await expect(description).toHaveValue('First line.\nSecond line.')
  await description.fill('First line.\nSecond line. Third.')

  const ask = page.getByRole('textbox', { name: 'Ask for a change to this rule', exact: true })
  await ask.fill('Only on weekdays')
  await ask.press('Enter')
  await page.getByRole('dialog', { name: 'Discard your unsaved changes?' }).getByRole('button', { name: 'Keep editing', exact: true }).click()
  await page.getByRole('button', { name: 'Save version 2', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).definition.description).toBe('First line.\nSecond line. Third.')
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(ask).toHaveValue('Only on weekdays')
})
