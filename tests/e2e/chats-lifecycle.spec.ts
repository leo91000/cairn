import type { Page, Route } from '@playwright/test'
import type { GithubLink } from '../../packages/contracts/generated/typescript/GithubLink'
import type { UpdateGithubLinksInput } from '../../packages/contracts/generated/typescript/UpdateGithubLinksInput'
import { randomUUID } from 'node:crypto'
import { renderedBorderContrast, renderedTextContrast } from '../fixtures/text-contrast'
import { fillBrowserStorage, fillSessionStorage } from './account-draft-journey'
import { enableChatPlan } from './chat-plan-setup'
import { sendMessageAndWaitForSuccess } from './chat-turn-setup'
import {
  closeChatDetails,
  expect,
  expectChatReady,
  expectPanelStatus,
  expectSingleScroll,
  initializeRepository,
  isolatedWorkspaceTest,
  openChatDetails,
  openPhoneConversations,
  signIn,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectHelp } from './help'
import {
  chooseTarget,
  expectClearScrollEdge,
  expectTarget,
  filList,
  showWholeFil,
  sidebar,
} from './navigation'

test('conversation navigation uses desktop search and the phone switcher without losing drafts', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await workspace.restart()
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  workspace.service.store.put('chats', { ...first, title: 'Simplify the chat navigation', updatedAt: Date.now() })
  workspace.service.store.put('chats', { ...second, title: 'Review the release notes', updatedAt: Date.now() - 86400000 })
  await signIn(page, `/chats/${first.id}`)
  await expect(page.getByRole('heading', { name: 'Simplify the chat navigation', exact: true })).toBeVisible()
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Keep this unsent draft')
  const toggle = page.getByRole('button', { name: 'Hide sidebar', exact: true })
  const dialog = page.getByRole('dialog', { name: /Conversations/ })
  for (const colorScheme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [1440, 800]) {
      await page.setViewportSize({ width, height: 900 })
      await expect(toggle).toBeVisible()
      await expect(page.getByRole('heading', { name: 'Simplify the chat navigation', exact: true })).toBeVisible()
      const shortcut = width === 1440 ? 'Control+k' : 'Meta+k'
      const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
      await page.keyboard.press(shortcut)
      const search = palette.getByRole('combobox', { name: 'Search', exact: true })
      await expect(search).toBeFocused()
      await search.fill('Review the release notes')
      await expect(palette.getByRole('option', { name: /^Review the release notes/ })).toBeVisible()
      await search.press('Enter')
      await expect(page).toHaveURL(workspacePath(`/chats/${second.slug}`))
      await expect(message).toHaveValue('')
      await page.keyboard.press(shortcut)
      await search.fill('Simplify the chat navigation')
      await expect(palette.getByRole('option', { name: /^Simplify the chat navigation/ })).toBeVisible()
      await search.press('Enter')
      await expect(page).toHaveURL(workspacePath(`/chats/${first.slug}`))
      await expect(message).toHaveValue('Keep this unsent draft')
    }

    for (const width of [390, 320]) {
      await page.setViewportSize({ width, height: width === 320 ? 600 : 900 })
      await openPhoneConversations(page)
      await expect(dialog).toBeVisible()
      await expect(page.getByRole('searchbox', { name: 'Search conversations' })).toBeFocused()
      await dialog.evaluate(el => Promise.all(el.getAnimations().map(animation => animation.finished)))
      const box = await dialog.boundingBox()
      expect(box!.width).toBeLessThan(width)
      expect(box!.x).toBeCloseTo(0, 0)
      expect(box!.x).toBeGreaterThanOrEqual(0)
      expect(box!.x + box!.width).toBeLessThanOrEqual(width)
      expect(Math.round(box!.y + box!.height)).toBe(width === 320 ? 600 : 900)
      await expect(dialog.getByRole('link', { name: /Simplify the chat navigation/ })).toHaveAttribute('aria-current', 'page')
      await page.screenshot({ path: test.info().outputPath(`switcher-${colorScheme}-${width}.png`), animations: 'disabled' })
      await page.keyboard.press('Shift+Tab')
      expect(await page.evaluate(() => !!document.activeElement?.closest('dialog'))).toBe(true)
      await page.keyboard.press('Escape')
      await expect(dialog).toHaveCount(0)
      await expect(page.getByRole('button', { name: 'Conversations', exact: true })).toBeFocused()
      await expect(message).toHaveValue('Keep this unsent draft')
      await expectSingleScroll(page)
      await expect(message).toBeInViewport()
    }
  }

  // The dialog stays scrollable even when its header and search fill the viewport.
  for (const width of [640, 568]) {
    await page.setViewportSize({ width, height: 320 })
    await openPhoneConversations(page)
    const target = dialog.getByRole('link', { name: /Review the release notes/ })
    await target.scrollIntoViewIfNeeded()
    await expect(target).toBeInViewport({ ratio: 0.99 })
    await target.click()
    await expect(page).toHaveURL(workspacePath(`/chats/${second.slug}`))
    await page.goBack()
    await expect(message).toHaveValue('Keep this unsent draft')
  }

  // Resizing an open phone list restores focus to a visible desktop control.
  await page.setViewportSize({ width: 390, height: 844 })
  await openPhoneConversations(page)
  await expect(dialog).toBeVisible()
  await page.setViewportSize({ width: 800, height: 900 })
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect(toggle).toBeFocused()

  await page.setViewportSize({ width: 320, height: 600 })
  await openPhoneConversations(page)
  const search = page.getByRole('searchbox', { name: 'Search conversations' })
  await search.fill('nothing-matches-this')
  await expect(dialog.getByRole('status')).toHaveText('No conversations match your search.')
  await search.fill('release notes')
  await expect(dialog.getByRole('navigation', { name: 'Recent conversations' }).getByRole('link')).toHaveCount(1)
  await dialog.getByRole('link', { name: /Review the release notes/ }).click()
  await expect(page).toHaveURL(workspacePath(`/chats/${second.slug}`))
  await expect(dialog).toHaveCount(0)
  await expect(message).toHaveValue('')
  await openPhoneConversations(page)
  await dialog.getByRole('link', { name: /Simplify the chat navigation/ }).click()
  await expect(message).toHaveValue('Keep this unsent draft')
  await openPhoneConversations(page)
  await dialog.getByRole('button', { name: 'New conversation', exact: true }).click()
  await expect(page).toHaveURL(workspacePath('/chats'))
  await expect(dialog).toHaveCount(0)
  await expect(message).toBeFocused()
  await expect(message).toHaveValue('')
  await workspace.restart()
})

test('desktop sidebar toggles in place and the floating panel keeps the scrollbar at the edge', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1920, height: 900 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.chatRun(chat.id, 'Floating panel')
  const text = 'Read a long conversation while inspecting its details.\n\n'.repeat(60)
  workspace.service.store.event(chat.id, 'item.completed', text, { item: { id: 'report', type: 'agent_message', text } })
  await signIn(page, `/chats/${chat.id}`)
  const sidebar = page.getByRole('complementary', { name: 'Sidebar', exact: true })
  const list = page.locator('#workspace-sidebar')
  const rail = page.getByRole('navigation', { name: 'Workspace navigation' })
  const left = page.locator('[aria-controls="workspace-sidebar"]')
  const right = page.getByRole('button', { name: 'Conversation panel', exact: true })
  const panel = page.getByRole('complementary', { name: 'Conversation panel', exact: true })
  const draft = page.getByRole('textbox', { name: 'Message', exact: true })
  await draft.fill('Keep this draft')
  await left.press('Enter')
  await expect(left).toHaveAttribute('aria-expanded', 'false')
  // The list folds away; the rail stays within reach.
  await expect(list).toBeHidden()
  await expect(rail).toBeInViewport({ ratio: 1 })
  await expect.poll(async () => (await left.boundingBox())!.x).toBeLessThan(130)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(left).toBeFocused()
  await left.press('Enter')
  await expect(sidebar).toBeInViewport({ ratio: 1 })
  await expect(left).toHaveAttribute('aria-expanded', 'true')
  await list.evaluate(el => Promise.allSettled(el.getAnimations().map(a => a.finished)))
  await expect(draft).toHaveValue('Keep this draft')

  const feed = page.getByRole('region', { name: 'Activity output' })
  const geometry = () => feed.evaluate((el) => {
    const rows = el.querySelector('.activity-conversation')!.getBoundingClientRect()
    const composer = document.querySelector('.chat-composer')!.getBoundingClientRect()
    return {
      scrollbar: el.getBoundingClientRect().right,
      center: rows.left + rows.width / 2,
      width: rows.width,
      composer: composer.right,
      top: el.scrollTop,
    }
  })
  await expect.poll(() => feed.evaluate(el => el.scrollTop)).toBeGreaterThan(300)
  await feed.evaluate(el => el.scrollTop = 300)
  await expect(feed.locator('.activity-conversation:not(.defer-layout)')).toBeAttached()
  for (const width of [1920, 1640, 1280]) {
    await page.setViewportSize({ width, height: 900 })
    await expect.poll(async () => (await geometry()).scrollbar).toBe(width - 14)
    const before = await geometry()
    await right.click()
    await expect(panel).toBeVisible()
    await page.locator('.chat-workspace').evaluate(el => Promise.allSettled(el.getAnimations().map(a => a.finished)))
    await panel.evaluate(el => Promise.allSettled(el.getAnimations().map(a => a.finished)))
    const after = await geometry()
    expect(after.scrollbar).toBe(before.scrollbar)
    await expectClearScrollEdge(feed)
    expect(after.composer).toBeLessThan((await panel.boundingBox())!.x)
    if (width === 1920)
      expect(after).toEqual(before)
    else
      expect(after.center).toBeLessThan(before.center)
    if (width === 1640)
      expect(after.width).toBe(before.width)
    await right.click()
    await expect(panel).toBeHidden()
    await expect.poll(async () => (await geometry()).center).toBeCloseTo(before.center, 0)
  }

  await expect(draft).toHaveValue('Keep this draft')

  // The phone drawer is independent. A hidden desktop sidebar must not
  // strand the user without navigation when the layout changes.
  await left.press('Enter')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.getByRole('button', { name: 'Conversations', exact: true })).toBeFocused()
  await page.setViewportSize({ width: 1280, height: 900 })
  await expect(sidebar).toBeInViewport({ ratio: 1 })
})

test('the new conversation chooser keeps its scrollbar clear of the panel', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 520 })
  await signIn(page, '/chats')
  // A tall composer makes the start page outgrow a short window that still has room for the panel.
  await page.addStyleTag({ content: '.chat-start .chat-composer { min-height: 480px }' })
  const chooser = page.locator('.chat-start')
  await expect(chooser.getByRole('button', { name: /^Agent: / })).toBeVisible()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('A long first message\n'.repeat(12))
  await expect.poll(() => chooser.evaluate(el => el.scrollHeight - el.clientHeight)).toBeGreaterThan(0)
  const edge = () => chooser.evaluate(el => el.getBoundingClientRect().right)
  const before = await edge()
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  await expect(page.getByRole('complementary', { name: 'Conversation panel' })).toBeVisible()
  await page.locator('.chat-workspace').evaluate(el => Promise.allSettled(el.getAnimations().map(a => a.finished)))
  expect(await edge()).toBe(before)
  await expectClearScrollEdge(chooser)
})

test('phone edge gestures open drawers without moving the current conversation', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await page.setViewportSize({ width: 390, height: 844 })
  await signIn(page, `/chats/${chat.id}`)
  const draft = page.getByRole('textbox', { name: 'Message', exact: true })
  await draft.fill('Keep this draft')
  const original = page.url()

  async function swipe(selector: string, from: number, to: number) {
    await page.locator(selector).evaluate((target, [from, to]) => {
      const rect = target.getBoundingClientRect()
      const y = rect.top + rect.height / 2
      for (const [type, x] of [['touchstart', from], ['touchmove', to], ['touchend', to]] as const) {
        const event = new Event(type, { bubbles: true, cancelable: true })
        const touches = [{ identifier: 1, clientX: x, clientY: y }]
        Object.assign(event, { touches: type === 'touchend' ? [] : touches, changedTouches: touches })
        target.dispatchEvent(event)
      }
    }, [from, to] as const)
  }

  // The keyboard may pan and shrink only the visual viewport.
  await page.evaluate(() => {
    const viewport = window.visualViewport!
    Object.defineProperty(viewport, 'height', { configurable: true, value: 420 })
    Object.defineProperty(viewport, 'offsetTop', { configurable: true, value: 32 })
    viewport.dispatchEvent(new Event('resize'))
  })
  await swipe('.chat-page', 230, 60)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await swipe('.chat-page', 12, 210)
  const navigation = page.getByRole('dialog', { name: /Conversations/ })
  await expect(navigation).toBeVisible()
  await expect.poll(async () => (await navigation.boundingBox())!.height).toBe(420)
  const fil = navigation.getByRole('link', { name: 'Back to the Fil' })
  await fil.scrollIntoViewIfNeeded()
  await expect.poll(async () => {
    const rect = (await fil.boundingBox())!
    return rect.y + rect.height
  }).toBeLessThanOrEqual(452)
  await swipe('.switcher-content', 210, 14)
  await expect(navigation).toHaveCount(0)
  await swipe('.chat-page', 380, 140)
  const tools = page.getByRole('dialog', { name: 'Conversation panel' })
  await expect(tools).toBeVisible()
  await expect.poll(async () => (await tools.boundingBox())!.height).toBe(420)
  await expect.poll(async () => (await tools.boundingBox())!.y).toBe(32)
  await swipe('.conversation-tools', 110, 340)
  await expect(tools).toHaveCount(0)

  // In landscape the Fil sits to the left of the conversation.
  await page.evaluate(() => {
    Reflect.deleteProperty(window.visualViewport!, 'height')
    Reflect.deleteProperty(window.visualViewport!, 'offsetTop')
  })
  await page.setViewportSize({ width: 844, height: 390 })
  const surface = page.locator('.chat-page')
  await expect.poll(async () => (await surface.boundingBox())!.x).toBeGreaterThan(32)
  const { x, width } = (await surface.boundingBox())!
  await swipe('.chat-page', x + 12, x + 210)
  await expect(navigation).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(navigation).toHaveCount(0)
  await swipe('.chat-page', x + width - 12, x + width - 210)
  await expect(tools).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(tools).toHaveCount(0)
  await expect(draft).toHaveValue('Keep this draft')
  await expect(page).toHaveURL(original)
})

