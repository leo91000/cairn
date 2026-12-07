import type { Page } from '@playwright/test'
import type { Workspace } from './fixtures'
import {
  expect,
  signIn,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectNewConversationFocusHandoff } from './navigation'
import {
  nullableOptionsRulesFixture,
  referencedToolRulesFixture,
  rulesFixture,
  scalarRulesFixture,
  untypedTextRulesFixture,
} from './rules-fixture'

// A new rule starts from an empty node: its event is chosen from the picker.
async function chooseStart(page: Page, title: string) {
  await page.getByRole('button', { name: 'Choose what starts the rule', exact: true }).click()
  await page.getByRole('dialog', { name: 'What starts the rule?', exact: true }).getByRole('button', { name: new RegExp(`^${title}`) }).first().click()
}

test('nullable nested options preserve null, omitted and false states through execution', async ({ page, workspace }) => {
  const fixture = await nullableOptionsRulesFixture(workspace)
  const call = fixture.definition.steps[0].then[0]
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: { ...fixture.definition, steps: [{ ...call, action: { ...call.action, input: { ...call.action.input, options: { type: 'literal', value: { notify: null } } } } }] },
    enabled: true,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  const open = async () => page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true }).click()
  let previousTriggering: string | undefined
  const save = async (version: number, options: any, policy: string) => {
    await page.getByRole('button', { name: 'Close the step', exact: true }).click()
    await page.getByRole('button', { name: 'Save version', exact: true }).click()
    await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(version)
    expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].action.input.options).toEqual({ type: 'literal', value: options })
    workspace.service.emitHook(fixture.instanceId, 'message', { author: 'alice', channel: 'support', content: 'State check' }, `option-state-${version}`)
    let triggering: any
    await expect.poll(async () => {
      triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
      return triggering?.id !== previousTriggering ? triggering?.status : 'previous'
    }).toBe('completed')
    const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
    previousTriggering = triggering.id
    expect(JSON.stringify(history.steps[0].result)).toContain(policy)
    await page.getByRole('button', { name: 'Edit', exact: true }).click()
    await open()
  }

  await open()
  await expect(page.getByText('No value (null)', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'No', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Add field Style', exact: true }).click()
  await page.getByRole('combobox', { name: 'Options: Style', exact: true }).selectOption('emphasis')
  await save(2, { notify: null, style: 'emphasis' }, 'inherit')
  await page.getByRole('button', { name: 'Set a value for Options: Notify the channel', exact: true }).click()
  await expect(page.getByRole('button', { name: 'No', exact: true })).toHaveAttribute('aria-pressed', 'true')
  await save(3, { notify: false, style: 'emphasis' }, 'disabled')
  await page.getByRole('button', { name: 'Remove field Notify the channel', exact: true }).click()
  await save(4, { style: 'emphasis' }, 'inherit')
  await page.getByRole('button', { name: 'Add field Notify the channel', exact: true }).click()
  await expect(page.getByText('No value (null)', { exact: true })).toBeVisible()
})

for (const kind of ['boolean', 'text'] as const) {
  test(`a constant mode round trip keeps its saved ${kind} value`, async ({ page, workspace }) => {
    const fixture = await (kind === 'boolean' ? scalarRulesFixture(workspace, 'boolean') : rulesFixture(workspace))
    const call = fixture.definition.steps[0].then?.[0]
    const step = kind === 'boolean'
      ? {
          type: 'if',
          id: 'constant',
          condition: {
            type: 'compare',
            left: { type: 'formula', expression: 'payload.first' },
            operator: 'equals',
            right: { type: 'literal', value: false },
          },
          then: [],
          otherwise: [],
        }
      : { ...call, label: 'Constant text', action: { ...call.action, input: { ...call.action.input, text: { type: 'literal', value: 'fixed' } } } }
    const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, steps: [step] }, enabled: false })
    await page.goto(workspacePath(`/rules/${rule.id}/edit`))
    await signIn(page)
    await page.getByRole('button', { name: kind === 'boolean' ? 'Edit constant' : 'Edit Constant text', exact: true }).click()
    const modes = page.getByRole('group', { name: kind === 'boolean' ? 'How to fill Value' : 'How to fill Message', exact: true })
    await modes.getByRole('button', { name: 'ƒ', exact: true }).click()
    await modes.getByRole('button', { name: 'Value', exact: true }).click()
    if (kind === 'boolean')
      await expect(page.getByRole('button', { name: 'No', exact: true })).toHaveAttribute('aria-pressed', 'true')
    else
      await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('fixed')
    await page.getByRole('button', { name: 'Close the step', exact: true }).click()
    await page.getByRole('button', { name: 'Save version', exact: true }).click()
    await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
    const saved = (await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0]
    expect(kind === 'boolean' ? saved.condition.right : saved.action.input.text).toEqual({ type: 'literal', value: kind === 'boolean' ? false : 'fixed' })
  })
}

