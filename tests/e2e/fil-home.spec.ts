import type { Locator, Page } from '@playwright/test'
import type { Workspace } from './fixtures'
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import {
  signIn as authenticateWorkspace,
  expect,
  expectSingleScroll,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { chooseTarget, expectTarget } from './navigation'
import { scheduleDefinition } from './schedule-fixture'

async function start(workspace: Workspace, text: string, values: { agentId?: string, projectId?: string } = {}) {
  const chat = await workspace.api('/api/chats', 'POST', values)
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text })
  return chat
}

async function openHome(page: Page) {
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: 'Fil', exact: true }).first()).toBeVisible({ timeout: 30000 })
}

test('the home page answers a plain question in place and leads to what comes next', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const designer = workspace.service.agent({ name: 'Designer' })
  const asks = await start(workspace, 'Finish the empty state. fixture:cairn-choice', { agentId: designer.id })
  await expect.poll(() => workspace.service.questions.list(asks.id).length, { timeout: 30000 }).toBe(1)
  const rich = await start(workspace, 'Plan the navigation. fixture:cairn-question')
  await expect.poll(() => workspace.service.questions.list(rich.id).length, { timeout: 30000 }).toBe(1)
  await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition('Morning triage', designer.id, 'Go'), enabled: true })

  await openHome(page)
  await expect(page.getByRole('heading', { name: 'What are we building?', level: 1 })).toBeVisible()
  const next = page.getByRole('region', { name: 'Coming up' })
  await expect(next.getByRole('link', { name: /Morning triage.*Designer/ })).toBeVisible()

  const answers = page.getByRole('region', { name: 'Answer from here' })
  const card = answers.getByRole('article').filter({ hasText: 'Which empty state should I finish?' })
  await expect(card.getByRole('button')).toHaveCount(2)
  // Several choices are needed there: the card only opens the conversation.
  const planning = answers.getByRole('article').filter({ hasText: 'How should we introduce the new navigation?' })
  await expect(planning.getByRole('link', { name: 'Answer', exact: true })).toBeVisible()
  await expect(planning.getByRole('button')).toHaveCount(0)
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('home-answers.png'), animations: 'disabled' })

  // A number typed in the composer is text; anywhere else it points at a choice.
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('2')
  await expect(message).toBeFocused()
  await message.fill('')
  await message.blur()
  await page.keyboard.press('2')
  const checklist = card.getByRole('button', { name: 'A checklist' })
  await expect(checklist).toBeFocused()
  expect(workspace.service.questions.list(asks.id)[0].status).toBe('pending')
  await page.keyboard.press('Enter')
  await expect.poll(() => workspace.service.questions.list(asks.id)[0].status).toBe('answered')
  await expect(card).toHaveCount(0, { timeout: 30000 })
  await expect(planning).toBeFocused()

  await planning.getByRole('link', { name: 'Answer', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\//)
  await expect(page.getByRole('checkbox', { name: /Chat view/ })).toBeVisible()
  await expect(message).toBeHidden()

  // The question had the composer's place: home gets it back.
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Fil', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'What are we building?', level: 1 })).toBeVisible()
  await expect(message).toBeVisible()
})

test('an answer the installation refuses stays on its card and can be sent again', async ({ page, workspace }) => {
  const asks = await start(workspace, 'Finish the empty state. fixture:cairn-choice')
  await expect.poll(() => workspace.service.questions.list(asks.id).length, { timeout: 30000 }).toBe(1)
  await useRelayForHttpMocks(page)
  const sent: string[] = []
  await page.route('**/questions/*/answer', async (route) => {
    sent.push(route.request().postDataJSON().id)
    if (sent.length === 1)
      return route.fulfill({ status: 503, json: { error: 'The installation is busy' } })
    await route.continue()
  })
  await openHome(page)
  const card = page.getByRole('article').filter({ hasText: 'Which empty state should I finish?' })
  const choice = card.getByRole('button', { name: 'The stones' })
  await expect(choice).toBeVisible()
  await choice.focus()
  await page.keyboard.press('Enter')
  await expect(card.getByRole('alert')).toContainText('The installation is busy')
  // Sending disables the choices for a moment, without losing the reader's place.
  await expect(choice).toBeFocused()
  await page.keyboard.press('Enter')
  await expect.poll(() => workspace.service.questions.list(asks.id)[0].status).toBe('answered')
  // The second try is the same answer, so an uncertain first one is never counted twice.
  expect(new Set(sent).size).toBe(1)
  expect(sent.length).toBeGreaterThan(1)
})