test('workspace shortcuts open search while the initial refresh is pending', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await useRelayForHttpMocks(page)
  let refreshRequests = 0
  const { promise: refreshPending, resolve: releaseRefresh } = Promise.withResolvers<void>()
  await page.route('**/api/mcps', async (route) => {
    refreshRequests++
    await refreshPending
    await route.continue()
  })

  try {
    await signIn(page, `/chats/${chat.id}`)
    const message = page.getByRole('textbox', { name: 'Message', exact: true })
    await message.fill('Keep this draft during startup')
    await expect.poll(() => refreshRequests).toBeGreaterThan(0)
    const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
    const search = palette.getByRole('combobox', { name: 'Search', exact: true })

    for (const shortcut of ['Control+k', 'Meta+k']) {
      await page.keyboard.press(shortcut)
      await expect(search).toBeFocused()
      await search.press('Escape')
      await expect(palette).toHaveCount(0)
      await expect(message).toBeFocused()
      await expect(message).toHaveValue('Keep this draft during startup')
    }
  }
  finally {
    releaseRefresh()
  }
})

test('starting a conversation from the command palette focuses its composer', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, '/')
  await expect(sidebar(page).getByRole('button', { name: 'Search workspace', exact: true })).toBeEnabled()

  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
  const search = palette.getByRole('combobox', { name: 'Search', exact: true })

  async function startConversation(path = '/chats') {
    await page.keyboard.press('Control+k')
    await expect(search).toBeFocused()
    await page.keyboard.press('Enter')
    await expect(page).toHaveURL(workspacePath(path))
    await expect(palette).toHaveCount(0)
    await expect(composer).toBeFocused()
  }

  await startConversation()
  await page.keyboard.insertText('First draft')
  await expect(composer).toHaveValue('First draft')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  await expect(page.getByTestId('conversation-panel')).toBeVisible()
  await startConversation()
  await expect(page.getByTestId('conversation-panel')).toHaveCount(0)
  await expect(composer).toHaveValue('')

  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await composer.fill('Draft in an existing conversation')
  await startConversation()
  await page.keyboard.insertText('New draft')
  await expect(composer).toHaveValue('New draft')

  await page.goto(workspacePath(`/chats/${chat.slug}`))
  await expect(composer).toHaveValue('Draft in an existing conversation')

  const { action } = await openChatDetails(page)
  await action('Delete conversation').click()
  const confirmation = page.getByRole('dialog', { name: 'Delete conversation?', exact: true })
  const keepConversation = confirmation.getByRole('button', { name: 'Keep conversation', exact: true })
  await expect(keepConversation).toBeFocused()
  await page.keyboard.press('Control+k')
  await expect(search).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(keepConversation).toBeFocused()
  await startConversation()
  await expect(confirmation).toHaveCount(0)

  await page.goto(workspacePath('/chats/'))
  await page.getByRole('button', { name: /^Agent, model, reasoning and speed/ }).click()
  const picker = page.getByRole('dialog', { name: 'Agent & model', exact: true })
  await expect(picker).toBeVisible()
  await startConversation('/chats/')
  await expect(picker).toHaveCount(0)
})

test('changing agents while projects load clears a project outside the new agent’s access', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Restricted fixture agent', access: { projects: [], skills: null, mcps: null } })
  const project = workspace.service.store.projects()[0]!
  await useRelayForHttpMocks(page)
  const release = Promise.withResolvers<void>()
  await page.route('**/api/projects', async (route) => {
    await release.promise
    await route.continue()
  })

  try {
    await signIn(page, `/chats?project=${project.id}`)
    await chooseTarget(page, 'Agent', agent.name)
    await expectTarget(page, 'Project', 'All projects')
  }
  finally {
    release.resolve()
  }
})

test('explicit conversation links and agent commands focus the composer', async ({ page, workspace }) => {
  const agent = workspace.service.agent({ name: 'Focus fixture agent', access: { projects: [], skills: null, mcps: null } })
  await page.setViewportSize({ width: 1440, height: 900 })
  await signIn(page, '/')
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const newConversation = page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'New conversation', exact: true })
  await newConversation.click()
  await expect(page).toHaveURL(workspacePath('/chats'))
  await expect(composer).toBeFocused()
  await page.keyboard.insertText('Draft for the main agent')

  await page.keyboard.press('Control+k')
  const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
  await palette.getByRole('combobox', { name: 'Search', exact: true }).fill(agent.name)
  await palette.getByRole('option', { name: `New conversation with ${agent.name}`, exact: true }).click()
  await expect(page).toHaveURL(workspacePath(`/chats?agent=${agent.id}`))
  await expect(composer).toBeFocused()
  await expectTarget(page, 'Agent', agent.name)
  await expect(composer).toHaveValue('')
  await page.goBack()
  await expect(page).toHaveURL(workspacePath('/chats'))
  await expect(composer).toHaveValue('Draft for the main agent')

  const agentEditor = workspacePath(`/agents/${agent.id}?tab=settings`)
  await page.goto(workspacePath('/agents'))
  await page.getByRole('main').getByRole('link', { name: agent.name, exact: true }).click()
  await page.getByRole('navigation', { name: 'Agent sections', exact: true }).getByRole('link', { name: 'Settings' }).click()
  await expect(page).toHaveURL(agentEditor)
  const startChat = page.getByRole('link', { name: /^New task for/ })
  await page.getByLabel('Description', { exact: true }).fill('Unsaved description')
  const discard = page.getByRole('dialog', { name: 'Discard unsaved changes?', exact: true })
  await page.evaluate(() => history.go(-2))
  await expect(discard).toBeVisible()
  await expect(page).toHaveURL(agentEditor)
  await page.keyboard.press('Control+k')
  await expect(palette.getByRole('combobox', { name: 'Search', exact: true })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(palette).toHaveCount(0)
  await discard.getByRole('button', { name: 'Keep editing', exact: true }).click()
  await expect(page).toHaveURL(agentEditor)
  await expect(page.getByLabel('Description', { exact: true })).toHaveValue('Unsaved description')
  await startChat.click()
  await discard.getByRole('button', { name: 'Discard changes', exact: true }).click()
  await expect(page).toHaveURL(workspacePath(`/chats?agent=${agent.id}`))
  await expect(composer).toBeFocused()

  const project = workspace.service.store.projects()[0]!
  await page.goto(workspacePath(`/chats?agent=${agent.id}&project=${project.id}`))
  await composer.fill('Keep this message scoped to the requested project')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('This project is unavailable to the selected agent.')
})

test('compact mobile toolbar keeps details and workspace controls accessible', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await workspace.restart()
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Review the mobile navigation and keep the conversation easy to find.')
  await signIn(page, `/chats/${chat.id}`)
  const trigger = page.getByRole('button', { name: 'Conversation panel', exact: true })
  const title = page.locator('.chat-header h1 button')
  const panel = page.getByTestId('conversation-panel')
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Keep my draft while browsing details')
  for (const viewport of [{ width: 390, height: 844 }, { width: 320, height: 600 }, { width: 600, height: 390 }, { width: 641, height: 800 }, { width: 1440, height: 900 }]) {
    await page.setViewportSize(viewport)
    const header = page.locator('.chat-header')
    await expect(header.getByRole('button', { name: 'Chat details' })).toHaveCount(0)
    await expect(trigger).toBeInViewport()
    await expect(message).toBeInViewport()
    await expectSingleScroll(page)
    const bounds = (await header.boundingBox())!
    const name = (await title.boundingBox())!
    expect(Math.abs(name.x + name.width / 2 - bounds.x - bounds.width / 2)).toBeLessThan(1)
    expect(name.height).toBeLessThanOrEqual(54)
    expect(name.x + name.width).toBeLessThan((await trigger.boundingBox())!.x)
    await title.click()
    const preview = page.getByRole('dialog', { name: 'Conversation title' })
    await expect(preview).toContainText((await title.getAttribute('aria-label'))!)
    await expect(preview).toBeInViewport({ ratio: 0.99 })
    await expect(preview.getByRole('button', { name: 'Close title' })).toBeInViewport({ ratio: 1 })
    await page.keyboard.press('Escape')
    await expect(preview).toBeHidden()
    await trigger.click()
    await expect(panel.getByRole('button', { name: 'Share conversation' })).toBeVisible()
    await expect(panel.getByRole('button', { name: 'Open activity fullscreen' })).toHaveCount(0)
    const remove = panel.getByRole('button', { name: 'Delete conversation' })
    await remove.focus()
    await expect(remove).toBeInViewport()
    await page.keyboard.press('Escape')
    await expect(panel).toBeHidden()
    await expect(trigger).toBeFocused()
  }

  await (await openChatDetails(page)).action('Connection').click()
  const connectionSheet = page.getByRole('dialog', { name: 'Connection', exact: true })
  await expect(connectionSheet).toBeVisible()
  await page.setViewportSize({ width: 390, height: 844 })
  await connectionSheet.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await expect(trigger).toBeFocused()
  await expect(message).toHaveValue('Keep my draft while browsing details')
  await openPhoneConversations(page)
  await page.getByRole('button', { name: 'New conversation', exact: true }).click()
  await expect(page).toHaveURL(workspacePath('/chats'))
  const { action } = await openChatDetails(page)
  await expect(action('Connection')).toBeVisible()
  await expect(action('Open activity fullscreen')).toHaveCount(0)
  await closeChatDetails(page)
  await workspace.restart()
})

test('a delegated title and the conversation panel both lead to the requester', async ({ page, workspace }) => {
  const parent = await workspace.api('/api/chats', 'POST', {})
  const child = await workspace.api('/api/chats', 'POST', {})
  const title = 'Check signups on iOS and Android after the newsletter went out on Thursday morning'
  const projectName = 'Nova Analytics · Mobile acquisition and retention'
  const requester = { chatId: parent.id, title: 'Weekly acquisition report' }
  const chat = {
    ...workspace.service.chats.detail(child.id),
    title,
    projectName,
    requester,
  }
  const batch = {
    events: [],
    state: {
      chat,
      execution: null,
      artifacts: [],
      listPending: true,
    },
    reset: true,
    more: false,
  }
  await useRelayForHttpMocks(page)
  await page.route(`**/api/chats/${child.id}/stream?**`, route => route.fulfill({
    contentType: 'text/event-stream',
    body: `id: 0\nevent: batch\ndata: ${JSON.stringify(batch)}\n\n`,
  }))
  for (const width of [320, 1440]) {
    await page.setViewportSize({ width, height: 800 })
    await signIn(page, `/chats/${child.id}`)
    const heading = page.locator('.chat-header h1 button')
    await expect(heading).toHaveAccessibleName(title)
    await heading.click()
    const preview = page.getByRole('dialog', { name: 'Conversation title' })
    await expect(preview).toContainText(title)
    await expect(preview).toContainText(projectName)
    if (width === 320) {
      await preview.getByRole('link', { name: /Weekly acquisition report/ }).click()
    }
    else {
      await page.keyboard.press('Escape')
      await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
      const panel = page.getByTestId('conversation-panel')
      await expect(panel).toContainText(title)
      await panel.getByRole('link', { name: /Weekly acquisition report/ }).click()
    }

    await expect(page).toHaveURL(workspacePath(`/chats/${parent.id}`))
  }
})

test('phone headers carry the installation, its route and the conversation connection', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await workspace.restart()
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Check the phone header.')
  await page.setViewportSize({ width: 390, height: 844 })
  await signIn(page, '/')

  // The Fil header replaces the global installation bar on phones.
  const banner = page.getByRole('banner', { name: 'Current installation', exact: true })
  await expect(banner).toBeHidden()
  const installation = page.getByRole('group', { name: 'Installation', exact: true })
  await expect(installation.getByRole('status', { name: 'Installation availability', exact: true })).toHaveText('Online')
  await expect(installation.getByRole('status', { name: 'Connection route', exact: true })).toHaveAttribute('data-transport-route', /^(direct|relay)$/)
  await expect(installation.getByRole('button', { name: 'Search workspace', exact: true })).toBeVisible()
  await expect(installation.getByRole('button', { name: 'Account', exact: true })).toBeVisible()
  await installation.getByRole('button', { name: 'Browser workspace', exact: true }).click()
  const connection = page.getByRole('dialog', { name: 'Connection', exact: true })
  await expect(connection).toContainText('Owner')
  await expect(connection).toContainText(/Direct|Relay/)
  await expect(connection.getByText('Agent · project', { exact: true })).toHaveCount(0)
  await connection.getByRole('button', { name: 'Installation settings', exact: true }).click()
  await expect(page).toHaveURL(workspacePath('/settings/installation'))

  // The title carries connection information for assistive technology.
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const header = page.locator('.chat-header')
  await expect(header.locator('h1 button')).toHaveAccessibleDescription(/^Main agent · Latest harness: Codex · Browser workspace · Online · (Direct|Relay)$/)
  expect(Math.round((await header.boundingBox())!.height)).toBeLessThanOrEqual(70)
  await expect(header.getByRole('button', { name: 'Conversation panel', exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: 'New chat', exact: true })).toBeHidden()
  await expectSingleScroll(page)
  await (await openChatDetails(page)).action('Connection').click()
  await expect(connection.getByText('Agent · project', { exact: true })).toBeVisible()
  await connection.getByRole('button', { name: 'Close dialog', exact: true }).click()
  await expect(connection).toHaveCount(0)

  // Desktop puts the installation in the sidebar instead of a separate topbar.
  await page.setViewportSize({ width: 1280, height: 800 })
  await expect(header.getByRole('heading', { name: 'Check the phone header.', exact: true })).toBeVisible()
  await expect(header.getByRole('img', { name: 'Latest harness: Codex', exact: true })).toHaveCount(0)
  await expect(page.getByRole('link', { name: 'New chat', exact: true })).toHaveCount(0)
  await expect(header.getByRole('button', { name: 'Conversation panel', exact: true })).toBeVisible()
  await page.goto(workspacePath('/'))
  await expect(page.locator('.installation-header')).toHaveCount(1)
  await expect(installation).toBeVisible()
  await expect(banner).toBeHidden()

  // The phone account menu still reaches sign-out. Not clicked: the worker's session is shared with later tests.
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(installation).toBeVisible()
  const account = installation.getByRole('button', { name: 'Account', exact: true })
  await account.click()
  const signOut = page.getByRole('menuitem', { name: 'Sign out', exact: true })
  await expect(signOut).toBeInViewport()
  await expect(signOut).toBeEnabled()
  await page.keyboard.press('Escape')
  await expect(signOut).toBeHidden()
  await expect(account).toBeFocused()
})

