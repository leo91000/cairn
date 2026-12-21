import type { Locator, Page, TestInfo } from '@playwright/test'
import type { ChatEvent } from '../../packages/contracts/contracts'
import type { Workspace } from './fixtures'
import { randomUUID } from 'node:crypto'
import {
  signIn as authenticateWorkspace,
  expect,
  expectSingleScroll,
  openAgentSection,
  openChatDetails,
  openPhoneConversations,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'

async function fits(page: Page) {
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
  await expectSingleScroll(page)
  const missingIcons = await page.locator('.ui-icon').evaluateAll(elements => elements.filter((element) => {
    const style = getComputedStyle(element)
    const rect = element.getBoundingClientRect()
    return rect.width > 0 && rect.height > 0 && style.maskImage === 'none' && style.backgroundImage === 'none'
  }).map(element => element.className))
  expect(missingIcons).toEqual([])
  for (const dialog of await page.locator('dialog[open]').all()) {
    const bounds = await dialog.boundingBox()
    expect(Math.abs(bounds!.x + bounds!.width / 2 - page.viewportSize()!.width / 2)).toBeLessThan(2)
  }
}

async function screenshotLayout(page: Page, testInfo: TestInfo, name: string, colorScheme: 'light' | 'dark') {
  await page.evaluate(() => document.fonts.ready)
  await fits(page)
  if (colorScheme === 'dark') {
    const brightSurfaces = await page.locator('.run-facts, .settings-section, .resource-card, .skill-card, .connection-card, dialog[open], .vs-popup:popover-open').evaluateAll(elements => elements.filter((el) => {
      const color = getComputedStyle(el).backgroundColor.match(/[\d.]+/g)?.map(Number)
      return color && color.length >= 3 && (color[3] ?? 1) > 0.5 && Math.min(...color.slice(0, 3)) > 180
    }).map(el => el.className))
    expect(brightSurfaces).toEqual([])
  }

  const overlay = await page.locator('dialog[open], .sidebar.open').count()
  await page.screenshot({ path: testInfo.outputPath(`${name}.png`), fullPage: !overlay, animations: 'disabled' })
}

async function checkMobileLayouts(page: Page, workspace: Workspace, testInfo: TestInfo, colorScheme: 'light' | 'dark' = 'light') {
  await page.emulateMedia({ colorScheme })
  test.setTimeout(180000)
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await expect(page.locator('.shell')).toBeVisible()
  const chats = await page.request.get(`/api/installations/${workspace.installationId}/api/chats`).then(response => response.json())
  const chat = chats.find((item: { status: string }) => item.status === 'succeeded')

  // The sidebar (wide screens) or the dock (phones) leads to the Fil, Rules and the Settings mode.
  async function navigate(url: string) {
    const documentIdentity = randomUUID()
    await page.evaluate((identity) => {
      const pageWindow = window as Window & { __cairnLayoutDocumentIdentity?: string }
      pageWindow.__cairnLayoutDocumentIdentity = identity
    }, documentIdentity)

    const destination = url.startsWith('/chats/') ? '/' : url
    const settingsSections: Record<string, string> = {
      '/agents': 'Agents',
      '/projects': 'Projects',
      '/skills': 'Skills',
      '/connections': 'Integrations',
      '/mcps': 'Integrations',
      '/settings': 'Account',
      '/settings/installation': 'Installation',
    }
    const sidebar = page.getByRole('complementary', { name: 'Sidebar', exact: true })
    if (await sidebar.isVisible()) {
      const back = sidebar.getByRole('link', { name: 'Back to Cairn', exact: true })
      if (settingsSections[destination]) {
        if (!await back.isVisible())
          await sidebar.getByRole('link', { name: 'Settings', exact: true }).click()
        await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: settingsSections[destination], exact: true }).click()
      }
      else {
        if (await back.isVisible())
          await back.click()
        await sidebar.getByRole('link', { name: destination === '/' ? 'Fil' : 'Rules', exact: true }).click()
      }
    }
    else {
      const dock = page.getByRole('navigation', { name: 'Quick navigation' })
      if (!await dock.isVisible()) {
        // Phone reading screens hide the dock. Return through their SPA controls:
        // reloading here can race a poll and make WebKit report an access-control error.
        if (await page.locator('.chat-header').isVisible())
          await openPhoneConversations(page)
        const back = page.getByRole('link', { name: /^Back to (?:the Fil|agents)$/ }).or(
          page.getByRole('button', { name: 'Back to settings', exact: true }),
        )
        await back.click()
      }

      await dock.getByRole('link', { name: destination === '/' ? 'Fil' : destination === '/rules' ? 'Rules' : 'Settings', exact: true }).click()
      const section = settingsSections[destination]
      if (section)
        await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: section, exact: true }).click()
    }

    if (destination === '/mcps')
      await page.getByRole('navigation', { name: 'Integrations' }).getByRole('link', { name: 'MCPs', exact: true }).click()

    const headings: Record<string, string> = {
      '/': 'Fil',
      '/rules': 'Rules',
      '/agents': 'Agents',
      '/projects': 'Projects',
      '/skills': 'Skills library',
      '/connections': 'Connections',
      '/settings': 'Settings',
      '/settings/installation': 'Settings',
      '/mcps': 'MCPs',
    }
    if (headings[destination])
      await expect(page.getByRole('heading', { name: headings[destination], exact: true }).first()).toBeVisible()
    if (url.startsWith('/chats/')) {
      const targetId = url.slice('/chats/'.length)
      const open = page.locator(`[data-fil-key="chat:${targetId}"]:visible`).first().getByRole('button', { name: /^Open “/ })
      await expect(async () => {
        const recentToggle = page.locator('[data-fil-section="recent"] [data-fil-section-control="toggle"]:visible')
        if (!await open.isVisible() && await recentToggle.count() && await recentToggle.first().getAttribute('aria-expanded') === 'false')
          await recentToggle.first().click()
        await expect(open).toBeVisible({ timeout: 1000 })
      }).toPass({ timeout: 10000 })
      await open.click()
      await expect(page.locator('.chat-header')).toBeVisible()
    }

    const currentDocumentIdentity = await page.evaluate(() => {
      const pageWindow = window as Window & { __cairnLayoutDocumentIdentity?: string }
      return pageWindow.__cairnLayoutDocumentIdentity
    })
    expect(currentDocumentIdentity, 'Workspace navigation keeps the current document and its background polls').toBe(documentIdentity)
  }

  const screenshot = (name: string) => screenshotLayout(page, testInfo, name, colorScheme)

  const screens = [
    ['overview', '/', '.fil'],
    ['rules', '/rules', '[aria-label="Rule list"]'],
    ['agents', '/agents', '.resource-card'],
    ['projects', '/projects', '.resource-card'],
    ['skills', '/skills', '.skill-card'],
    ['connections', '/connections', '.account-group'],
    ['settings', '/settings/installation', '.settings-section'],
    ['mcps', '/mcps', '.page-heading'],
    ['conversation', `/chats/${chat.id}`, '.chat-header'],
  ]
  for (const viewport of [...(colorScheme === 'dark' ? [{ width: 1440, height: 1000 }] : []), { width: 320, height: 568 }, { width: 390, height: 664 }, { width: 430, height: 932 }, { width: 844, height: 390 }]) {
    await page.setViewportSize(viewport)
    for (const [name, url, ready] of screens) {
      await navigate(url)
      await expect(page.locator(ready).first()).toBeVisible()
      if (name === 'overview') {
        const icon = colorScheme === 'dark' ? /cairn-app-dark\.svg/ : /cairn-app\.svg/
        await expect(page.locator('.installation-header:visible .cairn-app-tile')).toHaveCSS('background-image', icon)
      }

      await screenshot(`${viewport.width}-${name}`)
      if (name === 'skills') {
        const geometry = await page.locator('.search-field').evaluate((field) => {
          const icon = field.querySelector('.ui-icon')!.getBoundingClientRect()
          const input = field.querySelector('input')!.getBoundingClientRect()
          return { aligned: Math.abs(icon.y + icon.height / 2 - input.y - input.height / 2) < 2, separated: icon.right <= input.left }
        })
        expect(geometry).toEqual({ aligned: true, separated: true })
      }
    }

    await expect(page.getByTestId('agent-actions').first()).toBeAttached()
    expect((await page.locator('.activity-scroll').boundingBox())!.height).toBeGreaterThan(65)
    const head = await page.locator('.chat-header').boundingBox()
    const actions = await page.locator('.activity-scroll').boundingBox()
    expect(actions!.y).toBeLessThan(head!.y + head!.height)
    await expect(page.locator('.chat-header')).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)')
    // Reading older output pauses following and offers a way back to the latest messages.
    await page.locator('.activity-scroll').evaluate(element => element.scrollTop = 0)
    await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toBeVisible()
    await screenshot(`${viewport.width}-activity`)
    // The agent's actions collapse into a sentence, expand into a timeline and open one step in a sheet.
    const sheet = page.getByTestId('agent-step-sheet')

    async function openStep(scope: Locator, text: string) {
      // The history arrives after navigation: wait for it before expanding every summary.
      await expect(scope.getByTestId('agent-actions').first()).toBeVisible()
      const collapsed = scope.getByTestId('agent-actions').locator(':scope > button[aria-expanded="false"]')
      // A finished turn's runs of calls open folded: opening one reads the calls it stands for.
      const folded = scope.locator('[data-testid="agent-step"][aria-expanded="false"]')
      for (;;) {
        while (await collapsed.count())
          await collapsed.first().click()
        const remaining = await folded.count()
        if (!remaining)
          break
        await folded.first().click()
        await expect(folded).not.toHaveCount(remaining)
      }

      const step = scope.getByTestId('agent-step').filter({ hasText: text }).first()
      await expect(sheet).toHaveCount(0)
      await expect(async () => {
        if (!await sheet.isVisible())
          await step.click()
        await expect(sheet).toBeVisible({ timeout: 1000 })
      }).toPass({ timeout: 7000 })
    }

    await openStep(page.locator('body'), 'File changes')
    await expect(sheet.locator('.hljs-addition').first()).toBeVisible()
    await page.keyboard.press('Escape')
    await openStep(page.locator('body'), 'Run command')
    await expect(sheet.getByText('TypeScript: no errors found.', { exact: false })).toBeVisible()
    await screenshot(`${viewport.width}-activity-details`)
    await page.keyboard.press('Escape')
    await expect(sheet).toHaveCount(0)
    const { action: openFullscreen } = await openChatDetails(page)
    await openFullscreen('Open activity fullscreen').click()
    const viewer = page.getByRole('dialog', { name: 'Fullscreen activity' })
    await expect(viewer).toBeVisible()
    await expect(page.getByRole('button', { name: 'Exit fullscreen' })).toBeFocused()
    const fullBox = await viewer.boundingBox()
    expect(fullBox!.height).toBe(viewport.height)
    expect(fullBox!.width).toBe(viewport.width)
    await screenshot(`${viewport.width}-activity-fullscreen`)
    await openStep(viewer, 'functions.ts')
    const read = sheet.getByRole('region', { name: 'Read functions.ts' })
    await expect(read.locator('.hljs-keyword').first()).toBeVisible()
    await read.getByRole('button', { name: 'Show command' }).click()
    await expect(read.getByRole('button', { name: 'Copy Command' })).toBeVisible()
    await page.keyboard.press('Escape')
    await openStep(viewer, 'SKILL.md')
    const skillRead = sheet.getByRole('region', { name: 'Read SKILL.md' })
    await expect(skillRead.getByRole('heading', { name: 'CSS Baseline update and release' })).toBeVisible()
    await screenshot(`${viewport.width}-file-read-preview`)
    await skillRead.getByRole('button', { name: 'View source' }).click()
    await expect(skillRead.getByRole('button', { name: 'Copy File content' })).toBeVisible()
    await page.keyboard.press('Escape')
    await openStep(viewer, 'Exit 1')
    await expect(sheet).toContainText('Failed · Exit 1')
    await screenshot(`${viewport.width}-operation-cards`)
    await page.keyboard.press('Escape')
    await expect(sheet).toHaveCount(0)
    const checks = viewer.getByRole('region', { name: 'Workflow checks', exact: true })
    await checks.scrollIntoViewIfNeeded()
    await expect(checks.getByText('11 passed', { exact: true })).toBeVisible()
    await checks.getByRole('button', { name: /Show more/ }).click()
    await expect(checks.getByText('Skipped', { exact: true })).toBeVisible()
    await checks.locator('.data-content').evaluate(el => el.scrollTo(0, 0))
    await screenshot(`${viewport.width}-structured-checks`)

    // The floating Latest messages button can reappear over the summary mid-click after scrolling.
    const source = checks.locator('.data-source')
    const summary = source.locator(':scope > summary')
    await summary.evaluate(element => element.scrollIntoView({ block: 'center' }))
    await summary.click()
    await expect(checks.locator('.hljs-attr').first()).toBeVisible()
    await expect(checks.getByRole('button', { name: 'Copy JSON' })).toBeVisible()
    await summary.click()
    await expect(source).toHaveJSProperty('open', false)

    const pullRequest = viewer.getByRole('region', { name: 'Pull request details', exact: true })
    await pullRequest.scrollIntoViewIfNeeded()
    await expect(pullRequest.getByText('.changeset/september-baseline-authoring.md', { exact: true })).toBeVisible()
    await pullRequest.getByRole('button', { name: /Show more/ }).click()
    await expect(pullRequest.getByText('scripts/generate-css-feature-target.ts', { exact: true })).toBeVisible()
    await pullRequest.locator('.data-content').evaluate(el => el.scrollTo(0, 0))
    await screenshot(`${viewport.width}-structured-files`)
    await page.keyboard.press('Escape')
    await expect(viewer).not.toBeVisible()
    await expect(page.getByRole('button', { name: 'Conversation panel', exact: true })).toBeFocused()
    await expect(page.getByTestId('agent-step').first()).toBeVisible()
    const { action } = await openChatDetails(page)
    await action('Technical details').click()
    await expect(page.getByRole('dialog', { name: 'Technical details', exact: true })).toBeVisible()
    await screenshot(`${viewport.width}-technical-details`)
    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog', { name: 'Technical details', exact: true })).toHaveCount(0)

    // Agents are edited on their own page rather than in a dialog.
    await navigate('/agents')
    await page.getByRole('link', { name: 'New agent', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Identity & instructions', level: 2 })).toBeVisible()
    await screenshot(`${viewport.width}-agent-editor`)
    await openAgentSection(page, 'Nodes')
    await screenshot(`${viewport.width}-agent-editor-nodes`)
    for (const [name, url, button] of [
      ['task-editor', '/rules', 'Schedule an agent'],
      ['project-editor', '/projects', 'Add project'],
      ['skill-editor', '/skills', 'New skill'],
      ['skill-files', '/skills', 'Edit review'],
      ['token-editor', '/settings/installation', 'New token'],
    ]) {
      await navigate(url)
      await page.getByRole('button', { name: button, exact: true }).click()
      const dialog = page.getByRole('dialog')
      await expect(dialog).toBeVisible()

      // The new skill's Scope selector disappears when the existing bundle loads.
      if (name === 'skill-files')
        await expect(dialog.getByRole('textbox', { name: 'Skill content', exact: true })).toHaveValue(/name: review/)

      const box = await dialog.boundingBox()
      expect(box!.y).toBeGreaterThanOrEqual(0)
      expect(box!.y + box!.height).toBeLessThanOrEqual(viewport.height)
      await screenshot(`${viewport.width}-${name}`)
      for (const select of await dialog.getByRole('combobox').all()) {
        if (await select.isDisabled())
          continue
        expect((await select.boundingBox())!.width).toBeGreaterThan(80)
        if (await select.getAttribute('aria-autocomplete') !== 'list')
          continue

        const label = (await select.getAttribute('aria-label'))!
        await select.click()
        const list = dialog.getByRole('listbox', { name: label, exact: true })
        await expect(list).toBeVisible()
        const popup = page.locator('.vs-popup:popover-open')
        const bounds = await popup.boundingBox()
        expect(bounds!.x).toBeGreaterThanOrEqual(0)
        expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(viewport.width)
        expect(bounds!.y).toBeGreaterThanOrEqual(0)
        expect(bounds!.y + bounds!.height).toBeLessThanOrEqual(viewport.height)
        await screenshot(`${viewport.width}-${name}-${label}-select`)
        await page.keyboard.press('Escape')
        await expect(list).not.toBeVisible()
        await expect(dialog).toBeVisible()
      }

      await dialog.getByRole('button').last().scrollIntoViewIfNeeded()
      await expect(dialog.getByRole('button').last()).toBeInViewport()
      await page.keyboard.press('Escape')
      await expect(dialog).toHaveCount(0)
    }

    await page.keyboard.press('Control+k')
    await page.getByRole('dialog').getByLabel('Search', { exact: true }).fill('review')
    await screenshot(`${viewport.width}-workspace-search`)
    // The first Escape clears the query, the second closes the palette.
    await page.keyboard.press('Escape')
    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog')).toHaveCount(0)
  }

  await page.setViewportSize({ width: 390, height: 664 })
  // The floating dock stays reachable at every phone height and hides while reading.
  const dock = page.getByRole('navigation', { name: 'Quick navigation' })
  await navigate('/')
  for (const height of [360, 568, 844]) {
    await page.setViewportSize({ width: 390, height })
    await expect(dock).toBeInViewport()
    await expect(dock.getByRole('link', { name: 'New conversation' })).toBeInViewport()
    await screenshot(`dock-${height}`)
  }

  await dock.getByRole('link', { name: 'Settings', exact: true }).click()
  const sections = page.getByRole('navigation', { name: 'Settings sections' })
  await sections.getByRole('link', { name: 'Sensitive zone' }).scrollIntoViewIfNeeded()
  await expect(sections.getByRole('link', { name: 'Sensitive zone' })).toBeInViewport()
  await expect(dock).toBeInViewport()
  await dock.getByRole('link', { name: 'Rules', exact: true }).focus()
  await page.keyboard.press('Enter')
  await expect(dock.getByRole('link', { name: 'Rules', exact: true })).toHaveAttribute('aria-current', 'page')
  await expect(page.getByRole('region', { name: 'Rule list' })).toBeVisible()

  const outcomeChat = await workspace.api('/api/chats', 'POST', {})
  workspace.service.store.put('chats', { id: outcomeChat.id, title: 'Command outcomes' })
  workspace.service.chatRun(outcomeChat.id, 'Command outcomes')
  const sheet = page.getByTestId('agent-step-sheet')

  async function openStep(text: string) {
    await expect(page.getByTestId('agent-actions').first()).toBeVisible()
    const collapsed = page.getByTestId('agent-actions').locator(':scope > button[aria-expanded="false"]')
    while (await collapsed.count())
      await collapsed.first().click()
    await page.getByTestId('agent-step').filter({ hasText: text }).first().click()
    await expect(sheet).toBeVisible()
  }

  const outcomeEvents: ChatEvent[] = [
    {
      id: 1,
      chatId: outcomeChat.id,
      createdAt: 1000,
      type: 'error',
      text: '',
      payload: { message: 'WebSocket connection failed: 503 Service Unavailable' },
    },
    {
      id: 2,
      chatId: outcomeChat.id,
      createdAt: 2000,
      type: 'item.completed',
      text: '',
      payload: {
        item: {
          type: 'command_execution',
          command: 'rg needle src',
          exit_code: 1,
          status: 'failed',
        },
      },
    },
    {
      id: 3,
      chatId: outcomeChat.id,
      createdAt: 3000,
      type: 'item.completed',
      text: '',
      payload: {
        item: {
          type: 'command_execution',
          command: 'diff before after',
          exit_code: 1,
          status: 'failed',
        },
      },
    },
    {
      id: 4,
      chatId: outcomeChat.id,
      createdAt: 4000,
      type: 'item.completed',
      text: '',
      payload: {
        item: {
          type: 'command_execution',
          command: 'pnpm test',
          exit_code: 1,
          status: 'failed',
        },
      },
    },
    {
      id: 5,
      chatId: outcomeChat.id,
      createdAt: 5000,
      type: 'turn.completed',
      text: '',
      payload: {},
    },
  ]
  for (const event of outcomeEvents)
    workspace.service.store.event(outcomeChat.id, event.type, event.text, event.payload)
  await navigate(`/chats/${outcomeChat.id}`)
  // Expected outcomes and a recovered connection are not failures: only the test run counts.
  await expect(page.getByTestId('agent-actions')).toContainText('1 failure')
  for (const [step, label] of [['rg needle src', 'No matches'], ['diff before after', 'Differences found']]) {
    await openStep(step)
    await expect(sheet).toContainText(`${label} · step`)
    await expect(sheet.locator('.operation-card')).toHaveAttribute('data-status', 'info')
    await page.keyboard.press('Escape')
  }

  await expect(page.getByTestId('agent-step').filter({ hasText: 'Exit 1' })).toHaveCount(1)
  await screenshot('command-outcomes')
  expect(errors).toEqual([])
}