test('a home card follows the question left once another is answered elsewhere', async ({ page, workspace }) => {
  const asks = await start(workspace, 'Prepare the redesign. fixture:cairn-both')
  await expect.poll(() => workspace.service.questions.list(asks.id).length, { timeout: 30000 }).toBe(2)
  const older = workspace.service.questions.list(asks.id).find((question: { fields: { id: string }[] }) => question.fields[0].id === 'direction')!

  await openHome(page)
  const card = page.getByRole('region', { name: 'Answer from here' }).getByRole('article')
  await expect(card).toContainText('How should we introduce the new navigation?')
  await expect(card.getByRole('button')).toHaveCount(0)

  // The turn that receives this answer keeps running: ending, it would retire the other question.
  await workspace.api(`/api/chats/${asks.id}/questions/${older.id}/answer`, 'POST', {
    id: randomUUID(),
    answers: { direction: { selected: ['chat', 'android'], comment: 'fixture:hang' } },
  })
  await expect(card).toContainText('Which empty state should I finish?')
  await expect(card.getByRole('button')).toHaveCount(2)
})

test('the home page says when all is balanced and starts again with a recent pair', async ({ page, workspace }) => {
  const ops = workspace.service.agent({ name: 'Ops' })
  const project = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  const done = await start(workspace, 'Check the backups', { agentId: ops.id, projectId: project.id })
  await expect.poll(() => workspace.service.store.run(done.id)?.status, { timeout: 30000 }).toBe('succeeded')

  await openHome(page)
  await expect(page.getByRole('heading', { name: 'All balanced', level: 1 })).toBeVisible()
  await expect(page.getByText('Nothing needs you.', { exact: true })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Answer from here' })).toHaveCount(0)
  await expectSingleScroll(page)

  await page.getByRole('link', { name: 'New conversation' }).first().click()
  await expect(page).toHaveURL(/\/chats$/)
  await page.getByRole('group', { name: 'Recent pairs' }).getByRole('button', { name: `Ops, ${project.name}`, exact: true }).click()
  await expectTarget(page, 'Agent', 'Ops')
  await expectTarget(page, 'Project', project.name)
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeFocused()
})

test('a chosen model stays with its coding agent when a new conversation changes agent', async ({ page, workspace }) => {
  workspace.service.agent({ name: 'Codex reviewer', provider: 'codex' })
  workspace.service.agent({ name: 'Claude reviewer', provider: 'claude' })
  await openHome(page)
  await page.getByRole('link', { name: 'New conversation' }).first().click()
  await expect(page).toHaveURL(/\/chats$/)
  await chooseTarget(page, 'Agent', 'Codex reviewer')

  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await picker.click()
  await page.getByRole('dialog', { name: 'Agent & model' }).getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await page.keyboard.press('Escape')
  await expect(picker).toHaveAccessibleName(/Codex · Deep thinker/)

  await chooseTarget(page, 'Agent', 'Main agent')
  await expect(picker).toHaveAccessibleName(/Codex · Deep thinker/)

  await chooseTarget(page, 'Agent', 'Claude reviewer')
  await expect(picker).toHaveAccessibleName(/Claude Code/)
  await expect(picker).not.toHaveAccessibleName(/Deep thinker/)
})

test('a message sent before the agents are read leaves the coding agent to the server', async ({ page, workspace }) => {
  const project = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  await useRelayForHttpMocks(page)
  await page.route('**/api/agents', route => route.fulfill({ status: 500, json: { error: 'Agents unavailable' } }))
  const sent: { provider: string }[] = []
  await page.route('**/api/chats/*/messages', async (route) => {
    sent.push(route.request().postDataJSON())
    await route.continue()
  })
  await page.goto(workspacePath(`/chats?project=${project.id}`))
  await authenticateWorkspace(page)

  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Check the backups')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(() => sent.length).toBe(1)
  expect(sent[0]!.provider).toBe('')
})

test('a model chosen before the agents are read keeps its coding agent until it is taken back', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const project = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  await useRelayForHttpMocks(page)
  await page.route('**/api/agents', route => route.fulfill({ status: 500, json: { error: 'Agents unavailable' } }))
  const sent: { provider: string, model: string }[] = []
  await page.route('**/api/chats/*/messages', async (route) => {
    sent.push(route.request().postDataJSON())
    await route.fulfill({ status: 502, json: { error: 'Lost' } })
  })
  await page.goto(workspacePath(`/chats?project=${project.id}`))
  await authenticateWorkspace(page)

  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  const menu = page.getByRole('dialog', { name: 'Agent & model' })
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  const send = async (text: string) => {
    const before = sent.length
    await message.fill(text)
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await expect.poll(() => sent.length).toBe(before + 1)
    return sent.at(-1)!
  }

  const choose = async (name: string) => {
    await picker.click()
    await menu.getByRole('radio', { name, exact: true }).click()
    await page.keyboard.press('Escape')
  }

  await choose('Deep thinker')
  expect(await send('Check the backups')).toMatchObject({ provider: 'codex', model: 'fixture-deep' })

  await choose('Quick coder')
  expect(await send('Check them again')).toMatchObject({ provider: '', model: '' })

  // Another conversation starts without the choice, and without its coding agent.
  await choose('Deep thinker')
  await picker.click()
  await menu.getByRole('radiogroup', { name: 'Reasoning' }).getByRole('radio', { name: 'Ultra', exact: true }).click()
  await page.keyboard.press('Escape')
  await page.getByRole('link', { name: 'New conversation', exact: true }).first().click()
  await expect(message).toHaveValue('')
  await expect(picker).not.toHaveAccessibleName(/Deep thinker/)
  expect(await send('Check the logs')).toMatchObject({ provider: '', model: '' })
})