test('ordinary sends and steering stay in the transcript while only follow-ups queue', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  test.setTimeout(90000)
  await workspace.restart()
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, `/chats/${chat.id}`)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const userMessages = page.locator('.activity-message').filter({ has: page.getByText('You', { exact: true }) })

  // The fixture holds each acknowledgement for eight seconds. Give worker startup
  // and delivery their own budget before checking the live transcript.
  async function expectDelivered(text: string) {
    await expect.poll(() => {
      const { messages } = workspace.service.chats.detail(chat.id)
      return messages.filter(message => message.text === text).map(message => message.status)
    }, { timeout: 30000 }).toEqual(['delivered'])
  }

  const first = 'Review the navigation. fixture:slow-delivery fixture:chat-hang'
  const { promise: gate, resolve: release } = Promise.withResolvers<void>()
  await page.route(`**/api/chats/${chat.id}/messages`, async (route) => {
    await gate
    await route.continue()
  })
  await composer.fill(first)
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  try {
    // The bubble shows delivery independently of the working indicator.
    await expect(page.locator('.agent-working')).toContainText('is thinking')
    await expect(userMessages.filter({ hasText: first }).getByRole('status')).toHaveText('Pending')
    await expect(page.getByTestId('conversation-queue')).toHaveCount(0)
    await expectSingleScroll(page)
    await page.screenshot({ path: test.info().outputPath('normal-send-mobile.png'), animations: 'disabled' })
  }
  finally { release() }

  await expect(composer).toHaveValue('')
  await expect(page.locator('.agent-working')).toContainText('is thinking')
  await page.reload()
  await expect(page.locator('.agent-working')).toContainText('is thinking')
  await expect(page.getByTestId('conversation-queue')).toHaveCount(0)
  await page.screenshot({ path: test.info().outputPath('agent-starting-mobile.png'), animations: 'disabled' })
  await expectDelivered(first)
  const firstRow = userMessages.filter({ hasText: first })
  await expect(firstRow.getByTestId('message-delivered')).toBeVisible({ timeout: 15000 })
  await expect(firstRow.getByRole('status')).toHaveCount(0)
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).messages.some((message: { text: string, status: string }) => message.text === first && ['queued', 'sending'].includes(message.status)), { timeout: 15000 }).toBe(false)
  await expect(userMessages.filter({ hasText: first })).toHaveCount(1)
  await composer.fill('A follow-up for the next reply')
  await page.getByRole('button', { name: 'Send after this turn', exact: true }).click()
  await expect(page.getByTestId('queued-message')).toHaveCount(1)
  await expect(userMessages.filter({ hasText: 'A follow-up for the next reply' })).toHaveCount(0)
  const steer = 'Focus on accessibility. fixture:slow-delivery'
  await composer.fill(steer)
  await page.getByRole('button', { name: 'Send now', exact: true }).click()
  await expect(userMessages.filter({ hasText: steer })).toHaveCount(1)
  await expect(userMessages.filter({ hasText: steer }).getByRole('status')).toHaveText('Waiting for Codex')
  await expect(userMessages.filter({ hasText: steer }).locator('.pending-hand')).toBeVisible()
  await expect(page.getByTestId('queued-message')).toHaveCount(1)
  await page.screenshot({ path: test.info().outputPath('steer-and-real-queue-mobile.png'), animations: 'disabled' })
  await expectDelivered(steer)
  await expect(userMessages.filter({ hasText: steer }).getByRole('status')).toHaveText('Received by Codex', { timeout: 15000 })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).messages.some((message: { text: string, status: string }) => message.text === steer && ['queued', 'sending'].includes(message.status)), { timeout: 15000 }).toBe(false)
  await expect(userMessages.filter({ hasText: steer })).toHaveCount(1)
  // Stopping returns what the turn never delivered to the composer; nothing waits to be resumed.
  await page.getByRole('button', { name: 'Stop response', exact: true }).click()
  await expect(composer).toHaveValue('A follow-up for the next reply')
  await expect(page.getByTestId('conversation-queue')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Resume', exact: true })).toHaveCount(0)
  // The panel does not offer to run the stopped turn again either.
  const { details } = await openChatDetails(page)
  await expect(details.getByRole('button', { name: /^(Resume|Pause) the queue$/ })).toHaveCount(0)
  await closeChatDetails(page)
  await page.screenshot({ path: test.info().outputPath('returned-message-mobile.png'), animations: 'disabled' })
  await composer.fill('Send this after stopping')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(userMessages.filter({ hasText: 'Send this after stopping' })).toHaveCount(1)
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).paused).toBe(false)
  await workspace.restart()
})

test('a rejected ordinary send preserves its draft and removes the optimistic message', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await workspace.restart()
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, `/chats/${chat.id}`)
  await page.route(`**/api/chats/${chat.id}/messages`, route => route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'Temporarily unavailable' }) }))
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Keep this draft on failure')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Keep this draft on failure')
  await expect(page.locator('.activity-message')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled()
  await workspace.restart()
})

test('blocked outcomes stay with the reply and expose evidence without crowding the composer', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const messageId = randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: messageId, text: 'Review the Android fix and report the checks.' })
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('succeeded')
  const artifactPath = `/api/chats/${chat.id}/artifacts/${randomUUID()}`
  const outcome = {
    status: 'blocked' as const,
    reason: 'Android fix pushed to main, but the release needs your approval.',
    evidence: [
      'Changes pushed to **main** · https://github.com/leo91000/cairn/commit/2b62b45',
      '**Local validation passed**\n\n73 tests · lint · debug & release builds',
      '**Android CI passed** · https://github.com/leo91000/cairn/actions/runs/35315999841',
      `Published APK: ${artifactPath}`,
      '[Review notes](https://example.test/review) · [Unsafe link](javascript:alert(1))',
    ],
    reportedAt: Date.now(),
    messageId,
  }
  workspace.service.store.updateRun(chat.id, { outcome })
  await signIn(page, `/chats/${chat.id}`)
  const panel = page.getByRole('region', { name: 'Task outcome', exact: true })
  await expect(panel.getByText('Blocked', { exact: true })).toBeVisible()
  expect(await panel.evaluate(element => !!element.closest('.activity-scroll'))).toBe(true)
  expect(await panel.evaluate(element => element.previousElementSibling?.classList.contains('activity-message'))).toBe(true)
  await expect(page.getByTestId('agent-actions').filter({ hasText: 'Followed the run' })).toHaveCount(0)
  expect(await panel.evaluate(element => element.parentElement?.lastElementChild === element)).toBe(true)
  const toggle = panel.getByRole('button', { name: 'View evidence', exact: true })
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await expect(panel.getByText(outcome.reason, { exact: true })).toBeVisible()
  await toggle.focus()
  await page.keyboard.press('Enter')
  await expect(panel.getByRole('button', { name: 'Hide evidence' })).toHaveAttribute('aria-expanded', 'true')
  await expect(panel.getByText('73 tests · lint · debug & release builds')).toBeVisible()
  await expect(panel.getByRole('link', { name: 'View commit' })).toHaveAttribute('href', 'https://github.com/leo91000/cairn/commit/2b62b45')
  await expect(panel.getByRole('link', { name: 'View workflow' })).toHaveAttribute('target', '_blank')
  await expect(panel.getByRole('link', { name: 'View workflow' })).toHaveAttribute('rel', 'noopener noreferrer')
  await expect(panel.getByRole('link', { name: 'Review notes' })).toHaveAttribute('href', 'https://example.test/review')
  await expect(panel.getByRole('link', { name: 'View file' })).toHaveAttribute('href', `/api/installations/${workspace.installationId}${artifactPath}`)
  await expect(panel.locator('a[href^="javascript:"]')).toHaveCount(0)
  await panel.getByRole('button', { name: 'Hide evidence' }).blur()
  for (const colorScheme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 1000 })
      await panel.scrollIntoViewIfNeeded()
      await expectSingleScroll(page)
      await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeInViewport()
      await page.screenshot({ path: test.info().outputPath(`outcome-expanded-${width}-${colorScheme}.png`), animations: 'disabled' })
    }
  }

  await panel.getByRole('button', { name: 'Hide evidence' }).click()
  await expect(panel.getByRole('link', { name: 'View commit' })).toHaveCount(0)
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.screenshot({ path: test.info().outputPath('outcome-collapsed-desktop-dark.png'), animations: 'disabled' })
  // The next turn must never inherit the previous reply's outcome report.
  // The run is reused and already succeeded, so wait for this turn to be delivered and finish;
  // otherwise its completion can overwrite the outcomes written below.
  const previousFinish = workspace.service.chats.detail(chat.id).execution?.finishedAt ?? 0
  const nextId = randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: nextId, text: 'Another reply without an outcome report' })
  await expect.poll(() => {
    const detail = workspace.service.chats.detail(chat.id)
    return !detail.messages.some(message => message.id === nextId && message.status !== 'delivered')
      && detail.execution?.status === 'succeeded'
      && (detail.execution.finishedAt ?? 0) > previousFinish
  }).toBe(true)
  await page.reload()
  await expect(page.locator('.user-bubble').filter({ hasText: 'Another reply without an outcome report' })).toBeVisible()
  await expect(panel).toHaveCount(0)
  // Completion is implicit, so a completed report adds nothing beneath the reply.
  // Outcomes without evidence still expose their reason; attention stays visible.
  for (const status of ['completed', 'blocked', 'needs_input'] as const) {
    workspace.service.store.updateRun(chat.id, {
      outcome: {
        ...outcome,
        status,
        reason: 'A concrete explanation of this result.',
        evidence: [],
        reportedAt: Date.now(),
      },
    })
    await page.reload()
    if (status === 'completed') {
      await expect(page.locator('.activity-message').last()).toBeVisible()
      await expect(panel).toHaveCount(0)
      continue
    }

    await expect(panel.getByRole('button', { name: 'View details' })).toBeVisible()
    await expect(panel.getByText('A concrete explanation of this result.')).toBeVisible()
  }

  workspace.service.store.updateRun(chat.id, { status: 'failed' })
  await page.reload()
  await expectPanelStatus(page, 'Failed')
  await expect(panel).toHaveCount(0)
})

test('failed replies show the current error instead of an old answer and can be dismissed', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'A successful first reply')
  workspace.service.store.event(chat.id, 'error', 'Validation needs attention.', { message: 'Validation needs attention.' })
  workspace.service.store.event(chat.id, 'status', 'interrupted')
  await signIn(page, `/chats/${chat.id}`)
  await expect(page.getByRole('note').filter({ hasText: 'Validation needs attention.' })).toBeVisible()
  await expect(page.getByRole('note').filter({ hasText: 'Interrupted' })).toBeVisible()
  await expect(page.getByTestId('agent-actions').filter({ hasText: 'Followed the run' })).toHaveCount(0)
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expectSingleScroll(page)
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeInViewport()
  }

  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:disconnect' })
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status).toBe('failed')
  await page.goto(workspacePath(`/chats/${chat.id}`))
  // The failure card gives the reason once; the banner above the composer does not repeat it.
  await expect(page.getByRole('note').filter({ hasText: 'Codex' })).toHaveCount(1)
  await expectPanelStatus(page, /^Failed$/)
  await page.setViewportSize({ width: 1280, height: 800 })
  const badge = (await openChatDetails(page)).details.getByText('Failed', { exact: true })
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    await expect.poll(() => renderedTextContrast(badge), { message: `Failed badge contrast in ${colorScheme} mode` }).toBeGreaterThanOrEqual(4.5)
  }

  await closeChatDetails(page)
  // Opening a failed conversation is not news: the live region waits for a change.
  await page.waitForTimeout(1500)
  await expect(page.locator('.chat-header .sr-only[role="status"]')).toHaveText('')
  await expect(page.getByRole('alert')).toHaveCount(0)
  for (const colorScheme of ['dark', 'light'] as const) {
    await page.emulateMedia({ colorScheme })
    await page.setViewportSize({ width: 390, height: 844 })
    await expectSingleScroll(page)
    await page.screenshot({ path: test.info().outputPath(`chat-failure-${colorScheme}.png`), animations: 'disabled' })
  }

  workspace.service.store.updateRun(chat.id, { error: null, summary: 'An old **successful** reply' })
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('The response stopped before finishing')
  await expect(page.getByRole('alert')).not.toContainText('successful')
  await page.getByRole('button', { name: 'Dismiss error' }).click()
  await expect(page.getByRole('alert')).toHaveCount(0)
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('The response stopped before finishing')
})

test('the keyboard-focused composer border contrasts with both adjacent surfaces in both themes', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await page.setViewportSize({ width: 1280, height: 800 })
  await signIn(page, `/chats/${chat.slug}`)
  const badge = (await openChatDetails(page)).details.getByText('Paused', { exact: true })
  await expect(badge).toBeVisible()
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    await expect.poll(() => renderedTextContrast(badge), { message: `Paused badge contrast in ${colorScheme} mode` }).toBeGreaterThanOrEqual(4.5)
  }

  await closeChatDetails(page)
  const newConversation = sidebar(page).getByRole('link', { name: 'New conversation', exact: true })
  await newConversation.press('Enter')

  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  const composer = page.locator('.chat-composer').filter({ has: message })
  await expect(page).toHaveURL(workspacePath('/chats'))
  await expect(message).toBeFocused()
  await expect(composer).toHaveCSS('border-top-style', 'solid')
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const surface of ['fill', 'adjacent'] as const) {
      await expect.poll(() => renderedBorderContrast(composer, surface), { message: `Composer border against ${surface} in ${colorScheme} mode` }).toBeGreaterThanOrEqual(3.5)
    }
  }
})

test('withdraws an obsolete question without sending an answer on desktop and mobile', async ({ page, workspace }) => {
  await workspace.restart()
  for (const width of [1440, 390]) {
    const chat = await workspace.api('/api/chats', 'POST', {})
    // The question outlives its turn. Open the chat once the turn ends
    // so the composer cannot fold and move Answer mid-click.
    await sendMessageAndWaitForSuccess(workspace, chat.id, 'fixture:cairn-question')

    await page.setViewportSize({ width, height: 844 })
    await signIn(page, `/chats/${chat.id}`)
    // Desktop puts the question in the composer's place; a phone opens it as a sheet.
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    const card = page.getByRole('form', { name: 'Main agent asks' })
    if (width === 1440) {
      await expect(card).toBeVisible()
      await expect(composer).toBeHidden()
    }
    else {
      await expect(page.getByRole('button', { name: 'Answer pending questions' })).toBeVisible()
      await page.getByRole('button', { name: 'Answer', exact: true }).click()
    }

    await expect(page.getByRole('button', { name: 'Send answer', exact: true })).toBeDisabled()
    await page.getByRole('button', { name: 'No longer needed', exact: true }).click()
    await expect(card).toHaveCount(0)
    await expect(page.getByRole('dialog')).not.toBeVisible()
    await expect(composer).toBeVisible()
    await expect(page.getByRole('button', { name: 'Answer pending questions' })).not.toBeVisible()
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status).toBe('succeeded')
    const detail = await workspace.api(`/api/chats/${chat.id}`)
    expect(detail.questions[0].status).toBe('cancelled')
    expect(detail.pendingQuestions).toBe(0)
    expect(detail.messages).toHaveLength(0)
    const userEvents = workspace.service.store.events(chat.id, 0, 100).filter(event => event.type === 'chat.user')
    expect(userEvents).toHaveLength(1)
    await page.reload()
    await expect(page.locator('.activity-message').last()).toBeVisible()
    await expect(composer).toBeVisible()
    await expect(card).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Answer pending questions' })).not.toBeVisible()
  }
})