for (const kind of ['stored JSON', 'schema JSON', 'number'] as const) {
  test(`an invalid literal draft blocks saving and survives closing its step (${kind})`, async ({ page, workspace }) => {
    const numeric = kind === 'number'
    const fixture = await (kind === 'schema JSON' ? untypedTextRulesFixture(workspace) : numeric ? scalarRulesFixture(workspace, 'integer') : rulesFixture(workspace))
    const call = fixture.definition.steps[0].then?.[0]
    const step = kind === 'schema JSON'
      ? { ...call, label: 'Syntax check', action: { ...call.action, input: { ...call.action.input, text: { type: 'literal', value: 'hello' } } } }
      : numeric
        ? {
            type: 'if',
            id: 'syntax',
            condition: {
              type: 'compare',
              left: { type: 'formula', expression: 'payload.first' },
              operator: 'greaterThan',
              right: { type: 'literal', value: 1 },
            },
            then: [],
            otherwise: [],
          }
        : {
            type: 'action',
            id: 'syntax',
            label: 'Syntax check',
            action: {
              type: 'storeValue',
              scope: 'rule',
              name: 'last',
              value: { type: 'literal', value: { count: 1 } },
            },
          }
    const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, steps: [step] }, enabled: false })
    await page.goto(workspacePath(`/rules/${rule.id}/edit`))
    await signIn(page)
    const open = () => page.getByRole('button', { name: numeric ? 'Edit syntax' : 'Edit Syntax check', exact: true }).click()
    await open()
    const field = page.getByRole('textbox', { name: kind === 'schema JSON' ? 'Message (JSON)' : 'Value', exact: true })
    const raw = numeric ? '1.5e' : '{"count":'
    await field.fill(raw)
    if (numeric) {
      await page.getByRole('combobox', { name: 'Test', exact: true }).selectOption('lessThan')
      await page.getByRole('textbox', { name: 'Field', exact: true }).fill('payload.first + 0')
      await expect(field).toHaveValue(raw)
    }

    await expect(page.getByRole('button', { name: 'Save version', exact: true })).toBeDisabled()
    await page.getByRole('button', { name: 'Close the step', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Save version', exact: true })).toBeDisabled()
    expect((await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(1)
    await open()
    await expect(field).toHaveValue(raw)
    // An intentionally quoted JSON string is valid and must not keep the syntax marker.
    const fixed = numeric ? '150' : JSON.stringify(raw)
    await field.fill(fixed)
    await page.getByRole('button', { name: 'Close the step', exact: true }).click()
    await page.getByRole('button', { name: 'Save version', exact: true }).click()
    await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
    const saved = (await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0]
    const value = kind === 'schema JSON' ? saved.action.input.text : numeric ? saved.condition.right : saved.action.value
    expect(value).toEqual({ type: 'literal', value: numeric ? 150 : raw })
  })
}

test('starting an agent associates the event author and clears optional values', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      name: 'Conversation authors',
      steps: [{
        type: 'action',
        id: 'start',
        label: 'Start a conversation',
        action: {
          type: 'startAgent',
          agentId: fixture.agent.id,
          prompt: { type: 'template', text: 'Answer this message.' },
          key: { type: 'template', text: 'support:{{payload.channel}}' },
        },
      }],
    },
    enabled: false,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit Start a conversation', exact: true }).click()
  await page.getByRole('textbox', { name: 'External author (optional)', exact: true }).fill('payload.author')
  await page.getByRole('combobox', { name: 'When the key already has a conversation', exact: true }).selectOption('steer')
  await page.getByRole('textbox', { name: 'Deduplication key (optional)', exact: true }).fill('{{payload.channel}}:1')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await expect(page.getByText(/or steer its conversation/).first()).toBeVisible()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].action.author).toEqual({ type: 'formula', expression: 'payload.author' })
  expect(saved.definition.steps[0].action.ifBound).toBe('steer')
  expect(saved.definition.steps[0].action.deduplicationKey).toEqual({ type: 'template', text: '{{payload.channel}}:1' })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await page.getByRole('button', { name: 'Edit Start a conversation', exact: true }).click()
  await page.getByRole('textbox', { name: 'External author (optional)', exact: true }).fill('')
  await page.getByRole('textbox', { name: 'Conversation key (optional)', exact: true }).fill('')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(3)
  const cleared = (await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].action
  expect(cleared.author ?? null).toBeNull()
  expect(cleared.key ?? null).toBeNull()
  expect(cleared.ifBound ?? null).toBeNull()
  expect(cleared.deduplicationKey ?? null).toBeNull()
})

for (const free of [false, true]) {
  test(`${free ? 'free ' : ''}schema text selection is replaced by a variable and the saved message executes`, async ({ page, workspace }) => {
    const fixture = await (free ? untypedTextRulesFixture(workspace) : rulesFixture(workspace))
    const call = fixture.definition.steps[0].then[0]
    const rule = await workspace.api('/api/hook-rules', 'POST', {
      definition: { ...fixture.definition, name: 'Selected message text', steps: [{ ...call, action: { ...call.action, input: { ...call.action.input, text: { type: 'literal', value: 'Hello Alice!' } } } }] },
      enabled: true,
    })
    await page.goto(workspacePath(`/rules/${rule.id}/edit`))
    await signIn(page)
    await page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true }).click()
    const message = page.getByRole('textbox', { name: free ? 'Message (JSON)' : 'Message', exact: true })
    await expect(message).toHaveValue(free ? JSON.stringify('Hello Alice!') : 'Hello Alice!')
    await message.evaluate((element: HTMLInputElement | HTMLTextAreaElement, offset: number) => {
      element.focus()
      element.setSelectionRange(6 + offset, 11 + offset)
    }, free ? 1 : 0)
    await page.getByRole('button', { name: 'Insert a variable into Message', exact: true }).click()
    await page.getByRole('dialog', { name: 'Variables for Message', exact: true }).getByRole('button').filter({ has: page.getByText('author', { exact: true }) }).click()
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Hello {{payload.author}}!')
    await page.getByRole('button', { name: 'Close the step', exact: true }).click()
    await page.getByRole('button', { name: 'Save version', exact: true }).click()
    await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
    expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].action.input.text).toEqual({ type: 'template', text: 'Hello {{payload.author}}!' })
    workspace.service.emitHook(fixture.instanceId, 'message', { author: 'alice', channel: 'support', content: 'Selection' }, 'selected-message')
    let triggering: any
    await expect.poll(async () => {
      triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
      return triggering?.status
    }).toBe('completed')
    const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
    expect(JSON.stringify(history.steps[0].result)).toContain('Hello alice!')
  })
}

test('editing a literal list loop keeps list semantics through execution', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      name: 'Constant list',
      steps: [{
        type: 'forEach',
        id: 'numbers',
        items: { type: 'literal', value: [1, 2] },
        itemName: 'entry',
        body: [{
          type: 'action',
          id: 'last',
          action: {
            type: 'storeValue',
            scope: 'rule',
            name: 'latest',
            value: { type: 'formula', expression: 'entry' },
          },
        }],
      }],
    },
    enabled: true,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit numbers', exact: true }).click()
  const items = page.getByRole('textbox', { name: 'List to go through', exact: true })
  await expect(items).toHaveValue('[1,2]')
  await items.fill('[1,3]')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].items).toEqual({ type: 'formula', expression: '[1,3]' })
  workspace.service.emitHook(fixture.instanceId, 'message', { author: 'alice', channel: 'support', content: 'Iterate this list' }, 'constant-list')
  let triggering: any
  await expect.poll(async () => {
    triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
    return triggering?.status
  }).toBe('completed')
  const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
  expect(history.steps.filter((step: any) => step.nodeId === 'last').map((step: any) => step.result)).toEqual([1, 3])
})