test('a chosen model keeps its coding agent when its agent moves to another one', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Reviewer', provider: 'codex' })
  workspace.service.agent({ name: 'Codex reviewer', provider: 'codex' })
  await useRelayForHttpMocks(page)
  await openHome(page)
  await page.getByRole('link', { name: 'New conversation' }).first().click()
  await chooseTarget(page, 'Agent', 'Reviewer')
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await picker.click()
  await page.getByRole('dialog', { name: 'Agent & model' }).getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await page.keyboard.press('Escape')

  await workspace.api(`/api/agents/${agent.id}`, 'PUT', { ...agent, provider: 'claude' })
  const read = page.waitForResponse(response => new URL(response.url()).pathname.endsWith('/api/agents'))
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  expect(await (await read).text()).toContain('"provider":"claude"')
  await expect(picker).toHaveAccessibleName(/Codex · Deep thinker/)
  // Another agent of the catalog's coding agent keeps it too.
  await chooseTarget(page, 'Agent', 'Codex reviewer')
  await expect(picker).toHaveAccessibleName(/Codex · Deep thinker/)
  const sent = page.waitForRequest(/\/api\/chats\/[^/]+\/messages$/)
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Check the backups')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  expect((await sent).postDataJSON()).toMatchObject({ provider: 'codex', model: 'fixture-deep' })
})