test('answers in-flight questions with choices or free text on desktop and mobile', async ({ page, workspace }) => {
  // Earlier chat journeys share this worker's request budget. Start this
  // independent flow with a fresh limiter while preserving the seeded data.
  await workspace.restart()
  initializeRepository(workspace.projectPath)
  await signIn(page, '/chats')
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Plan the navigation refresh. fixture:cairn-question')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Answer pending questions' })).toBeVisible()
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.emulateMedia({ colorScheme: 'light' })
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('questions-chat-desktop.png'), animations: 'disabled' })
  await page.getByRole('button', { name: 'Answer', exact: true }).click()
  await expect(page.getByRole('form', { name: 'Main agent asks' }).getByText('How should we introduce the new navigation?', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Send answer', exact: true })).toBeDisabled()
  await expect(page.getByRole('checkbox').first()).not.toBeChecked()
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('questions-desktop-light.png'), animations: 'disabled' })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.screenshot({ path: test.info().outputPath('questions-desktop-dark.png'), animations: 'disabled' })
  await page.getByRole('checkbox', { name: /Chat view/ }).check()
  await page.getByRole('checkbox', { name: /Android/ }).check()
  await expect(page.getByRole('button', { name: 'Send answer', exact: true })).toBeEnabled()
  await page.getByRole('button', { name: 'Answer later' }).click()
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible()
  await page.reload()
  await expect(page.getByRole('form', { name: 'Main agent asks' })).toBeVisible()
  // The question nobody touched goes back to its banner when the window becomes a phone.
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Answer pending questions' })).toBeVisible()
  await page.getByRole('button', { name: 'Answer', exact: true }).click()
  await expect(page.getByRole('navigation', { name: 'Workspace navigation' })).toBeHidden()
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('questions-mobile-dark.png'), animations: 'disabled' })
  await page.emulateMedia({ colorScheme: 'light' })
  await page.getByRole('textbox', { name: 'Comment or your own answer (optional with choices)' }).fill('Start with the chat, keeping keyboard navigation intact.')
  await page.screenshot({ path: test.info().outputPath('questions-mobile-light.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 320, height: 600 })
  await expectSingleScroll(page)
  await page.getByRole('button', { name: 'Send answer', exact: true }).click()
  await expect(page.getByRole('dialog')).not.toBeVisible()
  await expect(page.getByRole('button', { name: 'Answer pending questions' })).not.toBeVisible()
  const chatKey = new URL(page.url()).pathname.split('/').at(-1)!
  const chatId = (await workspace.api(`/api/chats/${chatKey}`)).id
  // Submission queues the answer; Ready can still describe the preceding turn.
  await expect.poll(() => workspace.service.questions.list(chatId)[0].status).toBe('answered')
  await expectChatReady(page)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto(workspacePath('/settings/account'))
  await expect(page.getByRole('heading', { name: 'Agent notifications' })).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('notifications-mobile.png'), animations: 'disabled' })
})

test('installation push registration is removed in favor of the beacon account', async ({ page, workspace }) => {
  await workspace.restart()
  await signIn(page, '/chats')
  // Notifications belong to the account, not to a conversation: its menu no longer links them.
  const { details } = await openChatDetails(page)
  await expect(details.getByTestId('panel-actions').getByRole('button')).toHaveText(['Connection'])
  await page.keyboard.press('Escape')
  await page.goto(workspacePath('/settings/account'))
  await expectHelp(page, 'Agent notifications', 'Know when your agent asks you something or finishes what you asked, across all your installations, even with the app closed. Questions and replies stay private.')
  await expect(page.getByText('Sign in to your Cairn account to manage push notifications on this device.')).toHaveCount(0)
  expect((await page.request.get(`${workspace.url}/api/installations/${workspace.installationId}/api/notifications`)).status()).toBe(404)
})

test('long words and URLs wrap inside messages without widening the conversation', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await workspace.restart()
  const chat = await workspace.api('/api/chats', 'POST', {})
  const url = `https://example.test/files/${'a1b2c3d4'.repeat(28)}.pdf`
  const word = 'UnbrokenWord'.repeat(30)
  const text = `Here is the document:\n${url}\n\nReference: ${word}`
  await sendMessageAndWaitForSuccess(workspace, chat.id, text)
  const reply = `The document is ready: [${url}](${url}).\n\nReference: \`${word}\`.\n\n\`\`\`text\n${word}\n\`\`\``
  workspace.service.store.event(chat.id, 'item.completed', reply, { item: { type: 'agent_message', text: reply } })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await signIn(page, `/chats/${chat.id}`)
  const user = page.locator('.activity-message').filter({ has: page.locator('p', { hasText: 'Here is the document:' }) }).first()
  await expect(user).toContainText(text)
  const scroller = page.getByRole('region', { name: 'Activity output' })

  async function fits() {
    await expect.poll(() => scroller.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    const overflow = await user.locator('p').first().evaluate((el) => {
      const bounds = el.getBoundingClientRect()
      const range = document.createRange()
      range.selectNodeContents(el)
      return [...range.getClientRects()].some(rect => rect.left < bounds.left - 1 || rect.right > bounds.right + 1)
    })
    expect(overflow).toBe(false)
    await expectSingleScroll(page)
  }

  for (const width of [390, 320, 1440]) {
    await page.setViewportSize({ width, height: width === 1440 ? 960 : 844 })
    await fits()
  }

  await page.setViewportSize({ width: 390, height: 844 })
  await user.scrollIntoViewIfNeeded()
  await page.screenshot({ path: test.info().outputPath('long-message-mobile.png'), animations: 'disabled' })
  await page.reload()
  await expect(user).toContainText(text)
  await fits()
  await workspace.restart()
})

test('a list update between saving a title and receiving its live conversation keeps the saved title', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const other = await workspace.api('/api/chats', 'POST', {})
  await useRelayForHttpMocks(page)
  // Acknowledge the save without advancing the conversation stream yet.
  await page.route(`**/chats/${chat.id}`, route => route.request().method() === 'PUT'
    ? route.fulfill({ json: { ...chat, title: route.request().postDataJSON().title } })
    : route.continue())
  await signIn(page, `/chats/${chat.id}`)
  await showWholeFil(page)
  const dialog = page.getByRole('dialog', { name: 'Rename conversation', exact: true })
  const title = dialog.getByRole('textbox', { name: 'Title', exact: true })
  const header = page.locator('.chat-header').getByRole('heading')

  await (await openChatDetails(page)).action('Rename conversation').click()
  await title.fill('Saved title')
  await title.press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect(header).toHaveText('Saved title')

  await workspace.api(`/api/chats/${other.id}`, 'PUT', { revision: other.revision, title: 'Updated in the Fil' })
  await expect(filList(page).locator(`[data-fil-key="chat:${other.id}"]`)).toContainText('Updated in the Fil')
  await (await openChatDetails(page)).action('Rename conversation').click()
  await expect(title).toHaveValue('Saved title')
  await expect(header).toHaveText('Saved title')

  await workspace.api(`/api/chats/${chat.id}`, 'PUT', { revision: chat.revision, title: 'Renamed elsewhere' })
  await expect(header).toHaveText('Renamed elsewhere')
  await expect(title).toHaveValue('Saved title')
})

test('a renamed conversation keeps its title and Cairn stops naming it', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Draft the release notes for the next version')
  await useRelayForHttpMocks(page)
  await signIn(page, `/chats/${chat.id}`)
  const details = page.getByRole('button', { name: 'Conversation panel', exact: true })
  const dialog = page.getByRole('dialog', { name: 'Rename conversation', exact: true })
  const title = dialog.getByRole('textbox', { name: 'Title', exact: true })

  // The dropdown offers renaming and says what it changes.
  let { action } = await openChatDetails(page)
  await action('Rename conversation').click()
  await expect(title).toHaveValue('Draft the release notes for the next version')
  await expect(title).toBeFocused()
  await dialog.getByRole('button', { name: 'About Title', exact: true }).click()
  await expect(dialog.getByText('Cairn stops naming this conversation automatically')).toBeVisible()
  await page.keyboard.press('Escape')
  await title.fill('   ')
  await expect(dialog.getByRole('button', { name: 'Save', exact: true })).toBeDisabled()
  // Counted in characters like the installation: emoji count once, and too long is explained.
  await title.fill('🚀'.repeat(91))
  await expect(dialog).toContainText('Use at most 90 characters (91 now).')
  await expect(dialog.getByRole('button', { name: 'Save', exact: true })).toBeDisabled()
  await title.fill('🚀'.repeat(90))
  await expect(dialog.getByRole('button', { name: 'Save', exact: true })).toBeEnabled()
  await title.fill('  Release notes  ')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(details).toBeFocused()
  await expect(page.locator('.chat-header').getByRole('heading', { name: 'Release notes', exact: true })).toBeVisible()
  await showWholeFil(page)
  const fil = filList(page)
  await expect(fil.locator(`[data-fil-key="chat:${chat.id}"]`)).toContainText('Release notes')
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).title).toBe('Release notes')

  // A message and its turn while the dialog is open leave the conversation renamable at the
  // revision it now has.
  ;({ action } = await openChatDetails(page))
  await action('Rename conversation').click()
  await expect(title).toHaveValue('Release notes')
  const before = (await workspace.api(`/api/chats/${chat.id}`)).revision
  const followUp = randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: followUp, text: 'Add the migration notes too' })
  // The conversation's run is reused, so its turn is done once it took the message and succeeded.
  await expect.poll(() => {
    const current = workspace.service.chats.detail(chat.id)
    return current.messages.some(message => message.id === followUp && message.status === 'delivered') && current.execution?.status === 'succeeded'
  }).toBe(true)
  expect((await workspace.api(`/api/chats/${chat.id}`)).revision).not.toBe(before)
  await title.fill('Release notes 0.52')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.locator('.chat-header').getByRole('heading', { name: 'Release notes 0.52', exact: true })).toBeVisible()

  // Another client renames it while the dialog is open: the live title shows, the field keeps what
  // the person typed, and the dialog names the new title before saving replaces it.
  ;({ action } = await openChatDetails(page))
  await action('Rename conversation').click()
  await expect(title).toHaveValue('Release notes 0.52')
  // The finished turn may still update the conversation, so the other client retries on a stale revision.
  await expect(async () => {
    const current = await workspace.api(`/api/chats/${chat.id}`)
    await workspace.api(`/api/chats/${chat.id}`, 'PUT', { revision: current.revision, title: 'Renamed elsewhere' })
  }).toPass()
  await expect(page.locator('.chat-header').getByRole('heading', { name: 'Renamed elsewhere', exact: true })).toBeVisible()
  await expect(dialog.getByRole('alert')).toHaveText('The title changed to “Renamed elsewhere” meanwhile; saving replaces it.')
  // Save follows the current title: the untouched field would restore the earlier one, and the
  // new title itself is nothing to save.
  await expect(title).toHaveValue('Release notes 0.52')
  await expect(dialog.getByRole('button', { name: 'Save', exact: true })).toBeEnabled()
  await title.fill('Renamed elsewhere')
  await expect(dialog.getByRole('button', { name: 'Save', exact: true })).toBeDisabled()
  await title.fill('Racing title')
  expect((await workspace.api(`/api/chats/${chat.id}`)).title).toBe('Renamed elsewhere')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.locator('.chat-header').getByRole('heading', { name: 'Racing title', exact: true })).toBeVisible()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).title).toBe('Racing title')

  // A title changed while saving reads the conversation is named with focus back in the field, even
  // when the live conversation shows it before the read returns, and the next save replaces it.
  ;({ action } = await openChatDetails(page))
  await action('Rename conversation').click()
  await expect(title).toHaveValue('Racing title')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  const renamePath = `**/chats/${chat.id}`
  await title.fill('Found title')
  let renameDuringRead = true
  await page.route(renamePath, async (route) => {
    if (route.request().method() === 'GET' && renameDuringRead) {
      renameDuringRead = false
      const current = await workspace.api(`/api/chats/${chat.id}`)
      await workspace.api(`/api/chats/${chat.id}`, 'PUT', { revision: current.revision, title: 'Automatic title' })
      await page.locator('.chat-header').getByRole('heading', { name: 'Automatic title', exact: true }).waitFor()
    }

    return route.continue()
  })
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog.getByRole('alert')).toHaveText('The title changed to “Automatic title” meanwhile; saving replaces it.')
  await expect(title).toBeFocused()
  await expect(title).toHaveValue('Found title')
  await title.press('Enter')
  await expect(dialog).toHaveCount(0)
  await page.unroute(renamePath)
  await expect(page.locator('.chat-header').getByRole('heading', { name: 'Found title', exact: true })).toBeVisible()

  // A revision that moves between reading and renaming is read once more, unseen.
  let refusals = 1
  let renames = 0
  await page.route(renamePath, (route: Route) => {
    if (route.request().method() !== 'PUT')
      return route.continue()
    renames++
    if (refusals === 0)
      return route.continue()
    refusals--
    return route.fulfill({ status: 409, json: { error: 'This conversation changed. Reload before renaming.' } })
  })
  ;({ action } = await openChatDetails(page))
  await action('Rename conversation').click()
  await expect(title).toHaveValue('Found title')
  await title.fill('Retried title')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.locator('.chat-header').getByRole('heading', { name: 'Retried title', exact: true })).toBeVisible()
  expect(renames).toBe(2)

  // A rename refused again is reported and the field takes focus back, keeping what the person typed.
  refusals = 2
  renames = 0
  ;({ action } = await openChatDetails(page))
  await action('Rename conversation').click()
  await expect(title).toHaveValue('Retried title')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await title.fill('Final title')
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog.getByRole('alert')).toContainText('This conversation changed. Reload before renaming.')
  expect(renames).toBe(2)
  await expect(title).toBeFocused()
  await page.keyboard.press('End')
  await page.keyboard.type('!')
  await expect(title).toHaveValue('Final title!')
  await page.unroute(renamePath)
  await dialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await expect(page.locator('.chat-header').getByRole('heading', { name: 'Final title!', exact: true })).toBeVisible()

  // Phones rename from the sheet, which shows the full title, and focus returns to its ⋯ button.
  await page.setViewportSize({ width: 390, height: 844 })
  ;({ action } = await openChatDetails(page))
  await expect(page.getByRole('dialog', { name: 'Conversation panel', exact: true })).toContainText('Final title!')
  await action('Rename conversation').click()
  await title.fill('Release notes 0.53')
  await title.press('Enter')
  await expect(dialog).toHaveCount(0)
  await expect(details).toBeFocused()
  await expect(page.locator('.chat-header h1')).toContainText('Release notes 0.53')
})