for (const composed of [false, true]) {
  test(`a tool with a ${composed ? 'composed' : 'referenced'} root schema exposes its fields and executes the saved values`, async ({ page, workspace }) => {
    const fixture = await referencedToolRulesFixture(workspace, composed)
    const rule = await workspace.api('/api/hook-rules', 'POST', {
      definition: {
        ...fixture.definition,
        name: 'Referenced tool input',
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
      enabled: true,
    })
    await page.goto(workspacePath(`/rules/${rule.id}/edit`))
    await signIn(page)
    await page.getByRole('button', { name: 'Add a step here', exact: true }).last().click()
    await page.getByRole('menuitem', { name: /Call a plugin tool/ }).click()
    await page.getByRole('textbox', { name: 'Channel', exact: true }).fill('support')
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('From the referenced schema')
    await page.getByRole('button', { name: 'Close the step', exact: true }).click()
    await page.getByRole('button', { name: 'Save version', exact: true }).click()
    await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
    const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
    const call = saved.definition.steps.find((node: any) => node.type === 'action' && node.action.type === 'callTool')
    expect(call.action.input.text).toEqual({ type: 'literal', value: 'From the referenced schema' })
    workspace.service.emitHook(fixture.instanceId, 'message', { author: 'alice', channel: 'support', content: 'Root schema event' }, 'root-schema-event')
    let triggering: any
    await expect.poll(async () => {
      triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
      return triggering?.status
    }).toBe('completed')
    const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
    expect(history.steps.some((step: any) => step.nodeId === call.id && step.status === 'completed' && JSON.stringify(step.result ?? null).includes('From the referenced schema'))).toBe(true)
  })
}

for (const type of ['integer', 'boolean'] as const) {
  test(`a newly added comparison types its first ${type} event field and executes`, async ({ page, workspace }) => {
    const fixture = await scalarRulesFixture(workspace, type)
    const expected = type === 'integer' ? 5 : true
    const rule = await workspace.api('/api/hook-rules', 'POST', {
      definition: {
        ...fixture.definition,
        name: `First ${type} field`,
        steps: [{
          type: 'if',
          id: 'check',
          condition: { type: 'formula', expression: 'true' },
          then: [{
            type: 'action',
            id: 'matched',
            action: {
              type: 'storeValue',
              scope: 'rule',
              name: 'matched',
              value: { type: 'literal', value: true },
            },
          }],
          otherwise: [],
        }],
      },
      enabled: true,
    })
    await page.goto(workspacePath(`/rules/${rule.id}/edit`))
    await signIn(page)
    await page.getByRole('button', { name: 'Edit check', exact: true }).click()
    await page.getByRole('button', { name: 'Add a condition', exact: true }).click()
    await page.getByRole('menuitem', { name: 'Compare a field', exact: false }).click()
    if (type === 'integer')
      await page.getByRole('textbox', { name: 'Value', exact: true }).fill('5')
    else
      await page.getByRole('button', { name: 'Yes', exact: true }).click()
    await page.getByRole('button', { name: 'Close the step', exact: true }).click()
    await page.getByRole('button', { name: 'Save version', exact: true }).click()
    await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
    const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
    expect(saved.definition.steps[0].condition.conditions[1].right).toEqual({ type: 'literal', value: expected })
    workspace.service.emitHook(fixture.instanceId, 'message', { first: expected }, `first-${type}`)
    let triggering: any
    await expect.poll(async () => {
      triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
      return triggering?.status
    }).toBe('completed')
    const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
    expect(history.steps.some((step: any) => step.nodeId === 'matched' && step.status === 'completed')).toBe(true)
  })
}

test('variable insertion keeps numeric and boolean comparisons as formulas', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      steps: [{
        type: 'if',
        id: 'typed',
        condition: {
          type: 'all',
          conditions: [
            {
              type: 'compare',
              left: { type: 'formula', expression: 'payload.count' },
              operator: 'equals',
              right: { type: 'literal', value: 0 },
            },
            {
              type: 'compare',
              left: { type: 'formula', expression: 'payload.approved' },
              operator: 'equals',
              right: { type: 'literal', value: false },
            },
          ],
        },
        then: fixture.definition.steps,
        otherwise: [],
      }],
    },
    enabled: true,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit typed', exact: true }).click()
  for (const [index, name] of ['count', 'approved'].entries()) {
    await page.getByRole('button', { name: 'Insert a variable into Value', exact: true }).nth(index).click()
    await page.getByRole('dialog', { name: 'Variables for Value', exact: true }).getByRole('button').filter({ has: page.getByText(name, { exact: true }) }).click()
  }

  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].condition.conditions.map((entry: any) => entry.right)).toEqual([
    { type: 'formula', expression: 'payload.count' },
    { type: 'formula', expression: 'payload.approved' },
  ])
  workspace.service.emitHook(fixture.instanceId, 'message', {
    count: 8,
    approved: true,
    author: 'alice',
    channel: 'support',
    content: 'Typed variables',
  }, 'typed-variables')
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]?.status).toBe('completed')
})

test('formula conditions insert a variable at the caret and keep surrounding expression', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      steps: [{
        type: 'if',
        id: 'formula',
        condition: { type: 'formula', expression: 'payload.count > 0 && true' },
        then: [],
        otherwise: [],
      }],
    },
    enabled: false,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit formula', exact: true }).click()
  const expression = page.getByRole('textbox', { name: 'Formula (true or false)', exact: true })
  await expression.fill('payload.count >  && true')
  await expression.evaluate((element: HTMLTextAreaElement) => element.setSelectionRange(16, 16))
  await page.getByRole('button', { name: 'Insert a variable into Formula (true or false)', exact: true }).click()
  await page.getByRole('dialog', { name: 'Variables for Formula (true or false)', exact: true }).getByRole('button').filter({ has: page.getByText('count', { exact: true }) }).click()
  await expect(expression).toHaveValue('payload.count > payload.count && true')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].condition.expression).toBe('payload.count > payload.count && true')
})

test('New conversation returns focus to an unsaved Rule field or opens the composer', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 844 })
  await page.goto(workspacePath('/rules/new'))
  await signIn(page)
  const name = page.getByRole('textbox', { name: 'Rule name', exact: true })
  await name.fill('Unsaved rule')
  await expectNewConversationFocusHandoff(page, name)
})