test('pages, dialogs, navigation and activity', async ({ page, workspace }, testInfo) => {
  await useRelayForHttpMocks(page)
  await checkMobileLayouts(page, workspace, testInfo, testInfo.project.use.colorScheme === 'dark' ? 'dark' : 'light')
})

test('large agent selector layouts', async ({ page, workspace }, testInfo) => {
  await useRelayForHttpMocks(page)
  const colorScheme = testInfo.project.use.colorScheme === 'dark' ? 'dark' : 'light'
  await page.setViewportSize({ width: 390, height: 664 })
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  const agents = Array.from({ length: 10000 }, (_, index) => ({
    id: `virtual-${index}`,
    name: index === 4999 ? 'Équipe sécurité' : `Agent ${index.toString().padStart(5, '0')}`,
    description: `Maintains project ${index}`,
    // A current installation marks its agents as holding their live grants.
    model: '',
    reasoning: 'high',
    access: {
      projects: null,
      skills: null,
      sandbox: 'yolo',
    },
  }))
  await page.route('**/api/hook-rules/catalog', async (route) => {
    const response = await route.fetch()
    const catalog = await response.json()
    await route.fulfill({ json: { ...catalog, agents: agents.map(agent => ({ agentId: agent.id, name: agent.name, native: false })) } })
  })
  await page.goto(workspacePath('/rules'))
  await workspace.signIn(page)
  await page.getByRole('button', { name: 'Schedule an agent', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Schedule an agent' })
  const agent = dialog.getByRole('combobox', { name: 'Agent', exact: true })
  const list = dialog.getByRole('listbox', { name: 'Agent', exact: true })
  const options = list.getByRole('option')
  await agent.click()
  await expect(options.first()).toBeVisible()
  expect(await options.count()).toBeLessThan(20)
  await agent.press('End')
  await expect(list.getByRole('option', { name: 'Agent 09999', exact: true })).toBeVisible()
  await agent.press('Enter')
  await expect(agent).toHaveValue('Agent 09999')
  await agent.click()
  await agent.fill('equipe')
  await expect(options).toHaveCount(1)
  await expect(options).toHaveText('Équipe sécurité')
  await agent.press('Enter')
  await expect(agent).toHaveValue('Équipe sécurité')
  await expect(page.getByRole('dialog')).toBeVisible()
  await screenshotLayout(page, testInfo, 'schedule-agent-large-catalog', colorScheme)
  await page.keyboard.press('Escape')

  expect(errors).toEqual([])
})