test('conversation deletion is visible, confirmed and permanent on desktop and mobile', async ({ page, workspace }, testInfo) => {
  test.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.store.put('chats', { ...chat, title: 'Finalize the October release' })
  await useRelayForHttpMocks(page)
  await signIn(page, `/chats/${chat.id}`)
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('An unsent draft to remove')

  const dialog = page.getByRole('dialog', { name: /Conversations/ })
  const confirmation = page.getByRole('dialog', { name: 'Delete conversation?', exact: true })
  const { details } = await openChatDetails(page)
  await expect(details.getByRole('button', { name: 'Delete conversation', exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('delete-chat-details-1280.png'), animations: 'disabled' })
  await details.getByRole('button', { name: 'Delete conversation', exact: true }).click()
  await expect(confirmation).toBeVisible()
  await confirmation.getByRole('button', { name: 'Keep conversation' }).click()
  await expect(page.getByRole('button', { name: 'Conversation panel', exact: true })).toBeFocused()
  for (const [width, colorScheme] of [[390, 'light'], [320, 'dark']] as const) {
    await page.setViewportSize({ width, height: width === 390 ? 844 : 900 })
    await page.emulateMedia({ colorScheme })
    await openPhoneConversations(page)
    const remove = dialog.getByRole('button', { name: 'Delete Finalize the October release', exact: true })
    await expect(remove).toBeInViewport()
    await page.screenshot({ path: testInfo.outputPath(`delete-conversations-${width}.png`), animations: 'disabled' })
    await remove.click()
    await expect(confirmation).toContainText('You cannot undo this.')
    await expect(confirmation.getByRole('button', { name: 'Keep conversation' })).toBeFocused()
    await page.screenshot({ path: testInfo.outputPath(`delete-confirmation-${width}.png`), animations: 'disabled' })
    await confirmation.getByRole('button', { name: 'Keep conversation' }).click()
    await expect(dialog.getByRole('link', { name: /Finalize the October release/ })).toBeVisible()
    await dialog.getByRole('button', { name: 'Close conversations' }).click()
  }

  await openPhoneConversations(page)
  await dialog.getByRole('button', { name: 'Delete Finalize the October release', exact: true }).click()
  const deletionUrl = `**/api/chats/${chat.id}`
  await page.route(deletionUrl, route => route.request().method() === 'DELETE'
    ? route.fulfill({ status: 503, json: { error: 'Deletion is temporarily unavailable. Try again.' } })
    : route.continue())
  await confirmation.getByRole('button', { name: 'Delete now', exact: true }).click()
  await expect(confirmation.getByRole('alert')).toContainText('Deletion is temporarily unavailable.')
  await expect(confirmation.getByRole('button', { name: 'Delete now', exact: true })).toBeEnabled()
  expect(workspace.service.store.get('chats', chat.id)).toBeDefined()
  await page.unroute(deletionUrl)
  await confirmation.getByRole('button', { name: 'Delete now', exact: true }).click()
  await expect(confirmation).toHaveCount(0)
  await expect(dialog).toHaveCount(0)
  await expect(page).toHaveURL(new RegExp(`${workspacePath('/chats')}$`))
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
  await expect.poll(() => workspace.service.store.get('chats', chat.id)).toBeUndefined()
  await openPhoneConversations(page)
  await expect(dialog.getByRole('link', { name: /Finalize the October release/ })).toHaveCount(0)
})

test('permanently deleting a chat removes its quota-limited unsent draft from browser storage', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, `/chats/${chat.id}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await expect(composer).toBeEditable()
  await fillSessionStorage(page)

  const text = 'Private unsent text to delete along with the conversation'
  const backups = () => page.evaluate(text => Object.keys(localStorage)
    .filter(key => key.startsWith('cairn-working-drafts:') && localStorage.getItem(key)?.includes(text)), text)
  await composer.fill(text)
  expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(false)
  await expect.poll(backups).toHaveLength(1)

  await (await openChatDetails(page)).action('Delete conversation').click()
  await page.getByRole('button', { name: 'Delete now', exact: true }).click()
  await expect(page).toHaveURL(new RegExp(`${workspacePath('/chats')}$`))
  await expect(composer).toHaveValue('')
  await expect.poll(() => workspace.service.store.get('chats', chat.id)).toBeUndefined()
  expect(await backups()).toEqual([])
})

test('deletion from another client removes the open transcript', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const message = 'Private conversation removed remotely'
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: message })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 20000 }).toBe('succeeded')
  await signIn(page, `/chats/${chat.id}`)
  await expect(page.locator('.activity-message').getByText(message, { exact: true }).first()).toBeVisible({ timeout: 30000 })
  await workspace.api(`/api/chats/${chat.id}`, 'DELETE', {})
  await expect(page.locator('.activity-message').getByText(message, { exact: true })).toHaveCount(0)
  await expect.poll(() => workspace.service.store.get('chats', chat.id), { timeout: 20000 }).toBeUndefined()
  await page.reload()
  await expect(page.getByRole('alert').filter({ hasText: 'Chat not found' })).toBeVisible({ timeout: 20000 })
  await expect(page.locator('.activity-message').getByText(message, { exact: true })).toHaveCount(0)
})

test('an explicit immediate result replaces the wait despite changed wording', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Check the review')
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  const wakeup = {
    id: randomUUID(),
    messageId: detail.execution.chatExecution.messageId,
    reason: 'Original wait',
    seconds: 420,
    createdAt: Date.now(),
    wakeAt: Date.now() + 420000,
    condition: { type: 'task_finished', chatId: 'dependency' },
  }
  workspace.service.store.event(chat.id, 'chat.wait', wakeup.reason, wakeup)
  // Real histories keep the marker on the event, independently of its display text.
  workspace.service.store.event(chat.id, 'chat.wait_ready', 'Result available', {
    immediate: true,
    reason: 'Review finished',
    state: 'completed',
    type: 'task_finished',
    chatId: 'dependency',
    status: 'succeeded',
  })
  await workspace.restart()
  await signIn(page, `/chats/${chat.id}`)
  const cards = page.locator('.chat-wait')
  await expect(cards).toHaveCount(2)
  await expect(cards.first()).toContainText('Replaced by a later wait call')
  await expect(cards.last()).toContainText('The result was already available')
  await expect(cards.last()).toContainText('Review finished')
  await expect(cards.last()).toContainText('The task finished')
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await cards.last().scrollIntoViewIfNeeded()
    await expect(cards.last()).toBeVisible()
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    await page.screenshot({ path: test.info().outputPath(`immediate-wait-${width}.png`), animations: 'disabled' })
  }
})

test('a plugin condition wait reads in its plugin\'s words, with generic fallbacks', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Merge once CI passes')
  const detail = await workspace.api(`/api/chats/${chat.id}`)
  const wakeup = {
    id: randomUUID(),
    messageId: detail.execution.chatExecution.messageId,
    reason: 'Merge once CI passes',
    seconds: 1800,
    createdAt: Date.now() - 600000,
    wakeAt: Date.now() + 1200000,
    condition: {
      type: 'plugin',
      pluginId: 'github',
      conditionType: 'github_pr_checks',
      input: { prNumber: 7, headSha: 'a'.repeat(40) },
    },
    display: { title: 'Waiting for required checks on PR #7', short: 'PR #7 checks', details: ['aaaaaaa'] },
  }
  workspace.service.store.waitObservationSource(chat.id, wakeup.id, wakeup.condition, wakeup.display)
  workspace.service.store.event(chat.id, 'chat.wait', wakeup.reason, wakeup)
  const observation = {
    state: 'completed',
    type: 'github_pr_checks',
    pluginResult: {
      pluginId: 'github',
      repository: 'fixture/repo',
      prNumber: 7,
      conclusion: 'success',
    },
    display: { tone: 'ok', title: 'Required checks passed', detail: '4 checks' },
  }
  workspace.service.store.waitObservationSource(chat.id, wakeup.id, wakeup.condition, observation)
  workspace.service.store.event(chat.id, 'chat.wait_ready', 'Wait condition resolved', {
    ...observation,
    waitSourceId: wakeup.id,
    waitCondition: wakeup.condition,
  })
  workspace.service.store.event(chat.id, 'chat.wakeup', wakeup.reason, { ...wakeup, observation })
  // A plugin result without its own words, already available when the agent asked.
  const nightly = {
    type: 'plugin',
    pluginId: 'github',
    conditionType: 'github_nightly',
    input: {},
  }
  const nightlyResult = { state: 'completed', type: 'github_nightly', pluginResult: { pluginId: 'github', conclusion: 'action_required' } }
  const nightlyId = randomUUID()
  workspace.service.store.waitObservationSource(chat.id, nightlyId, nightly, nightlyResult)
  workspace.service.store.event(chat.id, 'chat.wait_ready', 'Wait condition already completed', {
    ...nightlyResult,
    immediate: true,
    reason: 'Check the nightly build',
    waitSourceId: nightlyId,
    waitCondition: nightly,
  })
  await workspace.restart()
  await signIn(page, `/chats/${chat.id}`)
  const cards = page.locator('.chat-wait')
  await expect(cards).toHaveCount(2)
  await expect(cards.first()).toContainText('Required checks passed')
  await expect(cards.first()).toContainText('PR #7 checks · 4 checks')
  await expect(cards.first().getByRole('link', { name: 'PR #7' })).toHaveAttribute('href', 'https://github.com/fixture/repo/pull/7')
  await expect(cards.last()).toContainText('Action required')
  await expect(cards.last()).toContainText('A condition · The result was already available')
  await expect(cards.filter({ hasText: /GitHub|unreachable/ })).toHaveCount(0)
})

test('a goal continues turn after turn until the agent completes it', async ({ page, workspace }) => {
  await signIn(page, '/chats')
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  // Touch keyboards keep Enter for new lines.
  const send = page.locator('.chat-composer button[type=submit]')

  // Without an objective or a goal to change, nothing is sent and the draft stays.
  await composer.fill('/goal')
  await expect(page.getByTestId('goal-hint')).toBeVisible()
  await send.click()
  await expect(page.getByText('Describe what to achieve after /goal.')).toBeVisible()
  await expect(composer).toHaveValue('/goal')

  await composer.fill('/goal fixture:goal finish every step')
  await send.click()
  const bar = page.getByTestId('goal-bar')
  await expect(bar).toContainText('fixture:goal finish every step')
  await expect(bar).toContainText('Goal complete', { timeout: 25000 })
  await expect(page.getByTestId('goal-continuation')).toHaveCount(2)
  await expect(page.locator('.chat-wait')).toHaveCount(0)
  // Automatic turns add no message in the person's name.
  await expect(page.locator('.user-bubble')).toHaveCount(1)

  await bar.getByRole('button', { name: /finish every step/ }).click()
  await expect(bar).toContainText('Every fixture step is done.')
  await expect(bar).toContainText('2 of 50 automatic turns')
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expect(bar).toBeVisible()
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
    await page.screenshot({ path: test.info().outputPath(`goal-${width}.png`), animations: 'disabled' })
  }

  const id = (await workspace.api('/api/chats')).find((chat: { goal?: unknown }) => chat.goal).id
  await expect.poll(async () => (await workspace.api(`/api/chats/${id}`)).wakeup ?? null).toBeNull()
  await composer.fill('/goal clear')
  await send.click()
  await expect(bar).toHaveCount(0)
  await expect(composer).toHaveValue('')
})

function headerAttentionDot(page: Page) {
  return page.getByRole('button', { name: 'Conversation panel', exact: true }).locator(':scope > span[aria-hidden="true"]')
}

test('context usage shows the latest request and an explicit compaction keeps the visible history', async ({ page, workspace }, testInfo) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Measure the context' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 15000 }).toBe('succeeded')
  const opened = await workspace.api(`/api/chats/${chat.id}`)
  const before = opened.execution
  await signIn(page, `/chats/${chat.id}`)

  // Codex reports the latest request (40,900 tokens), not the thread's cumulative total. The header
  // mentions the context only once the window is nearly full; the ⋯ menu always shows it.
  const earlierReply = page.getByRole('region', { name: 'Conversation', exact: true })
    .getByText('Ready for the next step.', { exact: true })
  await expect(earlierReply).toBeVisible()
  await expect(headerAttentionDot(page)).toHaveCount(0)
  let { details, action } = await openChatDetails(page)
  await expect(details.getByTestId('context-usage')).toContainText('41K / 258K · 16%')
  await details.getByTestId('context-usage').click()
  await expect(details).toContainText('40,900 of 258,400 tokens (16%)')
  await expect(details).toContainText('36,000 tokens read from cache')
  await page.screenshot({ path: testInfo.outputPath('context-details.png'), animations: 'disabled' })
  await page.keyboard.press('Escape')
  await action('Compact context').click()
  const confirmation = page.getByRole('dialog', { name: 'Compact the agent context?', exact: true })
  await expect(confirmation).toContainText('Every message stays visible')
  await confirmation.getByRole('button', { name: 'Compact context', exact: true }).click()
  await expect(confirmation).toHaveCount(0)

  const divider = page.getByTestId('context-compaction')
  // The divider arrives with the worker's first compaction event. Check its count and completion together.
  await expect(divider).toHaveText([/Context compacted/], { timeout: 15000 })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).contextUsage?.contextTokens).toBe(6200)
  await expect(headerAttentionDot(page)).toHaveCount(0)
  ;({ details } = await openChatDetails(page))
  await expect(details.getByTestId('context-usage')).toContainText('≈ 6K / 258K · 2%')
  await closeChatDetails(page)
  // The earlier reply and request stay in the transcript; no reply or new finish is invented.
  await expect(earlierReply).toBeVisible()
  await expect(page.locator('.user-bubble').filter({ hasText: 'Measure the context' })).toBeVisible()
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).compaction?.available).toBe(true)
  const after = await workspace.api(`/api/chats/${chat.id}`)
  expect(after.execution.status).toBe('succeeded')
  expect(after.execution.finishedAt).toBe(before.finishedAt)
  expect(after.execution.summary).toBe(before.summary)
  // The compaction is not a chat message.
  expect(after.messages).toEqual(opened.messages)
  expect(after.contextUsage).toEqual({
    contextTokens: 6200,
    contextWindow: 258400,
    cachedTokens: null,
    estimated: true,
  })

  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 844 })
      await divider.scrollIntoViewIfNeeded()
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
      await page.screenshot({ path: testInfo.outputPath(`context-compaction-${colorScheme}-${width}.png`), animations: 'disabled' })
    }
  }

  // On phones the details sheet carries the same measurement and action.
  ;({ details, action } = await openChatDetails(page))
  await details.getByTestId('context-usage').click()
  await expect(details).toContainText('Estimated by the coding agent')
  await action('Conversation').click()
  await expect(action('Compact context')).toBeEnabled()
  await page.screenshot({ path: testInfo.outputPath('context-details-phone.png'), animations: 'disabled' })
  await closeChatDetails(page)
})

test('a nearly full context is measured on desktop, and its compaction dialog returns focus to the panel button', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Measure the context')
  await page.setViewportSize({ width: 1280, height: 844 })
  await signIn(page, `/chats/${chat.id}`)

  // The panel keeps the exact measurement and compaction close at hand.
  const contextUsage = {
    contextTokens: 227400,
    contextWindow: 258400,
    cachedTokens: null,
    estimated: false,
  }
  workspace.service.store.updateRun(chat.id, { contextUsage })
  await page.reload()
  await expect(headerAttentionDot(page)).toBeVisible()
  const indicator = page.getByTestId('context-usage')
  await openChatDetails(page)
  await indicator.click()
  await expect(page.getByTestId('conversation-panel')).toContainText('227,400 of 258,400 tokens (88%)')
  workspace.service.store.updateRun(chat.id, { contextUsage: { ...contextUsage, estimated: true } })
  await page.reload()
  let { action } = await openChatDetails(page)
  await indicator.click()
  await expect(page.getByTestId('conversation-panel')).toContainText('Estimated by the coding agent')
  await expect(headerAttentionDot(page)).toBeVisible()
  await action('Conversation').click()
  await action('Compact context').click()
  const confirmCompaction = page.getByRole('dialog', { name: 'Compact the agent context?', exact: true })
  await expect(confirmCompaction).toBeVisible()
  // Cancelling returns to the floating panel button.
  await page.keyboard.press('Escape')
  await expect(confirmCompaction).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Conversation panel', exact: true })).toBeFocused()
  await (await openChatDetails(page)).action('Compact context').click()
  await confirmCompaction.getByRole('button', { name: 'Compact context', exact: true }).click()
  await expect(confirmCompaction).toHaveCount(0)
  await expect(page.getByTestId('context-compaction')).toHaveText(/Context compacted/, { timeout: 15000 })
  await expect(headerAttentionDot(page)).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Conversation panel', exact: true })).toBeFocused()

  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).compaction?.available, { timeout: 15000 }).toBe(true)
  ;({ action } = await openChatDetails(page))
  await action('Compact context').focus()
  await expect(action('Compact context')).toBeFocused()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:chat-hang' })
  await expect(page.getByRole('button', { name: 'Close conversation panel' })).toBeFocused({ timeout: 15000 })
  await expect(action('Compact context')).toBeDisabled()
  await page.keyboard.press('Escape')
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
})

test('compaction is unavailable while a turn runs and explains why', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:chat-hang' })
  await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).execution?.status, { timeout: 15000 }).toBe('running')
  await signIn(page, `/chats/${chat.id}`)
  const { details, action } = await openChatDetails(page)
  await expect(action('Compact context')).toBeDisabled()
  await expect(action('Compact context')).toHaveAccessibleDescription('Wait for the current turn to finish before compacting.')
  await expect(details).toContainText('Wait for the current turn to finish before compacting.')
  await expect(workspace.api(`/api/chats/${chat.id}/compact`, 'POST', {})).rejects.toThrow(/Wait for the current turn to finish/)
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
})

for (const state of ['open', 'away from Cairn', 'away with local storage at quota', 'away with local storage at quota and a rate-limited confirmation'] as const) {
  test(`deleting a conversation clears its UUID and slug drafts from a tab that is ${state}`, async ({ page, workspace }) => {
    const limited = state === 'away with local storage at quota and a rate-limited confirmation'
    const quota = state === 'away with local storage at quota' || limited

    // Both tabs need real reads before the returning tab can confirm deletion.
    // Start with a fresh request budget so only the intentional 429 affects confirmation.
    if (quota)
      await workspace.restart()

    const chat = await workspace.api('/api/chats', 'POST', {})
    // Another conversation deleted elsewhere: its draft goes too, whether or not cleanup has
    // removed the record yet.
    const deleted = quota ? await workspace.api('/api/chats', 'POST', {}) : undefined
    if (deleted) {
      await useRelayForHttpMocks(page)
      workspace.service.store.put('chats', { ...deleted, lifecycle: 'deleted' })
    }

    const conversation = workspacePath(`/chats/${chat.slug}`)
    await signIn(page, `/chats/${chat.id}`)

    const uidDraft = 'Unsent text in the first tab'
    const slugDraft = 'Unsent text stored before the slug resolved'
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    await composer.fill(uidDraft)
    // The deleted conversation's draft can be read as soon as it is seeded, before the tab leaves.
    const readOtherDeleted = deleted && page.waitForResponse(response => new URL(response.url()).pathname.endsWith(`/api/chats/${deleted.slug}`))
    // Seed the provisional slug copy left by editing before the first stream resolves.
    await page.evaluate(({
      id,
      slug,
      uidDraft,
      slugDraft,
      deletedSlug,
    }) => {
      const key = Object.keys(sessionStorage).find(key => key.endsWith(`:${id}`) && sessionStorage.getItem(key) === uidDraft)
      if (!key)
        throw new Error('Expected the resolved UUID draft')
      sessionStorage.setItem(key.slice(0, -id.length) + slug, slugDraft)
      if (deletedSlug)
        sessionStorage.setItem(key.slice(0, -id.length) + deletedSlug, 'Unsent text in another deleted conversation')
    }, {
      id: chat.id,
      slug: chat.slug,
      uidDraft,
      slugDraft,
      deletedSlug: deleted?.slug,
    })

    if (state !== 'open')
      await page.goto('about:blank')

    const tab = await page.context().newPage()
    try {
      await tab.goto(new URL(conversation, workspace.url).href)
      await openChatDetails(tab)
      if (quota)
        await fillBrowserStorage(tab, 'localStorage')

      await tab.getByRole('button', { name: 'Delete conversation', exact: true }).click()
      await tab.getByRole('button', { name: 'Delete now', exact: true }).click()
      await expect(tab).toHaveURL(new RegExp(`${workspacePath('/chats')}$`))
      if (quota) {
        await expect.poll(() => workspace.service.store.get('chats', chat.id)).toBeUndefined()
        expect(await tab.evaluate(() => Object.keys(localStorage).filter(key => key.startsWith('cairn-draft-deleted:')))).toEqual([])
      }

      const readDeleted = (status: number) => page.waitForResponse(response => response.status() === status
        && new URL(response.url()).pathname.endsWith(`/api/chats/${chat.id}`))
      if (limited) {
        await page.route(`**/api/chats/${chat.id}`, route => route.fulfill({
          status: 429,
          headers: { 'Retry-After': '2' },
          json: { error: 'Too many requests' },
        }), { times: 1 })
      }

      const rateLimited = limited && readDeleted(429)
      if (state !== 'open')
        await page.goto(new URL(workspacePath('/chats'), workspace.url).href)
      await expect(composer).toHaveValue('')
      if (rateLimited) {
        await rateLimited
        expect([200, 404]).toContain((await readOtherDeleted!).status())
        expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), uidDraft)).toBe(true)

        const now = await page.evaluate(() => Date.now())
        await page.clock.setFixedTime(new Date(now + 2100))
        const retried = readDeleted(404)
        const navigationRequests: string[] = []
        page.on('request', (request) => {
          if (request.isNavigationRequest())
            navigationRequests.push(request.url())
        })
        // A new conversation publishes another active list on the live Fil stream.
        await workspace.api('/api/chats', 'POST', {})
        await retried
        expect(navigationRequests).toEqual([])
      }

      await expect.poll(() => page.evaluate(({ id, slug }) => Object.keys(sessionStorage)
        .filter(key => key.startsWith('cairn-chat-draft') && [id, slug].some(chat => key.endsWith(`:${chat}`) || key.endsWith(`:${chat}:plan`))), { id: chat.id, slug: chat.slug })).toEqual([])
      if (readOtherDeleted) {
        expect([200, 404]).toContain((await readOtherDeleted).status())
        await expect.poll(() => page.evaluate(() => Object.values(sessionStorage))).not.toContain('Unsent text in another deleted conversation')
      }
    }
    finally {
      await tab.close()
    }
  })
}

test('returning from Account reconciles a provisional slug draft and reload keeps the newer UUID draft', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  const title = 'Conversation resolved while Account is open'
  workspace.service.store.put('chats', { ...chat, title })
  const path = workspacePath(`/chats/${chat.slug}`)
  const streams = /\/api\/chats(?:\/[^/?]+)?\/stream(?:\?|$)/
  const hold = Promise.withResolvers<void>()
  const delay = async (route: Route) => {
    await hold.promise
    await route.continue()
  }

  await useRelayForHttpMocks(page)
  await page.route(streams, delay)
  try {
    await page.goto(path)
    await signIn(page)
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    const original = 'Written on the slug URL before resolution'
    await composer.fill(original)
    const provisional = await page.evaluate((text) => {
      const key = Object.keys(sessionStorage).find(key => sessionStorage.getItem(key) === text)
      if (!key)
        throw new Error('Expected the provisional draft in sessionStorage')
      return { key, meta: sessionStorage.getItem(key.replace('cairn-chat-draft:', 'cairn-chat-draft-meta:'))! }
    }, original)
    expect(provisional.key).toMatch(new RegExp(`:${chat.slug}$`))

    await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
    await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
    await expect(page.getByRole('region', { name: 'Profile', exact: true })).toBeVisible()
    const list = page.waitForResponse(response => /\/api\/chats\/stream(?:\?|$)/.test(response.url()) && response.ok())
    hold.resolve()
    await list
    await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
    await expect(page.getByRole('heading', { name: title, exact: true })).toBeVisible()
    await expect(composer).toHaveValue(original)
    expect(await page.evaluate(key => sessionStorage.getItem(key), provisional.key)).toBeNull()

    const replacement = 'Newer text written under the UUID'
    await composer.fill(replacement)
    await page.evaluate(({ key, meta, text }) => {
      // Re-create a stale alias left by a previous build after the UUID edit.
      sessionStorage.setItem(key, text)
      sessionStorage.setItem(`${key}:plan`, 'true')
      sessionStorage.setItem(key.replace('cairn-chat-draft:', 'cairn-chat-draft-meta:'), meta)
    }, { ...provisional, text: original })

    await page.reload()
    await expect(page.getByRole('heading', { name: title, exact: true })).toBeVisible()
    await expect(composer).toHaveValue(replacement)
    expect(await page.evaluate(key => sessionStorage.getItem(key), provisional.key)).toBeNull()
  }
  finally {
    hold.resolve()
    await page.unroute(streams, delay)
  }
})

isolatedWorkspaceTest('conversation panel navigates prompts beside the chat and closes on phones', async ({ page, workspace }) => {
  isolatedWorkspaceTest.setTimeout(90000)
  initializeRepository(workspace.projectPath)
  const project = workspace.service.store.projects()[0]!
  const chat = await workspace.api('/api/chats', 'POST', { projectId: project.id })
  const prompts = ['Compare two release strategies', 'Show me the changes', 'Prepare a checklist', 'Run the tests', 'Summarize the results', 'Review the mobile layout']
  for (const prompt of prompts)
    await sendMessageAndWaitForSuccess(workspace, chat.id, prompt)

  await useRelayForHttpMocks(page)
  await page.route('**/api/projects', route => route.fulfill({
    json: { projects: [{ ...project, origin: 'https://github.com/example/design.git' }] },
  }))
  await page.setViewportSize({ width: 1440, height: 800 })
  await signIn(page, `/chats?project=${project.id}`)
  const draft = await openChatDetails(page)
  await expect(draft.details.getByRole('link', { name: 'Open Design system on GitHub' })).toHaveAttribute('href', 'https://github.com/example/design')
  await closeChatDetails(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const trigger = page.getByRole('button', { name: 'Conversation panel', exact: true })
  await expect(page.locator('.user-bubble')).toHaveCount(prompts.length)
  await expect(page.getByRole('button', { name: 'Jump to question' })).toHaveCount(0)
  const header = page.locator('.chat-header')
  await header.locator('h1 button').click()
  const preview = page.getByRole('dialog', { name: 'Conversation title' })
  await expect(preview).toContainText(project.name)
  await page.keyboard.press('Escape')
  const headerWidth = (await header.boundingBox())!.width
  await trigger.click()
  const panel = page.getByRole('complementary', { name: 'Conversation panel' })
  const expand = panel.getByRole('button', { name: 'Messages', exact: true })
  await expect(panel.getByRole('link', { name: 'Open Design system on GitHub' })).toHaveAttribute('href', 'https://github.com/example/design')
  await expect(panel.getByRole('link', { name: 'VS Code Web' })).toHaveCount(0)
  await expect(panel.getByText('Unknown machine')).toHaveCount(0)
  await page.screenshot({ animations: 'disabled', path: isolatedWorkspaceTest.info().outputPath('conversation-overview.png') })
  await expand.click()
  const items = panel.getByTestId('panel-prompts').getByRole('button')
  await expect(items).toContainText(prompts.toReversed())
  await expect(panel.getByRole('link', { name: 'Open Design system on GitHub' })).toBeHidden()
  await expect.poll(() => panel.evaluate((el) => {
    const card = el.getBoundingClientRect()
    const header = document.querySelector('.chat-header button')!.getBoundingClientRect()
    return card.top >= header.bottom && card.bottom < innerHeight
      && card.right < innerWidth && el.scrollWidth <= el.clientWidth
  })).toBe(true)
  await panel.evaluate(el => Promise.all(el.getAnimations().map(animation => animation.finished)))
  expect((await header.boundingBox())!.width).toBe(headerWidth)
  const scroll = page.locator('.activity-scroll')
  const before = await panel.boundingBox()
  await scroll.evaluate(el => el.scrollTo(0, 0))
  await expect(scroll).toHaveJSProperty('scrollTop', 0)
  await scroll.evaluate(el => el.scrollTo(0, el.scrollHeight))
  await expect.poll(() => scroll.evaluate(el => el.scrollTop)).toBeGreaterThan(0)
  expect((await panel.boundingBox())!.y).toBe(before!.y)
  await page.screenshot({ animations: 'disabled', path: isolatedWorkspaceTest.info().outputPath('conversation-panel.png') })
  const hour = (await items.first().locator('time').textContent())!
  await panel.getByRole('searchbox').fill(hour)
  await expect(items.first()).toContainText(hour)
  await panel.getByRole('searchbox').fill('STRATEGIES')
  await expect(items).toHaveCount(1)
  await items.first().click()
  await expect(page.locator('[data-prompt]').first()).toBeFocused()
  await expect(panel).toBeVisible()
  await panel.getByRole('button', { name: 'Latest messages' }).click()
  await expect.poll(() => scroll.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1)
  await panel.getByRole('button', { name: 'Close conversation panel' }).click()
  await expect(trigger).toBeFocused()
  await expect(panel).toHaveCount(0)

  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: 'dark' })
  await trigger.click()
  const sheet = page.getByRole('dialog', { name: 'Conversation panel' })
  await expect(sheet).toBeVisible()
  await expect(sheet).toBeInViewport({ ratio: 0.99 })
  const bounds = (await sheet.boundingBox())!
  expect(bounds.height).toBeCloseTo(844, 0)
  expect(bounds.width).toBeLessThan(390)
  expect(bounds.x + bounds.width).toBeCloseTo(390, 0)
  expect(bounds.y + bounds.height / 2).toBeCloseTo(844 / 2, 0)
  await page.screenshot({ animations: 'disabled', path: isolatedWorkspaceTest.info().outputPath('conversation-sheet.png') })
  await sheet.getByRole('button', { name: 'Messages', exact: true }).click()
  await sheet.getByRole('searchbox').fill('Review')
  await sheet.getByRole('button', { name: 'Overview', exact: true }).click()
  await sheet.getByRole('button', { name: 'Messages', exact: true }).click()
  await expect(sheet.getByRole('searchbox')).toHaveValue('Review')
  await sheet.getByRole('button', { name: /Review the mobile layout/ }).click()
  await expect(sheet).toBeHidden()
  await expect(page.locator('[data-prompt]').last()).toBeFocused()
})

// Both source turns need a free worker, independent of earlier interrupted conversations.
isolatedWorkspaceTest('fork a conversation at a delivered message and continue independently', async ({ page, workspace }) => {
  isolatedWorkspaceTest.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const first = 'Compare two release strategies'
  const later = 'Choose the second strategy'
  await sendMessageAndWaitForSuccess(workspace, chat.id, first)
  await sendMessageAndWaitForSuccess(workspace, chat.id, later)

  const source = workspace.service.chats.detail(chat.id)
  expect(source.messages.map(({ text, status }) => ({ text, status }))).toEqual([
    { text: first, status: 'delivered' },
    { text: later, status: 'delivered' },
  ])

  await signIn(page, `/chats/${chat.id}`)
  const messages = page.locator('.user-bubble')
  await expect(messages.filter({ hasText: later })).toBeVisible()
  await (await openChatDetails(page)).action('Fork conversation').click()
  const dialog = page.getByRole('dialog', { name: 'Fork conversation' })
  await expect(dialog.getByRole('combobox').locator('option:checked')).toHaveText('Latest message')
  await dialog.getByRole('button', { name: 'Cancel' }).click()

  await page.evaluate(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: async (value: string) => { document.body.dataset.copied = value } },
    })
  })
  const reply = page.locator('article.chat-message[data-item-id]').first()
  await reply.hover()
  await expect(reply.locator('.message-actions')).toHaveCSS('opacity', '1')
  await reply.getByRole('button', { name: 'Fork from this message' }).click()
  await expect(dialog.getByRole('combobox').locator('option:checked')).toHaveText(/^Agent · /)
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  const original = page.locator('article.chat-message').filter({ has: messages.filter({ hasText: first }) })
  await original.hover()
  await expect(original.locator('.message-actions')).toHaveCSS('opacity', '1')
  await original.getByRole('button', { name: 'Copy message' }).click()
  await expect(page.locator('body')).toHaveAttribute('data-copied', first)
  await original.getByRole('button', { name: 'Fork from this message' }).click()
  await expect(dialog.getByRole('combobox').locator('option:checked')).toHaveText(`You · ${first}`)
  await dialog.getByRole('button', { name: 'Fork', exact: true }).click()
  await expect(page.locator('.chat-header').getByRole('heading')).toHaveText(/^Fork · /)
  await expect(messages.filter({ hasText: first })).toBeVisible()
  await expect(messages.filter({ hasText: later })).toHaveCount(0)
  await page.reload()
  await expect(messages.filter({ hasText: first })).toBeVisible()
  const followup = 'Choose the first strategy instead'
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill(followup)
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(messages.filter({ hasText: followup })).toBeVisible()
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await expect(messages.filter({ hasText: later })).toBeVisible()
  await expect(messages.filter({ hasText: followup })).toHaveCount(0)
})

isolatedWorkspaceTest('the floating composer expands on focus and keeps a draft while reading', async ({ page, workspace }) => {
  isolatedWorkspaceTest.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const prompt = 'Review the mobile layout.'
  const reply = 'The layout fits on a phone.'
  workspace.service.chatRun(chat.id, prompt)
  workspace.service.store.seedEvents(chat.id, [
    { type: 'chat.user', text: prompt, payload: { messageId: randomUUID(), text: prompt } },
    { type: 'item.completed', text: reply, payload: { item: { id: 'reply', type: 'agent_message', text: reply } } },
  ])

  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' })
  await signIn(page, `/chats/${chat.id}`)
  await expect(page.locator('.activity-message').filter({ hasText: reply })).toBeVisible()
  const input = page.getByRole('textbox', { name: 'Message', exact: true })
  const expand = page.getByRole('button', { name: 'Expand composer' })
  const form = page.locator('.chat-composer')
  await expect(expand).toBeVisible()
  await expect.poll(() => form.evaluate(el => el.getBoundingClientRect().height)).toBeLessThan(62)
  await expect(page.locator('.chat-dock')).toHaveCSS('background-image', 'none')
  await expect.poll(() => form.evaluate(el => getComputedStyle(el).backdropFilter)).toContain('blur')
  await expect(input).toHaveCSS('padding-top', '10px')
  await expect(input).toHaveCSS('line-height', '24px')
  // A tap above the text baseline still belongs to the field.
  await form.click({ position: { x: 150, y: 10 } })
  await expect(input).toBeFocused()
  await expect(page.getByRole('button', { name: 'Collapse composer' })).toBeVisible()
  await expect.poll(() => form.evaluate(el => el.getBoundingClientRect().height)).toBeGreaterThan(80)
  await input.fill('Check the keyboard too.')
  await page.locator('.user-bubble').filter({ hasText: prompt }).click()
  await expect(expand).toBeVisible()
  await expand.click()
  await expect(input).toBeFocused()
  await expect(input).toHaveValue('Check the keyboard too.')
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled()
  await input.press('Escape')
  await expect(input).not.toBeFocused()
  await expect(expand).toBeVisible()
  await input.focus()
  await page.keyboard.insertText(' More')
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled()
  await expectSingleScroll(page)
})

test('an action pressed while the conversation panel is still appearing opens on release', async ({ page, workspace }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  await page.setViewportSize({ width: 1440, height: 900 })
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, `/chats/${chat.id}`)
  const trigger = page.getByRole('button', { name: 'Conversation panel', exact: true })
  await expect(trigger).toBeVisible()

  // Hold the entrance at its start, so the press and the release fall on either side of it.
  // Lengthening whatever it animates keeps a stalled frame from skipping it.
  await page.addStyleTag({ content: '.conversation-panel-enter-active { transition-duration: 60s !important; }' })
  const firstFrame = await trigger.evaluate(async (button: HTMLElement) => {
    button.click()
    await Promise.resolve()
    const { pointerEvents } = getComputedStyle(document.querySelector('aside[aria-label="Conversation panel"]')!)
    let entrance: Animation[] = []
    while (!entrance.length) {
      await new Promise(requestAnimationFrame)
      entrance = document.querySelector('aside[aria-label="Conversation panel"]')?.getAnimations() ?? []
    }

    for (const animation of entrance) {
      animation.pause()
      animation.currentTime = 0
    }

    return pointerEvents
  })
  expect(firstFrame).toBe('auto')
  const panel = page.getByRole('complementary', { name: 'Conversation panel' })
  const rename = (await panel.getByRole('button', { name: 'Rename conversation' }).boundingBox())!
  // The edge nearest the window: any movement towards the panel's resting place leaves it behind.
  await page.mouse.move(rename.x + rename.width - 4, rename.y + rename.height / 2)
  await page.mouse.down()
  await panel.evaluate(element => element.getAnimations().forEach(animation => animation.finish()))
  await page.mouse.up()
  await expect(page.getByRole('dialog', { name: 'Rename conversation' })).toBeVisible()
})

for (const dismissal of ['Escape', 'transcript click'] as const) {
  isolatedWorkspaceTest(`a slow send does not reopen the floating composer after dismissal by ${dismissal}`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const chat = await workspace.api('/api/chats', 'POST', {})
    await sendMessageAndWaitForSuccess(workspace, chat.id, 'Review the mobile layout.')
    await signIn(page, `/chats/${chat.id}`)
    const input = page.getByRole('textbox', { name: 'Message', exact: true })
    const expand = page.getByRole('button', { name: 'Expand composer' })
    await expect(expand).toBeVisible()

    const { promise: gate, resolve: release } = Promise.withResolvers<void>()
    const messages = `**/api/chats/${chat.id}/messages`
    await page.route(messages, async (route) => {
      await gate
      await route.continue()
    })
    await input.fill('Check the keyboard too.')
    const pending = page.waitForRequest(messages)
    try {
      if (dismissal === 'Escape')
        await input.press('Control+Enter')
      else
        await page.getByRole('button', { name: 'Send', exact: true }).click()
      await pending
      if (dismissal === 'Escape')
        await input.press('Escape')
      else
        await page.locator('.user-bubble').first().click()
      await expect(input).not.toBeFocused()
    }
    finally { release() }

    await expect(input).toHaveValue('')
    await expect(expand).toBeVisible({ timeout: 15000 })
    await expect(input).not.toBeFocused()
  })
}

test('a refused pause on a phone gives way to the reason', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review. fixture:hang' })
  await useRelayForHttpMocks(page)
  await page.route('**/pause', route => route.fulfill({ status: 503, json: { error: 'The installation is busy' } }))
  await page.setViewportSize({ width: 390, height: 844 })
  await signIn(page, `/chats/${chat.id}`)
  const { details } = await openChatDetails(page)

  try {
    await details.getByRole('button', { name: 'Pause the queue', exact: true }).click()
    await expect(details).toBeHidden()
    await expect(page.getByRole('alert').filter({ hasText: 'The installation is busy' })).toBeVisible()
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
  }
})

isolatedWorkspaceTest('schedule a message, review a suggestion and return from the calendar', async ({ page, workspace }) => {
  const planSettings = await workspace.api('/api/settings/chat-plan')
  await workspace.api('/api/settings/chat-plan', 'PUT', { ...planSettings, enabled: true })
  const chat = await workspace.api('/api/chats', 'POST', {})
  const path = `/api/chats/${chat.id}`
  test.setTimeout(60000)
  await workspace.api(`${path}/messages`, 'POST', { id: randomUUID(), text: 'Checkout · Error rate' })
  await expect.poll(() => workspace.service.chats.detail(chat.id).execution?.status, { timeout: 20000 }).toBe('succeeded')
  const reply = 'The fix is live. I suggest checking the error rate again after a full day of traffic.'
  workspace.service.store.event(chat.id, 'item.completed', reply, { item: { id: 'report', type: 'agent_message', text: reply } })
  const followup = 'Compare the checkout error rate with yesterday’s baseline and report any regression.'
  await signIn(page, `/chats/${chat.id}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill(followup)

  const plan = page.getByTestId('plan-toggle')
  const schedule = page.getByRole('button', { name: 'Schedule message' })
  await plan.click()
  await expect(schedule).toHaveCount(0)
  await plan.click()
  await schedule.click()
  const modal = page.getByRole('dialog', { name: 'Schedule message' })
  await modal.getByText('In 24 hours').click()
  await page.screenshot({ path: test.info().outputPath('editor.png'), animations: 'disabled' })
  await modal.getByRole('button', { name: 'Schedule message' }).click()
  const bar = page.getByTestId('chat-followups')
  await expect(bar).toContainText(followup)
  await expect(composer).toHaveValue('')
  await bar.getByText('Edit', { exact: true }).click()
  await modal.getByText('In 1 week').click()
  const dateInput = modal.locator('input[type="datetime-local"]')
  const editedTime = await dateInput.evaluate((input: HTMLInputElement) => new Date(input.value).toISOString())
  await modal.getByRole('button', { name: 'Schedule message' }).click()
  await expect(modal).toHaveCount(0)
  await page.reload()

  // The cached schedule can show the same text before the edited revision arrives.
  const scheduledTime = bar.locator('time')
  await expect(bar).toContainText(followup)
  await expect(scheduledTime).toHaveAttribute('datetime', editedTime)
  await bar.getByText('Cancel', { exact: true }).click()
  await expect(bar).toHaveCount(0)

  const suggestionAt = Date.now() + 86400000
  await workspace.api(`${path}/followups`, 'POST', {
    id: randomUUID(),
    at: suggestionAt,
    action: 'suggest',
    text: followup,
  })
  await expect(bar).toContainText('Suggested')
  await page.screenshot({ path: test.info().outputPath('suggestion.png'), animations: 'disabled' })
  await bar.getByText('Schedule', { exact: true }).click()
  await expect(bar).toContainText('Scheduled')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(bar).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('scheduled.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.goto(workspacePath('/rules'))
  const calendar = page.getByRole('region', { name: 'Week', exact: true })
  if (await page.evaluate(() => new Date().getDay() === 0))
    await calendar.getByRole('button', { name: 'Next week' }).click()
  const link = calendar.getByRole('link', { name: /Scheduled message/ })
  await expect(link).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('calendar.png'), animations: 'disabled' })
  await link.click()
  await expect(scheduledTime).toHaveAttribute('datetime', new Date(suggestionAt).toISOString())
  await bar.getByText('Send now', { exact: true }).click()
  await expect(bar).toHaveCount(0)
  await expect(page.locator('.user-bubble').filter({ hasText: followup })).toHaveCount(1)
})