test('discarding a new Rule draft continues the keyboard navigation', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 844 })
  await page.goto(workspacePath('/rules/new'))
  await signIn(page)
  await page.getByRole('textbox', { name: 'Rule name', exact: true }).fill('Unsaved rule')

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
  const name = page.getByRole('textbox', { name: 'Rule name', exact: true })
  await expect(name).toHaveValue('Earlier rule')
  const back = page.getByRole('link', { name: 'Back to the rules', exact: true })
  await back.click()

  await page.getByRole('button', { name: 'Open Later rule', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Selected rule' }).getByRole('heading', { name: 'Later rule', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(name).toHaveValue('Later rule')
  await name.fill('Unsaved version')
  const dialog = page.getByRole('dialog', { name: 'Discard your unsaved changes?' })

  await page.evaluate(() => history.go(-2))
  await dialog.getByRole('button', { name: 'Keep editing' }).press('Enter')
  await expect(name).toHaveValue('Unsaved version')
  await expect(name).toBeFocused()

  await page.evaluate(() => history.go(-2))
  await dialog.getByRole('button', { name: 'Discard changes' }).press('Enter')
  await expect(page).toHaveURL(firstUrl)
  await expect(back).toBeFocused()
})

test('new rules keep the agent whose page requested them', async ({ page, workspace }) => {
  await rulesFixture(workspace)
  const agent = workspace.service.agent({ name: 'Requested assistant without plugin access' })
  await page.goto(workspacePath(`/rules/new?agent=${agent.id}`))
  await signIn(page)
  await chooseStart(page, 'Reply ready')
  await expect(page.getByRole('button', { name: 'Execution agent: Requested assistant without plugin access', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Change what starts the rule: Reply ready', exact: true })).toBeVisible()
})

test('choosing an event asks whose rights when nobody chose them', async ({ page, workspace }) => {
  await rulesFixture(workspace)
  workspace.service.agent({ name: 'Second assistant' })
  await page.goto(workspacePath('/rules/new'))
  await signIn(page)
  // Every agent receives Cairn hooks: the event does not settle whose rights to use.
  await chooseStart(page, 'Reply ready')
  const picker = page.getByRole('dialog', { name: 'With whose rights?', exact: true })
  await expect(picker).toBeVisible()
  await picker.getByRole('button', { name: /^Second assistant/ }).click()
  await expect(picker).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Execution agent: Second assistant', exact: true })).toBeVisible()
  // Once chosen, another event keeps them when that agent holds it too.
  await page.getByRole('button', { name: 'Change what starts the rule: Reply ready', exact: true }).click()
  await page.getByRole('dialog', { name: 'What starts the rule?', exact: true }).getByRole('button', { name: /^Question asked/ }).click()
  await expect(picker).toHaveCount(0)
  // An agent that cannot listen to the event is offered but not selectable.
  await page.getByRole('button', { name: 'Change what starts the rule: Question asked', exact: true }).click()
  await page.getByRole('dialog', { name: 'What starts the rule?', exact: true }).getByRole('button', { name: /^message/ }).click()
  await expect(page.getByRole('button', { name: 'Execution agent: Support assistant', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Execution agent: Support assistant', exact: true }).click()
  await expect(picker.getByRole('button', { name: /^Second assistant/ })).toBeDisabled()
})

test('a new rule starts from an empty node and points at what is missing', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}`))
  await signIn(page)
  const start = page.getByRole('button', { name: 'Choose what starts the rule', exact: true })
  await expect(start).toBeVisible()
  // Nothing is judged before the person tries to save.
  await expect(page.getByText(/to fix/)).toHaveCount(0)
  const create = page.getByRole('button', { name: 'Create rule', exact: true })
  await expect(create).toHaveAttribute('aria-disabled', 'true')
  await create.click({ force: true })
  await expect(page.getByRole('status').filter({ hasText: 'Start by choosing what starts the rule.' })).toBeAttached()
  await expect(page.locator('.nudge', { hasText: 'Start by choosing what starts the rule.' })).toBeVisible()
  // No step can be built against an event nobody chose yet.
  await expect(page.getByRole('button', { name: 'Add the first step', exact: true })).toHaveCount(0)
  await start.click()
  const picker = page.getByRole('dialog', { name: 'What starts the rule?', exact: true })
  await picker.getByRole('textbox', { name: 'Search events', exact: true }).fill('received')
  await expect(picker.getByRole('button', { name: /^Reply ready/ })).toHaveCount(0)
  await picker.getByRole('button', { name: /^message/ }).click()
  await expect(page.getByRole('button', { name: 'Change what starts the rule: message', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Add the first step', exact: true }).click()
  await page.getByRole('menuitem', { name: /Remember a value/ }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  // Left unnamed, the rule takes its event's title.
  await create.click({ force: true })
  await expect(page.getByRole('textbox', { name: 'Rule name', exact: true })).toHaveValue('message')
  await expect(create).not.toHaveAttribute('aria-disabled', 'true')
  await create.click()
  await expect(page.getByRole('heading', { name: 'message', exact: true })).toBeVisible()
})

test('choosing the clock asks when it runs, from its start node', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}`))
  await signIn(page)
  await chooseStart(page, 'Clock')
  // Whose rights were settled by the page the editor came from: the schedule comes next.
  const schedule = page.getByRole('dialog', { name: 'When does it run?', exact: true })
  await expect(schedule).toBeVisible()
  await schedule.getByRole('textbox', { name: 'Cron (five fields)' }).fill('15 10 * * 1')
  await schedule.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await expect(schedule).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Change what starts the rule: Clock', exact: true })).toContainText('15 10 * * 1')
  // The start node reopens it.
  await page.getByRole('button', { name: 'Change the schedule', exact: true }).click()
  await expect(schedule.getByRole('textbox', { name: 'Cron (five fields)' })).toHaveValue('15 10 * * 1')
  await schedule.getByRole('button', { name: 'Close dialog', exact: true }).click()
  // Choosing the Clock again keeps its schedule.
  await page.getByRole('button', { name: 'Change what starts the rule: Clock', exact: true }).click()
  await page.getByRole('dialog', { name: 'What starts the rule?', exact: true }).getByRole('button', { name: /^Clock/ }).click()
  await expect(schedule.getByRole('textbox', { name: 'Cron (five fields)' })).toHaveValue('15 10 * * 1')
})

test('a catalog load failure explains disabled creation and can be retried', async ({ page, workspace }) => {
  await rulesFixture(workspace)
  await page.goto(workspacePath('/rules'))
  await signIn(page)
  await useRelayForHttpMocks(page)
  await page.route('**/api/hook-rules/catalog*', route => route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Catalog temporarily unavailable' }) }))
  await page.reload()
  await expect(page.getByRole('alert').filter({ hasText: 'The rule catalog could not be loaded' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'New rule', exact: true })).toBeDisabled()
  await page.unroute('**/api/hook-rules/catalog*')
  await page.getByRole('button', { name: 'Retry loading the catalog', exact: true }).click()
  await expect(page.getByRole('button', { name: 'New rule', exact: true })).toBeEnabled()
  await expect(page.getByRole('alert').filter({ hasText: 'The rule catalog could not be loaded' })).toHaveCount(0)
})

async function emptyLoopRule(workspace: Workspace) {
  const fixture = await rulesFixture(workspace)
  return workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      steps: [{
        type: 'forEach',
        id: 'loop',
        items: { type: 'literal', value: [1] },
        itemName: 'entry',
        body: [],
      }],
    },
    enabled: false,
  })
}

