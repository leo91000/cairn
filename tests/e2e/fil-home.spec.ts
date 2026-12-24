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