test('a model chosen while a conversation loads keeps its coding agent', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Claude reviewer', provider: 'claude' })
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', { agentId: agent.id })
  let release = () => {}
  const loaded = new Promise<void>(resolve => release = resolve)
  await page.route(url => url.pathname.endsWith(`/chats/${chat.id}/stream`), async (route) => {
    await loaded
    await route.continue()
  })
  const sent: { provider: string, model: string }[] = []
  await page.route('**/api/chats/*/messages', async (route) => {
    sent.push(route.request().postDataJSON())
    await route.fulfill({ status: 502, json: { error: 'Lost' } })
  })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  const picker = page.getByRole('button', { name: /^Agent, model, reasoning and speed/ })
  await picker.click()
  await page.getByRole('dialog', { name: 'Agent & model' }).getByRole('radio', { name: 'Deep thinker', exact: true }).click()
  await page.keyboard.press('Escape')

  const ready = page.getByRole('heading', { name: 'What are we building?' })
  await expect(ready).toBeHidden()
  release()
  await expect(ready).toBeVisible()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Check the backups')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(() => sent.length).toBe(1)
  expect(sent[0]).toMatchObject({ provider: 'codex', model: 'fixture-deep' })
})

test('editing a waiting message before the agents are read leaves its coding agent to the server', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/api/agents', route => route.fulfill({ status: 500, json: { error: 'Agents unavailable' } }))
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Check the bakcups' })
  const saved: { text: string, provider: string }[] = []
  await page.route(/\/chats\/[^/]+\/messages\/[^/]+$/, async (route) => {
    if (route.request().method() === 'PUT')
      saved.push(route.request().postDataJSON())
    await route.continue()
  })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Check the backups')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => saved.length).toBe(1)
  expect(saved[0]).toMatchObject({ text: 'Check the backups', provider: '' })
})

test('a retried first message repeats the first try though its agent was read since', async ({ page, workspace }) => {
  const project = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  await useRelayForHttpMocks(page)
  let unread = true
  await page.route('**/api/agents', route => unread
    ? route.fulfill({ status: 500, json: { error: 'Agents unavailable' } })
    : route.continue())
  const sent: { id: string, provider: string }[] = []
  await page.route('**/api/chats/*/messages', async (route) => {
    sent.push(route.request().postDataJSON())
    // The server accepts the first try, whose response is lost.
    const response = await route.fetch()
    await (sent.length === 1 ? route.fulfill({ status: 502, json: { error: 'Lost' } }) : route.fulfill({ response }))
  })
  await page.goto(workspacePath(`/chats?project=${project.id}`))
  await authenticateWorkspace(page)
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Check the backups')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(() => sent.length).toBe(1)

  unread = false
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expectTarget(page, 'Agent', 'Main agent')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(() => sent.length).toBe(2)
  expect(sent[1]).toEqual(sent[0])
})

test('home keeps its message and choices across a narrow window and adds the words given from the palette', async ({ page, workspace }) => {
  workspace.service.agent({ name: 'Ops' })
  await page.setViewportSize({ width: 1280, height: 800 })
  await openHome(page)
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Before the release:')
  await page.getByLabel('Attach files', { exact: true }).setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('notes') })
  const file = page.locator('.chat-composer').getByText('notes.txt')
  await expect(file).toBeVisible()
  await chooseTarget(page, 'Agent', 'Ops')
  await expectTarget(page, 'Agent', 'Ops')

  await page.setViewportSize({ width: 500, height: 800 })
  await expect(page.getByRole('navigation', { name: 'Quick navigation' })).toBeVisible()
  await expect(message).toBeHidden()
  await page.setViewportSize({ width: 1280, height: 800 })
  await expectTarget(page, 'Agent', 'Ops')
  await expect(message).toHaveValue('Before the release:')
  await expect(file).toBeVisible()

  await page.keyboard.press('Control+k')
  await page.getByRole('dialog', { name: 'Search and commands' }).getByRole('combobox').fill('Sort the inbox')
  await page.getByRole('option', { name: /^Give “Sort the inbox” to Ops/ }).click()
  await expect(message).toHaveValue('Before the release:\n\nSort the inbox')
  await expect(message).toBeFocused()
  await expect(file).toBeVisible()
  await expectTarget(page, 'Agent', 'Ops')
})