test('loop insertion does not offer an unsupported wait', async ({ page, workspace }) => {
  const rule = await emptyLoopRule(workspace)
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('region', { name: 'For each entry', exact: true }).getByRole('button', { name: 'Add the first step', exact: true }).click()
  await expect(page.getByRole('menuitem', { name: /^Wait/ })).toHaveCount(0)
  await expect(page.getByRole('menuitem', { name: /Remember a value/ })).toBeVisible()
})

test('loop insertion stays reachable when validation finishes during a press', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 390, height: 844 })

  const rule = await emptyLoopRule(workspace)
  const validation = { current: Promise.withResolvers<void>() }
  await useRelayForHttpMocks(page)
  await page.route('**/api/hook-rules/validate', async (route) => {
    await validation.current.promise
    await route.continue()
  })

  try {
    await page.goto(workspacePath(`/rules/${rule.id}/edit`))
    await signIn(page)
    const status = page.getByRole('status').filter({ hasText: /Checking|Ready/ })
    const insert = page.getByRole('region', { name: 'For each entry', exact: true })
      .getByRole('button', { name: 'Add the first step', exact: true })
    await expect(status).toHaveText('Checking…')
    await insert.scrollIntoViewIfNeeded()
    const position = await insert.boundingBox()
    expect(position).not.toBeNull()
    await page.mouse.move(position!.x + position!.width / 2, position!.y + position!.height / 2)
    await page.mouse.down()
    await answerCheck(page, validation)
    await expect(status).toHaveText('Checking…')
    await page.mouse.up()
    await expect(page.getByRole('menuitem', { name: /Remember a value/ })).toBeVisible()
    await expect(status).toHaveText('Ready')
    await expect(page.getByRole('menuitem', { name: /^Wait/ })).toHaveCount(0)
  }
  finally {
    validation.current.resolve()
  }
})

test('a check answering while a slider is pressed is applied at once', async ({ page, workspace }) => {
  const rule = await emptyLoopRule(workspace)
  const validation = { current: Promise.withResolvers<void>() }
  await useRelayForHttpMocks(page)
  await page.route('**/api/hook-rules/validate', async (route) => {
    await validation.current.promise
    await route.continue()
  })

  try {
    await page.goto(workspacePath(`/rules/${rule.id}/edit`))
    await signIn(page)
    // The limits live in their sheet, which leaves the header's status inert behind it.
    const status = page.locator('[role="status"]', { hasText: /Checking|Ready/ })
    await expect(status).toHaveText('Checking…')
    await page.getByRole('button', { name: 'Limits and description', exact: true }).click()
    // Dragging a slider has no click to protect. A synthetic press leaves its value as it is.
    await page.getByRole('slider', { name: /Triggerings that act/ })
      .dispatchEvent('pointerdown', {
        pointerId: 7,
        pointerType: 'touch',
        isPrimary: true,
        button: 0,
      })
    await answerCheck(page, validation)
    // Well before a held check would be let through.
    await expect(status).toHaveText('Ready', { timeout: 1000 })
  }
  finally {
    validation.current.resolve()
  }
})

async function openConditionStep(page: Page, workspace: Workspace) {
  const fixture = await rulesFixture(workspace)
  const validation = { current: Promise.withResolvers<void>() }
  validation.current.resolve()
  await useRelayForHttpMocks(page)
  await page.route('**/api/hook-rules/validate', async (route) => {
    await validation.current.promise
    await route.continue()
  })

  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}&instance=${fixture.instanceId}`))
  await signIn(page)
  // A new rule is not judged before its first save: its pending problems read as a draft.
  const status = page.locator('[role="status"]', { hasText: /Checking|Draft|Ready/ })
  await expect(status).toHaveText(/Draft|Ready/)

  // The new step's check is held, and its messages will grow the step sheet.
  validation.current = Promise.withResolvers<void>()
  await page.getByRole('button', { name: 'Add the first step', exact: true }).click()
  await page.getByRole('menuitem', { name: /If \/ otherwise/ }).click()
  await expect(status).toHaveText('Checking…')
  const add = page.getByRole('button', { name: 'Add a condition', exact: true })
  // The sheet slides in first: press once it rests.
  let previous: number | undefined
  await expect.poll(async () => {
    const y = (await add.boundingBox())?.y
    const resting = y !== undefined && y === previous
    previous = y
    return resting
  }).toBe(true)
  return { add, status, validation }
}

// Answers the held check and gives the page time to apply it: a held answer moves nothing.
async function answerCheck(page: Page, validation: { current: PromiseWithResolvers<void> }) {
  const answered = page.waitForResponse('**/api/hook-rules/validate')
  validation.current.resolve()
  await (await answered).finished()
  await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 300)))
}

test('a check answering during a press waits for its click on a phone', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const { add, status, validation } = await openConditionStep(page, workspace)

  try {
    const before = (await add.boundingBox())!
    await page.mouse.move(before.x + before.width / 2, before.y + before.height / 2)
    await page.mouse.down()
    await answerCheck(page, validation)
    await expect(status).toHaveText('Checking…')
    expect((await add.boundingBox())!.y).toBe(before.y)
    await page.mouse.up()
    await expect(page.getByRole('menuitem', { name: /The author is one/ })).toBeVisible()
    await expect(status).toHaveText('Draft')
  }
  finally {
    validation.current.resolve()
  }
})

test('a check answering during a press is applied when the press is released elsewhere', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const { add, status, validation } = await openConditionStep(page, workspace)

  try {
    // A synthetic press, as a touch dragged off its control: it ends without any click.
    const before = (await add.boundingBox())!
    const pointer = {
      pointerId: 7,
      pointerType: 'touch',
      isPrimary: true,
      button: 0,
    }
    await add.dispatchEvent('pointerdown', pointer)
    await answerCheck(page, validation)
    await expect(status).toHaveText('Checking…')
    // Released over the sheet above the button: there is no click on it to protect.
    await add.dispatchEvent('pointerup', { ...pointer, clientX: before.x + before.width / 2, clientY: before.y - 40 })
    // Well before a held check would be let through.
    await expect(status).toHaveText('Draft', { timeout: 1000 })
    await expect(page.getByRole('menuitem', { name: /The author is one/ })).toHaveCount(0)
  }
  finally {
    validation.current.resolve()
  }
})

test('a check answering during a tap waits for its click', async ({ page, workspace, hasTouch }) => {
  test.skip(!hasTouch, 'Taps need a touch screen.')
  const { add, status, validation } = await openConditionStep(page, workspace)

  try {
    // A touch press is reported before its tap: its pointer events come first, its click last.
    const before = (await add.boundingBox())!
    await add.dispatchEvent('pointerdown', {
      pointerId: 7,
      pointerType: 'touch',
      isPrimary: true,
      button: 0,
    })
    await answerCheck(page, validation)
    await expect(status).toHaveText('Checking…')
    await page.touchscreen.tap(before.x + before.width / 2, before.y + before.height / 2)
    await expect(page.getByRole('menuitem', { name: /The author is one/ })).toBeVisible()
    await expect(status).toHaveText('Draft')
  }
  finally {
    validation.current.resolve()
  }
})

test('a committed creation with an unavailable response keeps later edits for a new version', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const before = new Set((await workspace.api('/api/hook-rules')).rules.map((rule: any) => rule.id))
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}`))
  await signIn(page)
  await chooseStart(page, 'message')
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
  await page.getByRole('textbox', { name: 'Rule name', exact: true }).fill('First definition')
  await page.getByRole('button', { name: 'Add the first step', exact: true }).click()
  await page.getByRole('menuitem', { name: /Remember a value/ }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Creation response unavailable' })).toBeVisible()
  expect((await workspace.api(`/api/hook-rules/${createdId}`)).definition.name).toBe('First definition')
  await page.getByRole('textbox', { name: 'Rule name', exact: true }).fill('Latest draft')
  unavailable = false
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('textbox', { name: 'Rule name', exact: true })).toHaveValue('Latest draft')
  await expect(page.getByText('Your save succeeded. Your later edits are preserved', { exact: false })).toBeVisible()
  expect((await workspace.api('/api/hook-rules')).rules.filter((rule: any) => !before.has(rule.id))).toHaveLength(1)
  await page.getByRole('button', { name: 'Save my draft as the next version', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Latest draft', exact: true })).toBeVisible()
  const saved = await workspace.api(`/api/hook-rules/${createdId}`)
  expect(saved.version).toBe(2)
  expect(saved.definition.name).toBe('Latest draft')
})