test('a scheduled message starts a turn after its deadline despite intervening conversation', async ({ workspace }) => {
  test.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const path = `/api/chats/${chat.id}`
  const at = Date.now() + 5000
  const text = 'Check the error rate again.'
  await workspace.api(`${path}/followups`, 'POST', {
    id: randomUUID(),
    at,
    action: 'schedule',
    text,
  })
  await workspace.api(`${path}/messages`, 'POST', { id: randomUUID(), text: 'Start here.' })
  await expect.poll(() => {
    const current = workspace.service.chats.detail(chat.id)
    return current.messages.some(message => message.text === text && message.status === 'delivered') && current.execution?.status === 'succeeded'
  }, { timeout: 45000 }).toBe(true)
  const detail = workspace.service.chats.detail(chat.id)
  expect(detail.messages.map(message => message.text)).toEqual(['Start here.', text])
  expect(detail.messages[1].createdAt).toBeGreaterThanOrEqual(at)
  expect((await workspace.api(path)).followups ?? []).toHaveLength(0)
})

isolatedWorkspaceTest('a successful Plan turn allows GitHub reminders but keeps agent waits unavailable', async ({ page, workspace }) => {
  isolatedWorkspaceTest.setTimeout(60000)
  await enableChatPlan(workspace.api)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const id = randomUUID()
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id, text: 'Plan the next release', plan: true })
  await expect.poll(() => {
    const { execution } = workspace.service.chats.detail(chat.id)
    return { status: execution?.status, plan: execution?.chatExecution?.plan }
  }, { timeout: 30000 }).toEqual({ status: 'succeeded', plan: true })

  const project = { repository: 'team/web', projectId: randomUUID() }
  const link: GithubLink = {
    ...project,
    chatId: chat.id,
    number: 42,
    kind: 'issue',
    status: 'open',
    observedAt: Date.now(),
    unavailable: false,
    blocking: [],
    events: [],
    alerts: [],
  }
  await useRelayForHttpMocks(page)
  await page.route(/\/github-links(?:\?.*)?$/, route => route.fulfill({ json: { links: [link], projects: [project] } }))
  await signIn(page, `/chats/${chat.id}`)
  await (await openChatDetails(page)).action('GitHub links').click()
  const modal = page.getByRole('dialog', { name: 'GitHub links' })
  await expect(modal).toContainText('After a Plan turn')
  await expect(modal.getByRole('button', { name: 'Resume agent' })).toBeDisabled()
  await modal.getByRole('button', { name: 'Remind me' }).click()
  await modal.getByRole('checkbox', { name: 'Human comments' }).check()
  await expect(modal.getByRole('button', { name: 'Save reminders' })).toBeEnabled()
})