test('what comes next follows the server once a run has passed', async ({ page, workspace }) => {
  const rule = await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition('Morning triage', workspace.service.agent({ name: 'Designer' }).id, 'Go'), enabled: true })
  await useRelayForHttpMocks(page)
  const now = Date.now()
  let reads = 0
  await page.route(/\/api\/hook-rules(?:\?|$)/, async (route) => {
    const response = await route.fetch()
    const body = await response.json()
    reads++
    const nextRun = new Date(now + (reads === 1 ? 20_000 : 86_400_000 * 2)).toISOString()
    body.rules = body.rules.map((item: { id: string }) => item.id === rule.id ? { ...item, nextRun } : item)
    await route.fulfill({ json: body })
  })
  await page.clock.install({ time: now })
  await openHome(page)
  const time = page.getByRole('region', { name: 'Coming up' }).getByRole('link', { name: /Morning triage/ }).locator('time')
  await expect(time).toHaveAttribute('datetime', new Date(now + 20_000).toISOString())
  await page.clock.fastForward(60_000)
  await expect(time).toHaveAttribute('datetime', new Date(now + 86_400_000 * 2).toISOString())
})

test('a project the agent may not use stays named so another can be chosen', async ({ page, workspace }) => {
  const allowed = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  const ops = workspace.service.agent({ name: 'Ops', access: { projects: [allowed.id], skills: null, mcps: null } })
  await openHome(page)
  await page.goto(workspacePath(`/chats?agent=${ops.id}&project=${randomUUID()}`))
  const project = page.getByRole('button', { name: 'Project: Unavailable project', exact: true })
  await expect(project).toBeVisible()

  await project.click()
  await page.getByRole('menuitemradio', { name: 'Website', exact: true }).click()
  await expectTarget(page, 'Project', 'Website')

  // So does the menu of an agent deleted since the link was made.
  await page.goto(workspacePath(`/chats?agent=${randomUUID()}`))
  await page.getByRole('button', { name: 'Agent: Unavailable agent', exact: true }).click()
  await page.getByRole('menuitemradio', { name: 'Ops', exact: true }).click()
  await expectTarget(page, 'Agent', 'Ops')
})

test('long names are shortened inside the home page and the list of agents', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Designer of every surface people touch', description: 'Interfaces, icons, wording and every other thing that a very long description can say about an agent' })
  const name = 'Read every open pull request of the design system and summarize what changed for each of the teams'
  await workspace.api('/api/hook-rules', 'POST', { definition: scheduleDefinition(name, agent.id, 'Go'), enabled: true })
  await page.setViewportSize({ width: 900, height: 800 })
  await openHome(page)
  const next = page.getByRole('region', { name: 'Coming up' })
  await expect(next.getByRole('link', { name: new RegExp(name) })).toBeVisible()
  const fits = (locator: Locator) => locator.evaluate((element) => {
    const pane = element.closest('main, .list-column')!.getBoundingClientRect()
    return element.getBoundingClientRect().right <= pane.right
  })
  expect(await fits(next.getByRole('link', { name: new RegExp(name) }))).toBe(true)
  expect(await fits(next.getByText(agent.name, { exact: true }))).toBe(true)
  // Narrower still, the portrait alone tells the agent and the name leaves its room to the title.
  await page.setViewportSize({ width: 641, height: 800 })
  await expect.poll(async () => (await next.getByText(name, { exact: true }).boundingBox())!.width).toBeGreaterThan(60)
  await page.setViewportSize({ width: 900, height: 800 })

  await page.goto(workspacePath('/agents'))
  const row = page.getByRole('navigation', { name: 'Agents list' }).getByRole('link', { name: /Designer/ })
  await expect(row).toBeVisible()
  expect(await fits(row)).toBe(true)
})