test('inverted groups respect the server condition depth including the not node', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  let inner: any = { type: 'formula', expression: 'true' }
  for (let depth = 0; depth < 3; depth++)
    inner = { type: 'all', conditions: [inner] }
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      steps: [{
        type: 'if',
        id: 'depth',
        condition: { type: 'all', conditions: [{ type: 'not', condition: inner }] },
        then: [],
        otherwise: [],
      }],
    },
    enabled: false,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit depth', exact: true }).click()
  const inversions = page.getByRole('button', { name: 'Invert', exact: true })
  for (const button of await inversions.all())
    await expect(button).toBeDisabled()
  const deepest = page.locator('.condition-group').last()
  await deepest.getByRole('button', { name: 'Add a condition', exact: true }).click()
  await expect(page.getByRole('menuitem', { name: /^A group/ })).toHaveCount(0)
  await deepest.getByRole('button', { name: 'Add a condition', exact: true }).click()
  await page.getByRole('button', { name: 'Stop inverting', exact: true }).click()
  await page.getByRole('button', { name: 'Invert', exact: true }).first().click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
})

test('membership comparisons use typed list items instead of an invalid text list', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      steps: [{
        type: 'if',
        id: 'membership',
        condition: {
          type: 'compare',
          left: { type: 'formula', expression: 'payload.count' },
          operator: 'in',
          right: { type: 'literal', value: [] },
        },
        then: fixture.definition.steps,
        otherwise: [],
      }],
    },
    enabled: true,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit membership', exact: true }).click()
  await expect(page.getByRole('group', { name: 'How to fill Values (a list)', exact: true }).getByRole('button', { name: 'Text', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Add an item', exact: true }).click()
  await page.getByRole('textbox', { name: 'Values (a list) 1', exact: true }).fill('8')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].condition.right).toEqual({ type: 'literal', value: [8] })
  workspace.service.emitHook(fixture.instanceId, 'message', {
    count: 8,
    author: 'alice',
    channel: 'support',
    content: 'Typed list',
  }, 'typed-list')
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]?.status).toBe('completed')
})

test('the last block level permits actions but no deeper branches', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  let node: any = {
    type: 'action',
    id: 'last',
    action: {
      type: 'storeValue',
      scope: 'rule',
      name: 'last',
      value: { type: 'literal', value: true },
    },
  }
  for (let depth = 0; depth < 7; depth++) {
    node = {
      type: 'if',
      id: `level${depth}`,
      condition: { type: 'formula', expression: 'true' },
      then: [node],
      otherwise: [],
    }
  }

  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: { ...fixture.definition, steps: [node] }, enabled: false })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('region', { name: 'When it holds', exact: true }).last().getByRole('button', { name: 'Add a step here', exact: true }).first().click()
  await expect(page.getByRole('menuitem', { name: /^If/ })).toHaveCount(0)
  await expect(page.getByRole('menuitem', { name: /^For each/ })).toHaveCount(0)
  await expect(page.getByRole('menuitem', { name: /Remember a value/ })).toBeVisible()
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