isolatedWorkspaceTest('GitHub links distinguish repositories and separate personal reminders from agent waits', async ({ page, workspace }) => {
  isolatedWorkspaceTest.setTimeout(60000)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Follow the project')
  await useRelayForHttpMocks(page)
  // Linked conversations survive removal of the last available project.
  await page.route('**/api/projects', route => route.fulfill({ json: { projects: [] } }))
  await signIn(page, `/chats/${chat.id}`)
  const open = async () => (await openChatDetails(page)).action('GitHub links').click()
  const modal = page.getByRole('dialog', { name: 'GitHub links' })
  // The actual fixture has no GitHub account or granted remote project.
  await open()
  await expect(modal).toContainText('No GitHub project is available')
  await modal.getByRole('button', { name: 'Close dialog' }).click()

  // Exercise remote observations through the generated HTTP clients without an external account.
  const projects = ['team/web', 'team/mobile', 'team/web'].map(repository => ({ projectId: randomUUID(), repository }))
  let sha = 'a'.repeat(40)
  const links: GithubLink[] = []
  const actions: UpdateGithubLinksInput[] = []
  await page.route(/\/github-links(?:\?.*)?$/, async (route) => {
    const request = route.request()
    if (request.method() === 'GET') {
      const query = new URL(request.url()).searchParams
      const filtered = query.has('repository')
        ? links.filter(item => item.repository === query.get('repository') && item.number === Number(query.get('number')))
        : query.get('alertsOnly') === 'true'
          ? links.filter(item => item.alerts.length)
          : links.filter(item => item.chatId === query.get('chatId'))
      return route.fulfill({ json: { projects, links: filtered } })
    }

    const input: UpdateGithubLinksInput = request.postDataJSON()
    const {
      action,
      chatId,
      projectId,
      number,
      kind,
    } = input
    actions.push(input)
    const index = links.findIndex(item => item.projectId === projectId && item.number === number && item.kind === kind
      && item.repository.toLowerCase() === input.repository?.toLowerCase())
    if (action === 'link') {
      const current = projects.find(project => project.projectId === projectId)!
      links.push({
        chatId,
        projectId,
        kind,
        number,
        repository: current.repository.toLowerCase(),
        status: 'open',
        alerts: [],
        events: [],
        blocking: [],
        unavailable: false,
        observedAt: Date.now(),
        ...(kind === 'pull'
          ? {
              headSha: sha,
              review: 'unknown',
              mergeable: 'conflicting',
              checks: 'unknown',
              blocking: ['conflicting'],
            }
          : {}),
      })
    }
    else if (action === 'remind') {
      links[index].events = input.events!
      links[index].alerts = ['conflicts']
    }
    else if (action === 'refresh') {
      links[index].unavailable = true
    }
    else if (action === 'unlink') {
      links.splice(index, 1)
    }
    else if (action === 'ack') {
      links[index].alerts = []
    }
    else if (action === 'wait' && input.headSha !== sha) {
      return route.fulfill({ status: 409, json: { error: 'Commit changed' } })
    }

    return route.fulfill({ json: { links, projects } })
  })

  await open()
  for (const [index, kind, number] of [[0, 'pull', 42], [1, 'issue', 42], [1, 'pull', 11], [0, 'issue', 10], [0, 'pull', 9]] as const) {
    await modal.getByRole('combobox', { name: 'Repository' }).selectOption(projects[index].projectId)
    await modal.getByRole('combobox', { name: 'Type' }).selectOption(kind)
    await modal.getByRole('spinbutton', { name: 'Number' }).fill(String(number))
    await modal.getByRole('button', { name: 'Link', exact: true }).click()
    await expect(modal.getByRole('article', { name: `${projects[index].repository} #${number}` })).toBeVisible()
    expect(actions.at(-1)).toMatchObject({ action: 'link', ...projects[index] })
  }

  await page.reload()
  await open()
  await expect(modal.getByRole('article')).toHaveCount(5)
  const pull = modal.getByRole('article', { name: 'team/web #42' })
  const issue = modal.getByRole('article', { name: 'team/mobile #42' })
  await expect(pull.getByRole('link')).toHaveAttribute('href', 'https://github.com/team/web/pull/42')
  await expect(issue.getByRole('link')).toHaveAttribute('href', 'https://github.com/team/mobile/issues/42')
  await expect(pull).toContainText(projects[0].projectId.slice(0, 8))
  const repository = modal.getByRole('combobox', { name: 'Repository' })
  await repository.selectOption(projects[2].projectId)
  await expect(repository.locator('option:checked')).toContainText(projects[2].projectId.slice(0, 8))
  await modal.getByRole('spinbutton', { name: 'Number' }).fill('42')
  await expect(modal.getByRole('button', { name: 'Link', exact: true })).toBeEnabled()
  await repository.selectOption(projects[0].projectId)
  const numberField = modal.getByRole('spinbutton', { name: 'Number' })
  await numberField.fill('42')
  await expect(modal.getByRole('button', { name: 'Link', exact: true })).toBeDisabled()
  await expect(pull).toContainText('Review · unknown')
  await pull.getByRole('button', { name: 'Remind me' }).click()
  await expect(pull.getByRole('button', { name: 'Save reminders' })).toBeDisabled()
  await pull.getByRole('checkbox', { name: 'Human comments' }).check()
  await pull.getByRole('checkbox', { name: /Merge conflict/ }).check()
  await pull.getByRole('button', { name: 'Save reminders' }).click()
  await expect(pull.getByRole('button', { name: 'Dismiss reminders' })).toBeVisible()
  expect(actions.at(-1)).toMatchObject({ action: 'remind', chatId: chat.id, events: expect.arrayContaining(['comments', 'conflicts']) })
  await page.screenshot({ path: isolatedWorkspaceTest.info().outputPath('github-links.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 360, height: 720 })
  await issue.getByRole('button', { name: 'Remind me' }).click()
  await expect(issue.getByRole('checkbox')).toHaveCount(3)
  await issue.getByRole('button', { name: 'Cancel' }).click()
  await repository.selectOption(projects[1].projectId)
  await modal.getByRole('combobox', { name: 'Type' }).selectOption('issue')
  await numberField.fill('17')
  projects[1].repository = 'Team/New'
  await issue.getByRole('button', { name: 'Refresh' }).click()
  await expect(issue).toContainText('Unavailable')
  expect(actions.at(-1)).toMatchObject({ action: 'refresh', repository: 'team/mobile' })
  await expect(issue.getByRole('button', { name: 'Resume agent' })).toBeDisabled()
  await expect(numberField).toHaveValue('')
  await numberField.fill('42')
  await modal.getByRole('button', { name: 'Link', exact: true }).click()
  const replacement = modal.getByRole('article', { name: 'team/new #42' })
  await expect(replacement).toBeVisible()
  expect(actions.at(-1)).toMatchObject({ action: 'link', ...projects[1], number: 42 })
  await numberField.fill('42')
  await expect(modal).toContainText('Already linked to this conversation.')
  await numberField.clear()
  await issue.getByRole('button', { name: 'Unlink' }).click()
  await expect(replacement.getByRole('button', { name: 'Remove link' })).toHaveCount(0)
  await issue.getByRole('button', { name: 'Remove link' }).click()
  await expect(issue).toHaveCount(0)
  expect(actions.at(-1)).toMatchObject({ action: 'unlink', repository: 'team/mobile' })
  await expect(replacement).toBeVisible()
  await pull.getByRole('button', { name: 'Resume agent' }).click()
  sha = 'b'.repeat(40)
  links[0].headSha = sha
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await expect(pull.getByRole('alert')).toContainText('The PR changed')
  await expect(pull.getByRole('button', { name: 'Schedule agent' })).toBeDisabled()
  await pull.getByRole('button', { name: 'Cancel' }).click()
  await pull.getByRole('button', { name: 'Resume agent' }).click()
  await pull.getByRole('spinbutton', { name: /Deadline/ }).fill('900')
  await page.screenshot({ path: isolatedWorkspaceTest.info().outputPath('github-agent-wait.png'), animations: 'disabled' })
  await pull.getByRole('button', { name: 'Schedule agent' }).click()
  await expect(modal).toBeHidden()
  expect(actions.at(-1)).toMatchObject({
    action: 'wait',
    chatId: chat.id,
    timeoutSeconds: 900,
    expectedRevision: expect.any(String),
    headSha: sha,
    projectId: projects[0].projectId,
    repository: 'team/web',
    number: 42,
    events: expect.arrayContaining(['conflicts']),
  })

  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(page.getByRole('button', { name: /^Show a project:/ })).toHaveCount(0)
  await page.getByRole('button', { name: 'GitHub reminders and search' }).click()
  const inbox = page.getByRole('dialog', { name: 'GitHub reminders and search' })
  await expect(inbox.getByRole('article')).toHaveCount(1)
  await inbox.getByRole('button', { name: 'Dismiss' }).click()
  await expect(inbox).toContainText('No reminders.')
  expect(actions.at(-1)).toMatchObject({ action: 'ack', repository: 'team/web' })
  await inbox.getByRole('searchbox').fill('team/web#42')
  await inbox.getByRole('button', { name: 'Find' }).click()
  await expect(inbox.getByRole('article')).toHaveCount(1)
  await expect(inbox.locator('a[href*="/chats/"]')).toHaveAttribute('href', workspacePath(`/chats/${chat.slug}`))
  await inbox.locator('a[href*="/chats/"]').click()
  await expect(inbox).toBeHidden()
})

test('steering a previously confirmed queued false positive needs a new decision', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, `/chats/${chat.id}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Review navigation fixture:chat-hang')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByTestId('message-delivered')).toBeVisible({ timeout: 15000 })

  const fixture = 'ghp_0123456789abcdefghij'
  const prompts: string[] = []
  page.on('dialog', async (dialog) => {
    prompts.push(dialog.message())
    if (prompts.length === 2)
      await dialog.dismiss()
    else
      await dialog.accept()
  })
  await composer.fill(fixture)
  await page.getByRole('checkbox', { name: /Not a secret/ }).check()
  await page.getByRole('button', { name: 'Send after this turn', exact: true }).click()
  const queued = page.getByTestId('queued-message')
  await expect(queued).toContainText(fixture)
  const now = queued.getByRole('button', { name: 'Now', exact: true })
  await now.click()
  expect(prompts).toHaveLength(2)
  await expect(queued).toContainText(fixture)
  await now.click()
  await expect(queued).toHaveCount(0)
  await expect(page.locator('.activity-message').filter({ hasText: fixture })).toBeVisible()
  expect(prompts).toHaveLength(3)
  expect(prompts.join('')).not.toContain(fixture)
  await page.getByRole('button', { name: 'Stop response', exact: true }).click()
})

test('a stopped turn returns the edit for fresh review without discarding its hidden values', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, `/chats/${chat.id}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Review navigation fixture:chat-hang')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByTestId('message-delivered')).toBeVisible({ timeout: 15000 })
  const fixture = 'ghp_0123456789abcdefghij'
  await composer.fill(fixture)
  const review = page.getByRole('checkbox', { name: /Not a secret/ })
  await review.check()
  page.once('dialog', dialog => dialog.accept())
  await page.getByRole('button', { name: 'Send after this turn', exact: true }).click()
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(review).not.toBeChecked()
  await composer.press('End')
  await page.keyboard.insertText(' and sk-proj-0123456789abcdefghij')
  await expect(review).toHaveCount(2)
  await review.first().check()
  const draft = await composer.inputValue()
  expect(draft).not.toContain(fixture)
  await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
  await expect(page.getByRole('button', { name: 'Cancel edit' })).toHaveCount(0)
  await expect(composer).toHaveValue(draft)
  await expect(review).toHaveCount(2)
  await expect(review.first()).not.toBeChecked()
  await review.last().check()
  await expect(review.last()).toBeChecked()
})