test('the rail keeps the account within reach under a tall bar above the workspace', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 })
  await openHome(page)
  // The command of a new installation takes about this much room.
  await page.evaluate(() => document.querySelector('.shell')!.insertAdjacentHTML('beforebegin', '<div style="height: 380px; flex-shrink: 0"></div>'))
  const account = page.getByRole('button', { name: /^Account(?::|$)/ })
  await account.scrollIntoViewIfNeeded()
  await expect(account).toBeInViewport({ ratio: 0.99 })
  await account.click()
  await expect(page.getByRole('menuitem', { name: 'Account settings', exact: true })).toBeVisible()
})

test('words given while the home message is being sent never join it', async ({ page, workspace }) => {
  workspace.service.agent({ name: 'Ops' })
  await useRelayForHttpMocks(page)
  const release = Promise.withResolvers<void>()
  const sent: string[] = []
  await page.route('**/api/chats/*/messages', async (route) => {
    sent.push(route.request().postDataJSON().text)
    await release.promise
    await route.continue()
  })
  await page.setViewportSize({ width: 1280, height: 800 })
  await openHome(page)
  // The composer moves once the conversations are read, which a click must not straddle.
  await expect(page.getByRole('heading', { name: 'All balanced', level: 1 })).toBeVisible()
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Check the backups')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect.poll(() => sent.length).toBe(1)
  for (const idea of await page.getByRole('button', { name: 'Review recent changes', exact: true }).all())
    await expect(idea).toBeDisabled()

  await page.keyboard.press('Control+k')
  await page.getByRole('dialog', { name: 'Search and commands' }).getByRole('combobox').fill('Sort the inbox')
  await page.getByRole('option', { name: /^Give “Sort the inbox”/ }).click()
  // The search stays open with the words, ready for another try.
  const search = page.getByRole('dialog', { name: 'Search and commands' })
  await expect(search.getByRole('status')).toContainText('Your message is still being sent.')
  await expect(search.getByRole('combobox')).toHaveValue('Sort the inbox')
  await expect(message).not.toHaveValue(/Sort the inbox/)

  release.resolve()
  await expect(page).toHaveURL(/\/chats\/.+/)
  await expect(search.getByRole('status')).toHaveCount(0)
  await expect(search.getByRole('combobox')).toHaveValue('Sort the inbox')
  await page.keyboard.press('Escape')
  await page.keyboard.press('Escape')
  await expect(message).toHaveValue('')
  expect(sent).toEqual(['Check the backups'])
})