test('removing a branch asks before dropping its nested steps', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      steps: [...fixture.definition.steps, {
        type: 'action',
        id: 'keep',
        action: {
          type: 'storeValue',
          scope: 'rule',
          name: 'keep',
          value: { type: 'literal', value: true },
        },
      }],
    },
    enabled: false,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  const removeBranch = page.getByRole('button', { name: 'Remove this step', exact: true }).first()
  await expect(page.getByRole('button', { name: /^Change what starts the rule/ })).toBeInViewport({ ratio: 1 })
  await expect(removeBranch).toBeInViewport()
  await removeBranch.click()
  await expect(page.getByRole('dialog', { name: 'Remove this step and its branches?', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Keep the step', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true })).toBeVisible()
  await removeBranch.click()
  await page.getByRole('button', { name: 'Remove the block', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps.map((step: any) => step.id)).toEqual(['keep'])
})

test('a rejected creation accepts the corrected form without a duplicate rule', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const before = new Set((await workspace.api('/api/hook-rules')).rules.map((rule: any) => rule.id))
  await useRelayForHttpMocks(page)
  let reject = true
  const creations: any[] = []
  await page.route('**/api/hook-rules', async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    creations.push(route.request().postDataJSON())
    if (reject)
      return route.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ error: 'Creation rejected' }) })
    return route.continue()
  })
  await page.goto(workspacePath(`/rules/new?agent=${fixture.agent.id}`))
  await signIn(page)
  await chooseStart(page, 'message')
  await page.getByRole('textbox', { name: 'Rule name', exact: true }).fill('Rejected draft')
  await page.getByRole('button', { name: 'Add the first step', exact: true }).click()
  await page.getByRole('menuitem', { name: /Remember a value/ }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Creation rejected' })).toBeVisible()
  expect((await workspace.api('/api/hook-rules')).rules.filter((rule: any) => !before.has(rule.id))).toHaveLength(0)
  await page.getByRole('textbox', { name: 'Rule name', exact: true }).fill('Corrected draft')
  reject = false
  await page.getByRole('button', { name: 'Create rule', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Corrected draft', exact: true })).toBeVisible()
  expect((await workspace.api('/api/hook-rules')).rules.filter((rule: any) => !before.has(rule.id))).toHaveLength(1)
  expect(creations[0].creationId).toBe(creations.at(-1).creationId)
  expect(creations.at(-1).definition.name).toBe('Corrected draft')
})

test('clearing a step label saves once and uses its default display title', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: fixture.definition, enabled: false })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit Acknowledge the message', exact: true }).click()
  await page.getByRole('textbox', { name: 'Label', exact: true }).fill('Temporary label')
  await page.getByRole('textbox', { name: 'Label', exact: true }).fill('')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect(page.getByRole('heading', { name: fixture.definition.name, exact: true })).toBeVisible()
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.version).toBe(2)
  expect(saved.definition.steps[0].then[0].label).toBeUndefined()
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
  await page.getByRole('textbox', { name: 'Rule name', exact: true }).fill('Recovered replacement')
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Replacement response unavailable' })).toBeVisible()
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  unavailable = false
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Recovered replacement', exact: true })).toBeVisible()
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
})

test('changing a numeric compared field to text also converts its fixed value', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const rule = await workspace.api('/api/hook-rules', 'POST', {
    definition: {
      ...fixture.definition,
      steps: [{
        type: 'if',
        id: 'fieldchange',
        condition: {
          type: 'compare',
          left: { type: 'formula', expression: 'payload.count' },
          operator: 'equals',
          right: { type: 'literal', value: 5 },
        },
        then: fixture.definition.steps,
        otherwise: [],
      }],
    },
    enabled: true,
  })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit fieldchange', exact: true }).click()
  await page.getByRole('button', { name: 'Insert a variable into Field', exact: true }).click()
  await page.getByRole('dialog', { name: 'Variables for Field', exact: true }).getByRole('button').filter({ has: page.getByText('content', { exact: true }) }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].condition.right).toEqual({ type: 'literal', value: '5' })
  workspace.service.emitHook(fixture.instanceId, 'message', { content: '5', author: 'alice', channel: 'support' }, 'text-field-change')
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]?.status).toBe('completed')
})

test('contains keeps a numeric member typed and runs the matching branch', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition: any = structuredClone(fixture.definition)
  definition.steps[0].condition = {
    type: 'compare',
    left: { type: 'formula', expression: 'payload.counts' },
    operator: 'equals',
    right: { type: 'literal', value: 5 },
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit trusted', exact: true }).click()
  await page.getByRole('combobox', { name: 'Test', exact: true }).selectOption('contains')
  await expect(page.getByRole('textbox', { name: 'Value', exact: true })).toHaveValue('5')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].condition.right).toEqual({ type: 'literal', value: 5 })
  workspace.service.emitHook(fixture.instanceId, 'message', {
    counts: [5],
    author: 'alice',
    channel: 'support',
    content: 'Typed list',
  }, 'numeric-member')
  let triggering: any
  await expect.poll(async () => {
    triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
    return triggering?.status
  }).toBe('completed')
  const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
  expect(history.steps.some((step: any) => step.nodeId === 'post' && step.status === 'completed')).toBe(true)
})

test('adding an author condition selects the nested person identifier', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition: any = structuredClone(fixture.definition)
  definition.trigger.hook = 'nested-message'
  definition.steps[0].condition = { type: 'all', conditions: [{ type: 'formula', expression: 'true' }] }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit trusted', exact: true }).click()
  await page.getByRole('button', { name: 'Add a condition', exact: true }).click()
  await page.getByRole('menuitem', { name: /The author is one of/ }).click()
  await expect(page.getByRole('textbox', { name: 'Author field', exact: true })).toHaveValue('payload.author.id')
  await page.getByRole('button', { name: 'Choose people…', exact: true }).click()
  await page.getByRole('button', { name: 'Alice', exact: true }).click()
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  workspace.service.emitHook(fixture.instanceId, 'nested-message', { author: { id: 'alice', name: 'Alice' }, content: 'Nested author' }, 'nested-author')
  let triggering: any
  await expect.poll(async () => {
    triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
    return triggering?.status
  }).toBe('completed')
  const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
  expect(history.steps.some((step: any) => step.nodeId === 'post' && step.status === 'completed')).toBe(true)
})

test('changing equality operators preserves structured operands and matches the event', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition: any = structuredClone(fixture.definition)
  definition.steps[0].condition = {
    type: 'all',
    conditions: [
      {
        type: 'compare',
        left: { type: 'formula', expression: 'payload.counts' },
        operator: 'equals',
        right: { type: 'literal', value: [1, 2] },
      },
      {
        type: 'compare',
        left: { type: 'formula', expression: 'payload.meta' },
        operator: 'equals',
        right: { type: 'literal', value: { ok: true } },
      },
    ],
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit trusted', exact: true }).click()
  for (const index of [0, 1]) {
    const select = page.getByRole('combobox', { name: 'Test', exact: true }).nth(index)
    await select.selectOption('notEquals')
    await select.selectOption('equals')
  }

  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].condition.conditions.map((condition: any) => condition.right.value)).toEqual([[1, 2], { ok: true }])
  workspace.service.emitHook(fixture.instanceId, 'message', {
    counts: [1, 2],
    meta: { ok: true },
    author: 'alice',
    channel: 'support',
    content: 'Structured equality',
  }, 'structured-equality')
  let triggering: any
  await expect.poll(async () => {
    triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
    return triggering?.status
  }).toBe('completed')
  const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
  expect(history.steps.some((step: any) => step.nodeId === 'post' && step.status === 'completed')).toBe(true)
})