test('the Fil shows one project alone and new work starts there', async ({ page, workspace }) => {
  test.setTimeout(60000)
  // What finishes after a first visit is unread.
  await workspace.api('/api/chats')
  const website = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  const api = await workspace.service.project({ name: 'Billing API', path: workspace.projectPath })
  const ops = workspace.service.agent({ name: 'Ops' })
  const asks = await start(workspace, 'Finish the empty state. fixture:cairn-choice', { agentId: ops.id, projectId: website.id })
  const done = await start(workspace, 'Check the backups', { projectId: api.id })
  const read = await start(workspace, 'Write the release notes', { projectId: website.id })
  await expect.poll(() => workspace.service.questions.list(asks.id).length, { timeout: 30000 }).toBe(1)
  await expect.poll(() => workspace.service.store.run(done.id)?.status, { timeout: 30000 }).toBe('succeeded')

  await expect.poll(() => workspace.service.store.run(read.id)?.status, { timeout: 30000 }).toBe('succeeded')

  await openHome(page)
  const conversations = page.getByRole('region', { name: 'Conversations', exact: true })
  const rows = conversations.getByRole('article')
  const listed = () => rows.evaluateAll(items => items.map(item => item.getAttribute('data-fil-key')))
  await expect(rows).toHaveCount(3)
  const chooser = page.getByRole('button', { name: /^Show a project: / })
  await expect(chooser).toHaveAccessibleName('Show a project: All projects')

  await chooser.focus()
  await page.keyboard.press('Enter')
  const menu = page.getByRole('menu', { name: 'Show a project' })
  await expect(menu.getByRole('menuitemradio', { name: /^All projects/ })).toBeFocused()
  await expect(menu.getByRole('menuitemradio', { name: /^Website/ })).toContainText('2 conversations to follow')
  await menu.getByRole('menuitemradio', { name: /^Website/ }).press('Enter')
  await expect(chooser).toHaveAccessibleName('Show a project: Website')
  await expect(chooser).toBeFocused()
  await expect.poll(listed).toEqual([`chat:${asks.id}`, `chat:${read.id}`])
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('fil-project.png'), animations: 'disabled' })

  // Only what is shown is marked: the other project's result stays unread.
  await page.getByRole('button', { name: 'Mark all in Website as read', exact: true }).click()
  await expect.poll(listed).toEqual([`chat:${asks.id}`])

  // The empty composer beside it follows; a message being written stays where it is.
  await expectTarget(page, 'Project', 'Website')
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Before the release:')
  await chooser.click()
  await menu.getByRole('menuitemradio', { name: /^Billing API/ }).click()
  await expect.poll(listed).toEqual([`chat:${done.id}`])
  await expect(rows).toHaveAttribute('data-unread', '')
  await expectTarget(page, 'Project', 'Website')

  // Another conversation and back: the message is still there, for the project it was written for.
  await rows.getByRole('button', { name: /^Open/ }).click()
  await expect(page).toHaveURL(/\/chats\//)
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Fil', exact: true }).click()
  await expect(message).toHaveValue('Before the release:')
  await expectTarget(page, 'Project', 'Website')

  await page.reload()
  await expect(message).toHaveValue('Before the release:')
  await expectTarget(page, 'Project', 'Website')

  // Once it is empty, a new conversation starts in the project shown.
  await chooser.click()
  await menu.getByRole('menuitemradio', { name: /^Billing API/ }).click()
  await expectTarget(page, 'Project', 'Website')
  await message.fill('')
  await page.getByRole('link', { name: 'New conversation' }).first().click()
  await expect(page).toHaveURL(/\/chats$/)
  await expectTarget(page, 'Project', 'Billing API')
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Fil', exact: true }).click()
  await conversations.getByRole('button', { name: /^Recent \d+$/ }).click()
  await rows.getByRole('button', { name: /^Open/ }).click()
  await expect(page).toHaveURL(/\/chats\//)
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Fil', exact: true }).click()
  await expectTarget(page, 'Project', 'Billing API')

  // The search looks inside the shown project; without a match, all of them are one press away.
  await page.getByRole('button', { name: 'Filter the Fil', exact: true }).click()
  await page.getByRole('textbox', { name: 'Filter conversations' }).fill('empty state')
  await expect(conversations.getByText('Nothing matches “empty state” in Billing API.', { exact: true })).toBeVisible()
  await conversations.getByRole('button', { name: 'Show all projects', exact: true }).click()
  await expect(chooser).toBeFocused()
  await expect(chooser).toHaveAccessibleName('Show a project: All projects')
  await expect(rows).toHaveAttribute('data-fil-key', `chat:${asks.id}`)
})

test('new work in the shown project goes to an agent that may work there', async ({ page, workspace }) => {
  const website = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  const other = await workspace.service.project({ name: 'Billing API', path: workspace.projectPath })
  const outside = workspace.service.agent({ name: 'Accountant', access: { projects: [other.id], skills: null, mcps: null } })
  await openHome(page)
  await page.getByRole('button', { name: /^Show a project: / }).click()
  await page.getByRole('menu', { name: 'Show a project' }).getByRole('menuitemradio', { name: /^Website/ }).click()
  await expect(page.getByText('No conversations in Website.', { exact: true })).toBeVisible()
  await expectTarget(page, 'Project', 'Website')

  // Phones keep the same choice above their list, and their new conversations follow it.
  await page.setViewportSize({ width: 390, height: 844 })
  const places = page.getByRole('navigation', { name: 'Quick navigation' })
  await expect(page.getByRole('button', { name: 'Show a project: Website', exact: true })).toBeVisible()
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('fil-project-phone.png'), animations: 'disabled' })
  await places.getByRole('link', { name: 'New conversation' }).click()
  await expectTarget(page, 'Project', 'Website')
  await page.setViewportSize({ width: 1280, height: 800 })

  // The first conversation there takes the button away: the keyboard goes to the project's own button.
  const all = page.getByRole('button', { name: 'Show all projects', exact: true })
  await all.focus()
  await start(workspace, 'Check the menu', { projectId: website.id })
  await expect(all).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Show a project: Website', exact: true })).toBeFocused()

  // A link to an agent keeps that agent, without a project it may not use.
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Agents', exact: true }).click()
  await page.getByRole('link', { name: /Accountant/ }).first().click()
  await expect(page).toHaveURL(new RegExp(`/agents/${outside.id}`))
  await expect(page.getByRole('heading', { name: 'Accountant', level: 1 })).toBeVisible()
  await page.getByRole('main').getByRole('link', { name: /conversation|task/i }).first().click()
  await expect(page).toHaveURL(new RegExp(`agent=${outside.id}`))
  await expectTarget(page, 'Agent', 'Accountant')
  await expectTarget(page, 'Project', 'All projects')
})

test('an unsent message comes back with an agent that may work where its link asks', async ({ page, workspace }) => {
  const website = await workspace.service.project({ name: 'Website', path: workspace.projectPath })
  const other = await workspace.service.project({ name: 'Billing API', path: workspace.projectPath })
  workspace.service.agent({ name: 'Accountant', access: { projects: [other.id], skills: null, mcps: null } })
  await page.goto(workspacePath(`/chats?project=${website.id}`))
  await authenticateWorkspace(page)
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await expectTarget(page, 'Project', 'Website')
  await message.fill('Check the invoices')
  await chooseTarget(page, 'Agent', 'Accountant')
  await page.reload()
  await expect(message).toHaveValue('Check the invoices')
  await expectTarget(page, 'Agent', 'Main agent')
  await expectTarget(page, 'Project', 'Website')

  // A plain new conversation keeps its own words and choices, apart from a link that asks for no project.
  await page.goto(workspacePath('/chats'))
  await message.fill('Fix the header')
  await chooseTarget(page, 'Project', 'Website')
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Rules', exact: true }).click()
  await page.getByRole('textbox', { name: /^Describe/ }).fill('Every morning, sort the inbox')
  await page.keyboard.press('Enter')
  await expect(message).toHaveValue(/sort the inbox/)
  await expect(message).not.toHaveValue(/Fix the header/)
  await expectTarget(page, 'Project', 'All projects')

  // From there, a new conversation with the same agent is a plain one again.
  await page.keyboard.press('Control+k')
  await page.getByRole('dialog', { name: 'Search and commands' }).getByRole('combobox').fill('Main agent')
  await page.getByRole('option', { name: /^New conversation with Main agent/ }).click()
  await expect(message).toHaveValue('Fix the header')
  await expectTarget(page, 'Project', 'Website')
  await page.goto(workspacePath('/chats'))
  await expect(message).toHaveValue('Fix the header')
  await expectTarget(page, 'Project', 'Website')

  // Without it, the rule's words left aside come back.
  await message.fill('')
  await page.reload()
  await expect(message).toHaveValue(/sort the inbox/)
  await expectTarget(page, 'Project', 'All projects')
  // Erased, they leave their place to a plain message, which another rule never joins.
  await message.fill('')
  await message.fill('Fix the footer')
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Rules', exact: true }).click()
  await page.getByRole('textbox', { name: /^Describe/ }).fill('Every evening, close the books')
  await page.keyboard.press('Enter')
  await expect(message).toHaveValue(/close the books/)
  await expect(message).not.toHaveValue(/Fix the footer/)
  await page.goto(workspacePath('/chats'))
  await expect(message).toHaveValue('Fix the footer')
  await page.getByRole('link', { name: 'New conversation' }).first().click()
  await expect(message).toHaveValue('')
})