test('formula equality and editing nested membership keep JSON types through execution', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition: any = structuredClone(fixture.definition)
  definition.steps[0].condition = {
    type: 'all',
    conditions: [
      {
        type: 'compare',
        left: { type: 'formula', expression: 'size(payload.counts)' },
        operator: 'equals',
        right: { type: 'literal', value: 2 },
      },
      {
        type: 'compare',
        left: { type: 'formula', expression: 'payload.counts' },
        operator: 'in',
        right: { type: 'literal', value: [[1, 2]] },
      },
    ],
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit trusted', exact: true }).click()
  const operator = page.getByRole('combobox', { name: 'Test', exact: true }).first()
  await operator.selectOption('notEquals')
  await operator.selectOption('equals')
  await page.getByRole('textbox', { name: 'Values (a list) 1 1', exact: true }).fill('5')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].condition.conditions.map((condition: any) => condition.right.value)).toEqual([2, [[5, 2]]])
  workspace.service.emitHook(fixture.instanceId, 'message', {
    counts: [5, 2],
    author: 'alice',
    channel: 'support',
    content: 'Nested comparison',
  }, 'nested-comparison')
  let triggering: any
  await expect.poll(async () => {
    triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
    return triggering?.status
  }).toBe('completed')
  const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
  expect(history.steps.some((step: any) => step.nodeId === 'post' && step.status === 'completed')).toBe(true)
})

test('editing a comparison field preserves templates and their evaluated branch', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition: any = structuredClone(fixture.definition)
  const right = { type: 'template', text: 'support-{{payload.author}}' }
  definition.steps[0].condition = {
    type: 'all',
    conditions: [
      {
        type: 'compare',
        left: { type: 'formula', expression: 'payload.channel' },
        operator: 'equals',
        right,
      },
      {
        type: 'compare',
        left: { type: 'formula', expression: '"support-" + payload.author' },
        operator: 'equals',
        right,
      },
    ],
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit trusted', exact: true }).click()
  const field = page.getByRole('textbox', { name: 'Field', exact: true }).first()
  await field.fill('payload.channe')
  await field.pressSequentially('l')
  const operator = page.getByRole('combobox', { name: 'Test', exact: true }).nth(1)
  await operator.selectOption('notEquals')
  await operator.selectOption('equals')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].condition.conditions.map((condition: any) => condition.right)).toEqual([right, right])
  workspace.service.emitHook(fixture.instanceId, 'message', {
    channel: 'support-alice',
    author: 'alice',
    content: 'Template comparison',
  }, 'template-comparison')
  let triggering: any
  await expect.poll(async () => {
    triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
    return triggering?.status
  }).toBe('completed')
  const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
  expect(history.steps.some((step: any) => step.nodeId === 'post' && step.status === 'completed')).toBe(true)
})

test('reopening a JSON string comparison preserves its string type through execution', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition: any = structuredClone(fixture.definition)
  definition.steps[0].condition = {
    type: 'compare',
    left: { type: 'formula', expression: '"5" + "6"' },
    operator: 'equals',
    right: { type: 'literal', value: '5' },
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit trusted', exact: true }).click()
  const value = page.getByRole('textbox', { name: 'Value', exact: true })
  await expect(value).toHaveValue('"5"')
  await value.press('End')
  await value.press('ArrowLeft')
  await value.pressSequentially('6')
  await expect(value).toHaveValue('"56"')
  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  expect((await workspace.api(`/api/hook-rules/${rule.id}`)).definition.steps[0].condition.right).toEqual({ type: 'literal', value: '56' })
  workspace.service.emitHook(fixture.instanceId, 'message', {
    channel: 'support',
    author: 'alice',
    content: 'JSON string comparison',
  }, 'json-string-comparison')
  let triggering: any
  await expect.poll(async () => {
    triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
    return triggering?.status
  }).toBe('completed')
  const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
  expect(history.steps.some((step: any) => step.nodeId === 'post' && step.status === 'completed')).toBe(true)
})

test('changing equality operators preserves nullable scalar operands through execution', async ({ page, workspace }) => {
  const fixture = await rulesFixture(workspace)
  const definition: any = structuredClone(fixture.definition)
  const names = ['optionalCount', 'optionalApproved', 'optionalText']
  definition.steps[0].condition = {
    type: 'all',
    conditions: names.map(name => ({
      type: 'compare',
      left: { type: 'formula', expression: `payload.${name}` },
      operator: 'equals',
      right: { type: 'literal', value: null },
    })),
  }
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition, enabled: true })
  await page.goto(workspacePath(`/rules/${rule.id}/edit`))
  await signIn(page)
  await page.getByRole('button', { name: 'Edit trusted', exact: true }).click()
  for (const [index, name] of names.entries()) {
    await page.getByRole('combobox', { name: 'Test', exact: true }).nth(index).selectOption('notEquals')
    const field = page.getByRole('textbox', { name: 'Field', exact: true }).nth(index)
    await field.fill(`payload.${name} `)
    await field.fill(`payload.${name}`)
  }

  await page.getByRole('button', { name: 'Close the step', exact: true }).click()
  await page.getByRole('button', { name: 'Save version', exact: true }).click()
  await expect.poll(async () => (await workspace.api(`/api/hook-rules/${rule.id}`)).version).toBe(2)
  const saved = await workspace.api(`/api/hook-rules/${rule.id}`)
  expect(saved.definition.steps[0].condition.conditions.map((condition: any) => condition.right.value)).toEqual([null, null, null])
  workspace.service.emitHook(fixture.instanceId, 'message', {
    optionalCount: 0,
    optionalApproved: false,
    optionalText: '',
    author: 'alice',
    channel: 'support',
    content: 'Nullable equality',
  }, 'nullable-equality')
  let triggering: any
  await expect.poll(async () => {
    triggering = (await workspace.api(`/api/hook-rules/${rule.id}/triggerings`)).triggerings[0]
    return triggering?.status
  }).toBe('completed')
  const history = await workspace.api(`/api/hook-rule-triggerings/${triggering.id}`)
  expect(history.steps.some((step: any) => step.nodeId === 'post' && step.status === 'completed')).toBe(true)
})
