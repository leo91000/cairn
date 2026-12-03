import type { Page } from '@playwright/test'
import { mcpProvider } from '../fixtures/mcp-provider'
import { renderedTextContrast } from '../fixtures/text-contrast'
import {
  signIn as authenticateWorkspace,
  createAgent,
  expect,
  expectSingleScroll,
  expectUncovered,
  openAgentSection,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectNewConversationFocusHandoff } from './navigation'

function connectionState(page: Page) {
  return page.getByTestId('mcp-state')
}

test.describe.configure({ mode: 'parallel' })

test('New conversation returns focus to an unsaved MCP field or opens the composer', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 920, height: 844 })
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'Original keyboard MCP',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })
  await page.goto(workspacePath(`/mcps/${connection.id}?section=server`))
  await authenticateWorkspace(page)
  const name = page.getByLabel('Name', { exact: true })
  await name.fill('Unsaved keyboard MCP')
  await expectNewConversationFocusHandoff(page, name)
})

test('cancelling keyboard palette navigation returns to the edited MCP field', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 920, height: 844 })
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'Original keyboard MCP',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })
  const editor = `${workspace.url}${workspacePath(`/mcps/${connection.id}?section=server`)}`
  await page.goto(editor)
  await authenticateWorkspace(page)
  const name = page.getByLabel('Name', { exact: true })
  await name.fill('Unsaved keyboard MCP')

  async function goToRules() {
    await page.keyboard.press('Control+k')
    const palette = page.getByRole('dialog', { name: 'Search and commands' })
    await palette.getByRole('combobox').fill('rules')
    await expect(palette.getByRole('option', { selected: true })).toContainText('Go to Rules')
    await page.keyboard.press('Enter')
    const discard = page.getByRole('dialog', { name: 'Discard unsaved changes?' })
    await expect(discard).toBeVisible()
    return discard
  }

  const discard = await goToRules()
  await page.keyboard.press('Escape')
  await expect(discard).toBeHidden()
  await expect(page).toHaveURL(editor)
  await expect(name).toHaveValue('Unsaved keyboard MCP')
  await expect(name).toBeFocused()

  await (await goToRules()).getByRole('button', { name: 'Discard changes', exact: true }).press('Enter')
  await expect(page).toHaveURL(`${workspace.url}${workspacePath('/rules')}`)
  await expect(page.getByRole('heading', { name: 'Rules', level: 1, exact: true })).toBeFocused()
})

test('compact MCP Overview controls precede the section list in Tab order', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 920, height: 844 })
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'Compact overview MCP',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })
  await page.goto(workspacePath(`/mcps/${connection.id}`))
  await authenticateWorkspace(page)

  const overview = page.getByRole('region', { name: 'Overview', exact: true })
  const sections = page.getByRole('navigation', { name: 'MCP sections' })
  const server = sections.getByRole('button', { name: /^Server/ })
  const tools = overview.getByRole('button', { name: /tools enabled/ })
  expect((await tools.boundingBox())!.y).toBeLessThan((await server.boundingBox())!.y)
  await page.getByRole('button', { name: `Actions for ${connection.name}` }).focus()
  for (const next of [
    tools,
    overview.getByRole('button', { name: /agents? with access/i }).first(),
    overview.getByRole('button', { name: 'Copy server URL' }),
    overview.getByRole('button', { name: /Sign-in/ }),
    overview.getByRole('button', { name: /Agents with access/ }).last(),
    server,
  ]) {
    await page.keyboard.press('Tab')
    await expect(next).toBeFocused()
  }
})

test('MCP Overview section headings meet AA contrast in both themes', async ({ page, workspace }) => {
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'MCP section contrast',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })
  await page.goto(workspacePath(`/mcps/${connection.id}`))
  await authenticateWorkspace(page)
  const sections = page.getByRole('navigation', { name: 'MCP sections' })

  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme })
    for (const name of ['Connection', 'Access', 'Advanced']) {
      const label = sections.getByText(name, { exact: true })
      await expect(label).toBeVisible()
      await expect.poll(() => renderedTextContrast(label), { message: `${name} in ${colorScheme} mode` }).toBeGreaterThanOrEqual(4.5)
    }
  }
})

test('compact MCP health, last-checked labels and tool identifiers meet AA contrast in both themes', async ({ page, workspace }) => {
  const provider = await mcpProvider()
  try {
    const connection = await workspace.api('/api/mcps', 'POST', {
      name: 'Contrast fixture MCP',
      transport: 'http',
      url: `${provider.origin}/mcp`,
      auth: 'bearer',
      token: 'fixture-access-token',
      allowPrivateNetwork: true,
    })
    expect(await workspace.api(`/api/mcps/${connection.id}/test`, 'POST', {})).toMatchObject({
      state: 'connected',
      checkedAt: expect.any(Number),
    })

    await page.setViewportSize({ width: 1100, height: 844 })
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    const row = page.locator('.mcp-row').filter({ has: page.getByRole('link', { name: connection.name, exact: true }) })
    const labels = [
      row.getByText('Connected', { exact: true }).filter({ visible: true }),
      row.getByText(/^Checked /).filter({ visible: true }),
    ]

    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme })
      for (const hover of [false, true]) {
        if (hover)
          await row.hover()
        else
          await page.getByRole('heading', { name: 'MCPs', level: 1 }).hover()

        for (const label of labels) {
          await expect(label).toBeVisible()
          await expect.poll(() => renderedTextContrast(label), { message: `${colorScheme} contrast${hover ? ' on hover' : ''}` }).toBeGreaterThanOrEqual(4.5)
        }
      }
    }

    await page.goto(workspacePath(`/mcps/${connection.id}?section=tools`))
    await expect(page.getByText('Echo message', { exact: true })).toBeVisible()
    const identifier = page.locator('.mcp-tool code').filter({ hasText: /^echo$/ })
    await expect(identifier).toBeVisible()
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme })
      await expect.poll(() => renderedTextContrast(identifier), { message: `MCP tool identifier in ${colorScheme} mode` }).toBeGreaterThanOrEqual(4.5)
    }
  }
  finally {
    await provider.close()
  }
})

test('Overview returns keyboard focus to the compact MCP section control', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 920, height: 440 })
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'Keyboard focus MCP',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })
  await page.goto(workspacePath(`/mcps/${connection.id}`))
  await authenticateWorkspace(page)

  const control = page.getByRole('navigation', { name: 'MCP sections' }).getByRole('button', { name: /^Network/ })
  await control.press('Enter')
  await expect(page.getByRole('heading', { name: 'Network', level: 2, exact: true })).toBeFocused()
  await page.getByRole('link', { name: 'Overview', exact: true }).press('Enter')
  await expect(control).toBeFocused()
  await expect(control).toBeInViewport({ ratio: 1 })
})

test('browser Back from compact MCP Server restores its control and keeps the draft', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 920, height: 844 })
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'Browser Back MCP',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })
  const overview = workspacePath(`/mcps/${connection.id}`)
  await page.goto(overview)
  await authenticateWorkspace(page)

  const server = page.getByRole('navigation', { name: 'MCP sections' }).getByRole('button', { name: /^Server/ })
  await server.press('Enter')
  await expect(page.getByRole('link', { name: 'Overview', exact: true })).toBeVisible()
  const name = page.getByRole('textbox', { name: 'Name', exact: true })
  await name.fill('Unsaved MCP name')
  await expect(name).toBeFocused()

  await page.goBack()
  await expect(page).toHaveURL(overview)
  await expect(server).toBeFocused()
  await expect(server).toBeInViewport({ ratio: 1 })
  await expect(page.getByRole('button', { name: 'Discard', exact: true })).toBeVisible()
  await server.press('Enter')
  await expect(name).toHaveValue('Unsaved MCP name')
})

test('MCP section navigation keeps keyboard focus when resizing', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 800 })
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'Resize focus MCP',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })
  await page.goto(workspacePath(`/mcps/${connection.id}`))
  await authenticateWorkspace(page)

  const toolsCard = page.getByRole('region', { name: 'Overview', exact: true }).getByRole('button', { name: /tools enabled/ })
  await toolsCard.focus()
  await page.setViewportSize({ width: 920, height: 800 })
  await expect(toolsCard).toBeFocused()
  await page.setViewportSize({ width: 1440, height: 800 })
  await expect(toolsCard).toBeFocused()

  const sections = page.getByRole('navigation', { name: 'MCP sections' })
  const activeSection = sections.getByRole('button', { name: /^Server/ })
  const overview = sections.getByRole('button', { name: 'Overview', exact: true })
  await overview.focus()
  await expect(overview).toBeFocused()
  await page.setViewportSize({ width: 920, height: 800 })
  await expect(overview).toBeHidden()
  await expect(page.getByRole('heading', { name: connection.name, level: 1, exact: true })).toBeFocused()

  await page.setViewportSize({ width: 1440, height: 800 })
  await activeSection.click()
  await overview.focus()
  await page.keyboard.press('Tab')
  await expect(activeSection).toBeFocused()

  await page.setViewportSize({ width: 920, height: 800 })
  await expect(page.getByRole('link', { name: 'Overview', exact: true })).toBeFocused()
  await page.setViewportSize({ width: 1440, height: 800 })
  await expect(activeSection).toBeFocused()

  await page.setViewportSize({ width: 720, height: 320 })
  await expect(page.getByRole('link', { name: 'Overview', exact: true })).toBeFocused()
  const name = page.getByLabel('Name', { exact: true })
  await page.keyboard.press('Tab')
  await expect(name).toBeFocused()
  await page.keyboard.type('X')
  await expect(page.getByRole('region', { name: 'Unsaved changes' })).toBeVisible()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Remote URL', exact: true })).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Command in the agent VM', exact: true })).toBeFocused()
  await page.keyboard.press('Tab')
  const url = page.getByLabel('Server URL', { exact: true })
  await expect(url).toBeFocused()
  await expectUncovered(url)
})

test('MCP Overview reveals Network when its focused control moves below the viewport', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 844 })
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'Network focus MCP',
    transport: 'http',
    url: 'https://example.com/mcp',
    auth: 'none',
  })
  await page.goto(workspacePath(`/mcps/${connection.id}`))
  await authenticateWorkspace(page)

  const control = page.getByRole('navigation', { name: 'MCP sections' }).getByRole('button', { name: /^Network/ })
  await control.focus()
  await expect(control).toBeInViewport({ ratio: 1 })
  await page.setViewportSize({ width: 641, height: 720 })
  await expect(control).toBeFocused()
  await expect(control).toBeInViewport({ ratio: 1 })
})

type OAuthDepartureProbe = { kind: 'background' } | { kind: 'authorization-abort' } | { kind: 'offer', closed: boolean }

declare global {
  interface Window { cairnOAuthProbe: (probe: OAuthDepartureProbe) => Promise<void> }
}

test('canonical installation navigation starts direct authorization only in its destination', async ({ page, workspace }) => {
  await page.goto(workspacePath('/mcps'))
  const initialAuthorization = page.waitForResponse(response => response.url().endsWith('/direct/authorize'))
  await authenticateWorkspace(page)
  await initialAuthorization
  await expect(page.getByRole('heading', { name: 'MCPs', exact: true })).toBeVisible()

  const authorizations: string[] = []
  const errors: string[] = []
  page.on('request', (request) => {
    if (request.url().endsWith('/direct/authorize'))
      authorizations.push(new URL(request.frame().url()).pathname)
  })
  page.on('pageerror', error => errors.push(error.message))
  await page.goto(`/installations/${workspace.installationId}/mcps`)
  await expect(page).toHaveURL(`${workspace.url}/installations/${workspace.installationSlug}/mcps`)
  await expect(page.getByRole('heading', { name: 'MCPs', exact: true })).toBeVisible()
  await expect.poll(() => authorizations.length).toBeGreaterThan(0)
  expect(authorizations).toEqual([`/installations/${workspace.installationSlug}/mcps`])
  expect(errors).toEqual([])
})

test('failed saves keep feedback visible above a scrolled MCP form', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.setViewportSize({ width: 390, height: 440 })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill('printf')
  await dialog.getByLabel('Name', { exact: true }).fill('Preserved MCP')
  for (let index = 1; index <= 8; index++) {
    await dialog.getByRole('button', { name: 'Add variable', exact: true }).click()
    await dialog.getByLabel(`Variable ${index} name`).fill(`FIXTURE_${index}`)
    await dialog.getByLabel(`Variable ${index} value`).fill('fixture')
  }

  let saves = 0
  await page.route(/\/mcps$/, async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    saves++
    await route.fulfill({ status: 503, json: { error: 'Installation unavailable' } })
  })
  await page.route(/\/overview$/, route => route.fulfill({ status: 503, json: { error: 'Installation unavailable' } }))
  await dialog.getByRole('button', { name: 'Add and test', exact: true }).click()
  const feedback = dialog.getByRole('status').filter({ hasText: /Connection unavailable|Connection lost/ })
  await expect(feedback).toBeInViewport({ ratio: 1 })
  expect(await dialog.locator('.modal-inner').evaluate(element => element.scrollTop)).toBeGreaterThan(0)
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Preserved MCP')
  expect(saves).toBe(1)
})

test('the MCP save bar leaves a pressed editor button in place until release', async ({ page, workspace }) => {
  const connection = await workspace.api('/api/mcps', 'POST', {
    name: 'Sticky save bar fixture',
    transport: 'stdio',
    command: 'printf',
    args: Array.from({ length: 10 }, (_, index) => `arg-${index}`),
    auth: 'none',
  })
  await page.setViewportSize({ width: 390, height: 440 })
  await page.goto(workspacePath(`/mcps/${connection.id}`))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: /^Server/ }).click()
  await page.getByLabel('Command', { exact: true }).fill('echo')
  const save = page.getByRole('region', { name: 'Unsaved changes' })
  await expect(save).toBeVisible()
  await page.evaluate(() => document.fonts.ready)
  // The save bar's resize observer schedules focus scrolling for the next frame.
  await page.evaluate(() => new Promise<void>((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()))
  }))

  const add = page.getByRole('button', { name: 'Add argument', exact: true })
  const point = await add.evaluate((button) => {
    const scroller = button.closest('.page')!
    const footer = scroller.querySelector('[aria-label="Unsaved changes"]')!
    scroller.scrollTop += button.getBoundingClientRect().top - footer.getBoundingClientRect().top + 5
    const rect = button.getBoundingClientRect()
    return { x: rect.left + rect.width / 2, y: footer.getBoundingClientRect().top - 2 }
  })
  const hitsAdd = () => add.evaluate((button, { x, y }) => button.contains(document.elementFromPoint(x, y)), point)
  expect(await hitsAdd()).toBe(true)
  await page.mouse.move(point.x, point.y)
  await page.mouse.down()
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve(null))))
  expect(await hitsAdd()).toBe(true)
  await page.mouse.up()
  await expect(page.getByRole('textbox', { name: 'Argument 11', exact: true })).toBeVisible()
})

test('workspace consent shows the signed-in account and defaults to the current installation', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: 'MCPs', exact: true })).toBeVisible()
  await page.route(/\/mcp\/oauth\/preview$/, route => route.fulfill({
    json: {
      client: { client_id: 'client', client_name: 'Desk assistant', redirect_uri: 'https://desk.example/cb' },
      scopes: ['read'],
      installations: [
        { id: 'another-installation', name: 'Another installation', online: true },
        { id: workspace.installationId, name: 'Current installation', online: true },
      ],
      confirmationRequired: false,
    },
  }))
  const query = '?client_id=client&redirect_uri=https%3A%2F%2Fdesk.example%2Fcb&response_type=code'
  await page.goto(`/installations/${workspace.installationSlug}/authorize${query}`)
  await expect(page).toHaveURL(`${workspace.url}/authorize${query}`)
  await expect(page.getByRole('heading', { name: 'Connect an assistant', exact: true })).toBeVisible()
  await expect(page.getByTitle(`Signed in as ${workspace.emailProof().email}`)).toBeVisible()
  await expect(page.getByRole('combobox', { name: 'Installation', exact: true })).toHaveValue('Current installation')
  await expect(page.getByRole('main')).toHaveCount(1)
})

test('a failed MCP OAuth callback explains the failure and returns to MCPs', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: 'MCPs', exact: true })).toBeVisible()
  await page.route(/\/mcps\/oauth\/callback$/, route => route.fulfill({ status: 400, json: { error: 'Authorization expired' } }))
  await page.goto(workspacePath('/mcps/callback?code=stale&state=stale'))
  await expect(page.getByText('Connection failed', { exact: true })).toBeVisible()
  await expect(page.getByText('Authorization expired')).toBeVisible()
  await expect(page.getByRole('main')).toHaveCount(1)
  await page.getByRole('button', { name: 'Back to MCPs', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'MCPs', exact: true })).toBeVisible()
})

test('offers manual settings when reconnect stops before the OAuth callback', async ({ page }) => {
  let refuse = false
  const provider = await mcpProvider({ clientMetadata: true, refuseWithoutCallback: () => refuse })
  try {
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')
    await dialog.getByLabel('Server URL, command or JSON config', { exact: true }).fill(`${provider.origin}/mcp`)
    await dialog.getByRole('switch', { name: 'Allow private network', exact: true }).click()
    await expect(dialog.getByTestId('mcp-detection')).toContainText('asks for OAuth sign-in')
    await dialog.getByLabel('Name', { exact: true }).fill('Refusing provider')
    await dialog.locator('summary').filter({ hasText: 'OAuth client and scopes' }).click()
    await expect(dialog.getByLabel('Callback URL', { exact: true })).toHaveValue(/\/installations\/[0-9a-f-]+\/mcps\/callback$/)
    await dialog.getByRole('button', { name: 'Add and sign in', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Refusing provider', exact: true })).toBeVisible()
    await expect(page.getByTestId('mcp-state')).toHaveText('Connected')
    await expect(page.getByRole('button', { name: 'OAuth settings', exact: true })).toHaveCount(0)
    refuse = true
    await page.getByRole('button', { name: 'Actions for Refusing provider', exact: true }).click()
    await page.getByRole('menuitem', { name: 'Reconnect account', exact: true }).click()
    await expect(page.getByText('Provider could not read the client metadata')).toBeVisible()
    await page.goBack()
    await page.getByRole('button', { name: 'OAuth settings', exact: true }).click()
    await expect(page.getByLabel('Client ID', { exact: true })).toBeVisible()
    await expect(page.getByLabel('Callback URL', { exact: true })).toHaveValue(/\/installations\/[0-9a-f-]+\/mcps\/callback$/)
  }
  finally { await provider.close() }
})

for (const pending of ['authorization', 'offer'] as const) {
  test(`OAuth navigation does not leave background polls running in the departing page (${pending} pending)`, async ({ page, workspace, browserName }) => {
    const name = `Slow OAuth (${pending})`
    let backgroundRequests = 0
    const closedOffers: boolean[] = []
    const authorizationAborted = Promise.withResolvers<void>()
    const offerCompleted = Promise.withResolvers<void>()
    await page.exposeFunction('cairnOAuthProbe', (probe: OAuthDepartureProbe) => {
      if (probe.kind === 'background') {
        backgroundRequests++
        return
      }

      if (probe.kind === 'authorization-abort') {
        authorizationAborted.resolve()
        return
      }

      closedOffers.push(probe.closed)
      offerCompleted.resolve()
    })
    await page.clock.install()
    await page.addInitScript((holdOffer) => {
      let departing = false
      const request = window.fetch
      window.fetch = (...args) => {
        const path = args[0]
        const signal = args[1]?.signal
        if (signal && typeof path === 'string' && path.endsWith('/direct/authorize')) {
          const abort = () => {
            departing = true
            void window.cairnOAuthProbe({ kind: 'authorization-abort' })
          }

          if (signal.aborted)
            abort()
          else
            signal.addEventListener('abort', abort, { once: true })
        }

        const background = typeof path === 'string' && (path === '/api/installations' || path.endsWith('/tasks/activity') || path.endsWith('/direct/authorize'))
        if (background && departing)
          void window.cairnOAuthProbe({ kind: 'background' })
        return request(...args)
      }

      if (!holdOffer || !location.pathname.endsWith('/mcps'))
        return

      const heldOffers = new WeakMap<RTCPeerConnection, () => void>()
      const close = RTCPeerConnection.prototype.close
      Object.defineProperty(RTCPeerConnection.prototype, 'close', {
        value(this: RTCPeerConnection) {
          Reflect.apply(close, this, [])
          const release = heldOffers.get(this)
          if (!release)
            return
          heldOffers.delete(this)
          departing = true
          release()
        },
      })
      const createOffer = RTCPeerConnection.prototype.createOffer
      Object.defineProperty(RTCPeerConnection.prototype, 'createOffer', {
        async value(this: RTCPeerConnection, options?: RTCOfferOptions) {
          const offer = await Reflect.apply(createOffer, this, [options])
          const peerClosed = () => this.connectionState === 'closed'
          if (peerClosed())
            return offer

          const released = new Promise<void>(resolve => heldOffers.set(this, resolve))
          document.documentElement.dataset.offerReady = 'true'
          await released
          void window.cairnOAuthProbe({ kind: 'offer', closed: peerClosed() })
          return offer
        },
      })
    }, pending === 'offer')

    const authorizing = Promise.withResolvers<void>()
    const authorized = Promise.withResolvers<void>()
    const provider = await mcpProvider({
      beforeAuthorize: async () => {
        authorizing.resolve()
        await authorized.promise
      },
    })
    const errors: string[] = []
    let directCancellationUrl: string | undefined
    let directCancellationReason: string | undefined
    page.on('pageerror', error => errors.push(error.message))
    try {
      await workspace.api('/api/mcps', 'POST', {
        name,
        transport: 'http',
        url: `${provider.origin}/mcp`,
        auth: 'oauth',
        allowPrivateNetwork: true,
      })

      const direct = Promise.withResolvers<void>()
      const directCompleted = Promise.withResolvers<void>()
      page.on('requestfailed', (request) => {
        if (request.url().endsWith('/direct/authorize')) {
          directCancellationUrl = request.url()
          directCancellationReason = request.failure()?.errorText
        }
      })
      if (pending === 'authorization') {
        await page.route('**/direct/authorize', async (route) => {
          const response = await route.fetch()
          direct.resolve()
          await authorizing.promise
          // The departing transport has canceled this held authorization.
          await route.fulfill({ response }).catch(() => {})
          directCompleted.resolve()
        })
      }

      await page.goto(workspacePath('/mcps'))
      await authenticateWorkspace(page)
      if (pending === 'offer')
        await page.waitForFunction(() => document.documentElement.dataset.offerReady === 'true')
      else
        await direct.promise

      const row = page.locator('.mcp-row').filter({ hasText: name })
      const connecting = row.getByRole('button', { name: `Sign in to ${name}`, exact: true }).click()
      await authorizing.promise
      // The abort signal is observable even when route fulfillment races the
      // browser's requestfailed event.
      if (pending === 'authorization')
        await Promise.all([authorizationAborted.promise, directCompleted.promise])
      else
        await offerCompleted.promise

      // Closing the real peer releases its deferred native offer before navigation
      // commits. WebKit also lets us advance the departing page across the initial
      // 3s and recurring 30s shell polls; Chromium holds evaluations until commit.
      if (browserName === 'webkit')
        await page.clock.runFor(31000)

      authorized.resolve()
      await connecting
      await page.waitForURL(url => url.pathname.endsWith('/mcps/callback'))
      await expect(page.getByRole('heading', { name, exact: true, level: 1 })).toBeVisible()
      await expect(connectionState(page)).toHaveText('Connected')
      expect(provider.exchanges).toBe(1)
      expect(backgroundRequests).toBe(0)
      if (pending === 'offer')
        expect(closedOffers).toEqual([true])
      // WebKit reports this held, cancelled fetch as an access-control page error.
      const expectedWebKitCancellation = browserName === 'webkit'
        && pending === 'authorization'
        && directCancellationReason === 'Load request cancelled'
      const unexpectedErrors = [...errors]
      if (expectedWebKitCancellation && directCancellationUrl) {
        const cancelledUrl = new URL(directCancellationUrl)
        const cancellationError = `/${cancelledUrl.host}${cancelledUrl.pathname} due to access control checks.`
        const cancellationErrorIndex = unexpectedErrors.findIndex(error => error === cancellationError)
        if (cancellationErrorIndex !== -1)
          unexpectedErrors.splice(cancellationErrorIndex, 1)
      }

      expect(unexpectedErrors).toEqual([])
    }
    finally {
      authorizing.resolve()
      authorized.resolve()
      try {
        await page.unrouteAll({ behavior: 'wait' })
      }
      finally {
        await provider.close()
      }
    }
  })
}

test('adds, signs in, narrows tools and shows agent access for MCP connections on desktop and mobile', async ({ page, workspace }, testInfo) => {
  test.setTimeout(90000)
  const provider = await mcpProvider()
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  try {
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    await expect(page.getByRole('heading', { name: 'MCPs', exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')

    // A pasted local URL asks for private network access, then detects OAuth sign-in.
    await dialog.getByLabel('Server URL, command or JSON config').fill(`${provider.origin}/mcp`)
    await expect(dialog.getByText('The server or its sign-in provider uses a private network address or plain HTTP.')).toBeVisible()
    await expect(dialog.getByRole('button', { name: 'Add and test', exact: true })).toBeDisabled()
    await dialog.getByRole('switch', { name: 'Allow private network' }).check()
    await expect(dialog.getByTestId('mcp-detection')).toContainText('asks for OAuth sign-in')
    await expect(dialog.getByRole('radio', { name: /Sign in.*Detected/ })).toHaveAttribute('aria-checked', 'true')
    await expect(dialog.getByText('opens to approve access, then you come back here.')).toBeVisible()
    await dialog.getByLabel('Name', { exact: true }).fill('Design workspace')
    for (const theme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: theme })
      for (const width of [1440, 320, 390]) {
        await page.setViewportSize({ width, height: width === 1440 ? 1000 : 844 })
        await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
        await expectSingleScroll(page)
        await page.screenshot({ path: testInfo.outputPath(`${theme}-${width}-add-url.png`), animations: 'disabled' })
      }
    }

    // One click saves and leaves for the provider; the callback returns to the connection.
    await dialog.getByRole('button', { name: 'Add and sign in', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Design workspace', exact: true, level: 1 })).toBeVisible()
    await expect(connectionState(page)).toHaveText('Connected')
    expect(provider.exchanges).toBe(1)

    // The provider requires a document navigation. Use workspace links from here
    // so the journey doesn't interrupt unrelated background requests with reloads.
    const documentTimeOrigin = await page.evaluate(() => performance.timeOrigin)
    const settingsSections = page.getByRole('navigation', { name: 'Settings sections' })
    const integrations = page.getByRole('navigation', { name: 'Integrations', exact: true })
    const backToSettings = page.getByRole('main').getByRole('link', { name: 'Back to settings', exact: true })
    const backToMcps = page.getByRole('link', { name: 'Back to MCPs', exact: true })
    const designWorkspace = page.getByRole('link', { name: 'Design workspace', exact: true })
    const mcpSections = page.getByRole('navigation', { name: 'MCP sections' })

    await page.getByRole('button', { name: /^Tools/ }).click()
    const resetWorkspace = page.locator('.mcp-tool').filter({ hasText: 'Reset workspace' }).getByRole('checkbox')
    await resetWorkspace.uncheck()
    await resetWorkspace.check()
    await expect(page.getByRole('radio', { name: /All tools, including new ones/ })).toHaveAttribute('aria-checked', 'true')
    await expect(page.getByRole('region', { name: 'Unsaved changes' })).toBeHidden()
    await page.getByRole('radio', { name: /Only the tools I pick/ }).click()
    await page.locator('.mcp-tool').filter({ hasText: 'Reset workspace' }).getByRole('checkbox').uncheck()
    await expect(page.locator('.mcp-tool').filter({ hasText: 'Echo message' }).getByRole('checkbox')).toBeChecked()
    await expect(page.getByRole('region', { name: 'Unsaved changes' })).toContainText('1 unsaved change')
    await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
    await expect(page.getByRole('region', { name: 'Unsaved changes' })).toBeHidden()
    const id = new URL(page.url()).pathname.split('/').at(-1)!
    const saved = (await workspace.api('/api/mcps')).find((item: { id: string }) => item.id === id)
    expect(saved.enabledTools).toEqual(['echo'])

    await page.getByRole('button', { name: 'Test now', exact: true }).click()
    await expect(connectionState(page)).toHaveText('Connected')
    for (const theme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: theme })
      for (const width of [1440, 320, 390]) {
        await page.setViewportSize({ width, height: width === 1440 ? 1000 : 844 })
        await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
        await page.screenshot({ path: testInfo.outputPath(`${theme}-${width}-tools.png`), fullPage: true, animations: 'disabled' })
      }
    }

    await backToMcps.click()
    await backToSettings.click()
    await settingsSections.getByRole('link', { name: 'Agents', exact: true }).click()
    await page.getByRole('link', { name: 'New agent', exact: true }).click()
    for (const width of [680, 768]) {
      await page.setViewportSize({ width, height: 900 })
      const nameBox = await page.getByLabel('Name', { exact: true }).boundingBox()
      expect(nameBox?.width ?? 0).toBeGreaterThanOrEqual(240)
      const headingBox = await page.getByRole('heading', { level: 1 }).boundingBox()
      expect(headingBox?.width ?? 0).toBeGreaterThanOrEqual(100)
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
      await expect.poll(() => page.locator('main').evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
    }

    await page.setViewportSize({ width: 390, height: 844 })
    await page.getByLabel('Name', { exact: true }).fill('MCP reader')
    await openAgentSection(page, 'MCP & tools')
    await page.getByRole('group', { name: 'MCP connections access' }).getByRole('button', { name: 'Choose', exact: true }).click()
    await page.getByLabel('Design workspace', { exact: true }).check()
    await page.locator('summary').filter({ hasText: 'Tools ·' }).click()
    await page.getByLabel('All enabled tools', { exact: true }).uncheck()
    await page.getByLabel('echo', { exact: true }).check()
    await expectSingleScroll(page)
    await page.screenshot({ path: testInfo.outputPath('dark-mobile-agent-access.png'), animations: 'disabled' })
    const agentId = await createAgent(page)
    const reader = (await workspace.api('/api/agents')).find((agent: { id: string }) => agent.id === agentId)
    expect(reader.access.mcpTools).toEqual({ [reader.access.mcps[0]]: ['echo'] })

    // Existing non-main agent headers with Rules, Chat and Delete keep their title and avoid pane overflow at 680 px.
    await page.setViewportSize({ width: 680, height: 900 })
    const agentHeadingBox = await page.getByRole('heading', { name: 'MCP reader', level: 1 }).boundingBox()
    expect(agentHeadingBox?.width ?? 0).toBeGreaterThanOrEqual(100)
    await expect.poll(() => page.locator('main').evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)

    // The connection lists the agents that reach it and links to their access.
    await page.getByRole('link', { name: 'Back to agents', exact: true }).click()
    await settingsSections.getByRole('link', { name: 'Integrations', exact: true }).click()
    await integrations.getByRole('link', { name: 'MCPs', exact: true }).click()
    await designWorkspace.click()
    await mcpSections.getByRole('button', { name: /^Agents/ }).click()
    await expect(page).toHaveURL(new RegExp(`/mcps/${id}\\?section=agents$`))

    // Tablet widths beside the sidebar switch MCP editor and header to compact layout without pane overflow.
    for (const width of [680, 768]) {
      await page.setViewportSize({ width, height: 900 })
      const agentsRegion = page.getByRole('region', { name: 'Agents', exact: true })
      const box = await agentsRegion.boundingBox()
      expect(box?.width ?? 0).toBeGreaterThanOrEqual(240)
      const mcpHeadingBox = await page.getByRole('heading', { name: 'Design workspace', level: 1 }).boundingBox()
      expect(mcpHeadingBox?.width ?? 0).toBeGreaterThanOrEqual(100)
      await expect(page.getByRole('switch', { name: 'Available to agents', exact: true })).toBeVisible()
      await expect(page.getByText('Available to agents', { exact: true })).toBeVisible()
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)
      await expect.poll(() => page.locator('main').evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
    }

    await page.setViewportSize({ width: 390, height: 844 })
    await expect(page.getByRole('switch', { name: 'Available to agents', exact: true })).toBeVisible()
    await expect(page.getByText('Available to agents', { exact: true })).toBeVisible()
    const reach = page.getByRole('region', { name: 'Agents', exact: true })
    await expect(reach.getByText('MCP reader', { exact: true })).toBeVisible()
    await expect(reach.getByText('1 of 1 tool', { exact: true })).toBeVisible()
    await expect(reach.getByRole('link', { name: 'Edit access for MCP reader', exact: true })).toHaveAttribute('href', new RegExp(`/agents/${agentId}\\?section=mcps$`))
    await page.screenshot({ path: testInfo.outputPath('dark-mobile-agents.png'), fullPage: true, animations: 'disabled' })

    // Load the Agents deep link in a fresh tab without reloading the active journey.
    const linkedPage = await page.context().newPage()
    try {
      linkedPage.on('pageerror', error => errors.push(error.message))
      await linkedPage.setViewportSize({ width: 390, height: 844 })
      await linkedPage.goto(page.url())
      await expect(linkedPage.getByRole('region', { name: 'Agents', exact: true }).getByText('MCP reader', { exact: true })).toBeVisible()
    }
    finally {
      await linkedPage.close()
    }

    await page.getByRole('link', { name: 'Overview', exact: true }).click()
    await workspace.api(`/api/agents/${agentId}`, 'PUT', {
      ...reader,
      access: { ...reader.access, mcps: [], mcpTools: {} },
    })
    await mcpSections.getByRole('button', { name: /^Agents/ }).click()
    await expect(reach.getByText('MCP reader', { exact: true })).toHaveCount(0)

    // The list shows it ready, with its tools and agents.
    await page.setViewportSize({ width: 1440, height: 1000 })
    await backToMcps.click()
    const row = page.locator('.mcp-row').filter({ hasText: 'Design workspace' })
    await expect(row).toHaveAttribute('data-health', 'connected')
    await expect(row).toContainText('1 of 2')
    await page.screenshot({ path: testInfo.outputPath('dark-1440-list.png'), animations: 'disabled' })
    await page.setViewportSize({ width: 1100, height: 844 })
    await expect(row.getByText('1/2 tools', { exact: true })).toBeInViewport({ ratio: 1 })
    await expect(row.getByText(/^\d+ agents?$/).filter({ visible: true })).toBeInViewport({ ratio: 1 })
    // Narrow desktops switch to compact rows so connection names keep readable width beside the sidebar.
    await page.setViewportSize({ width: 920, height: 900 })
    const nameBox = await row.getByRole('link', { name: 'Design workspace', exact: true }).boundingBox()
    expect(nameBox?.width ?? 0).toBeGreaterThanOrEqual(100)
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1)

    // A pasted command keeps its variables and opens on its own page once added.
    await page.setViewportSize({ width: 390, height: 844 })
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const commandInput = dialog.getByLabel('Server URL, command or JSON config')
    // Variables of an earlier command line go away with it.
    await commandInput.fill('OLD_TOKEN=synthetic npx other-mcp')
    await expect(dialog.getByLabel('Variable 1 name')).toHaveValue('OLD_TOKEN')
    await commandInput.fill('pnpm dlx example-mcp-server')
    await expect(dialog.getByLabel('Variable 1 name')).toHaveCount(0)
    await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Example')
    // Run the failing connection test with an offline command.
    await commandInput.fill('printf %s example-mcp-server')
    await dialog.getByLabel('Name', { exact: true }).fill('Local tooling')
    await dialog.getByRole('button', { name: 'Add variable' }).click()
    await dialog.getByLabel('Variable 1 name').fill('API_TOKEN')
    await dialog.getByLabel('Variable 1 value').fill('synthetic-browser-test-token')
    await page.screenshot({ path: testInfo.outputPath('dark-mobile-command-editor.png'), animations: 'disabled' })
    await dialog.getByRole('button', { name: 'Add and test', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Local tooling', exact: true, level: 1 })).toBeVisible()
    await expect(connectionState(page)).toHaveText('Connection error')
    const local = (await workspace.api('/api/mcps')).find((item: { name: string }) => item.name === 'Local tooling')
    expect(local).toMatchObject({
      transport: 'stdio',
      command: 'printf',
      args: ['%s', 'example-mcp-server'],
      envKeys: ['API_TOKEN'],
    })

    // A saved variable removed and typed again under the same name is replaced, not deleted.
    // On a phone viewport, the navigation dock hides so the sticky save bar stays unobstructed.
    await page.getByRole('button', { name: /^Server/ }).click()
    await page.getByRole('button', { name: 'Remove variable 1' }).click()
    await page.getByRole('button', { name: 'Add variable' }).click()
    await page.getByLabel('Variable 1 name').fill('API_TOKEN')
    await page.getByLabel('Variable 1 value').fill('synthetic-replacement-token')
    await expect(page.locator('nav.dock')).toBeHidden()
    await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
    await expect(page.getByRole('region', { name: 'Unsaved changes' })).toBeHidden()
    expect((await workspace.api('/api/mcps')).find((item: { name: string }) => item.name === 'Local tooling').envKeys).toEqual(['API_TOKEN'])

    // A failing connection comes first, with its reason and the action that fixes it.
    await backToMcps.click()
    await expect(page.locator('.mcp-row').filter({ hasText: 'Local tooling' })).not.toHaveAttribute('data-health', 'connected')
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: width === 1440 ? 1000 : 844 })
      await expect(row.getByText(/^Checked /).filter({ visible: true })).toBeVisible()
      await page.screenshot({ path: testInfo.outputPath(`dark-${width}-list-states.png`), fullPage: true, animations: 'disabled' })
    }

    // The open actions menu floats above the header instead of squeezing the name.
    await designWorkspace.click()
    const heading = page.getByRole('heading', { name: 'Design workspace', exact: true, level: 1 })
    await expect(heading).toBeVisible()
    const closedHeading = await heading.boundingBox()
    await page.getByRole('button', { name: 'Actions for Design workspace' }).click()
    await expect(page.getByRole('menuitem', { name: 'Remove credentials', exact: true })).toBeVisible()
    const openHeading = await heading.boundingBox()
    expect(openHeading!.width).toBeCloseTo(closedHeading!.width, 0)
    expect(openHeading!.height).toBeCloseTo(closedHeading!.height, 0)
    await page.getByRole('menuitem', { name: 'Remove credentials', exact: true }).click()
    await dialog.getByRole('button', { name: 'Remove credentials', exact: true }).click()
    await expect(connectionState(page)).toHaveText('Sign in required')
    expect(await page.evaluate(() => performance.timeOrigin)).toBe(documentTimeOrigin)
    expect(errors).toEqual([])
  }
  finally { await provider.close() }
})

test('a slow catalogue still returns partial OAuth detection through the real relay', async ({ page }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  const release = Promise.withResolvers<void>()
  const provider = await mcpProvider({
    perToolAuthorization: true,
    resourceMetadata: 'advertised',
    beforeToolsList: () => release.promise,
  })
  try {
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')
    await dialog.getByLabel('Server URL, command or JSON config').fill(`${provider.origin}/mcp`)
    const waiting = page.waitForResponse(response => response.url().endsWith('/mcps/probe')
      && response.request().postDataJSON().allowPrivateNetwork === true, { timeout: 29000 })
    await dialog.getByRole('switch', { name: 'Allow private network' }).check()
    const response = await waiting
    expect(response.status()).toBe(200)
    expect(await response.json()).toMatchObject({
      reachable: true,
      auth: 'oauth',
      toolCount: null,
      error: 'The server took too long to answer.',
    })
    await expect(dialog.getByRole('button', { name: 'Add and sign in', exact: true })).toBeVisible()
  }
  finally {
    release.resolve()
    await provider.close()
  }
})

test('imports the servers of a pasted client configuration', async ({ page, workspace }) => {
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({
    mcpServers: {
      'bad-ftp': { url: 'ftp://example.com/mcp' },
      'notes': { command: 'printf', args: ['notes'] },
      'secret-notes': { command: 'printf', args: ['secret'], env: { NOTES_TOKEN: '<YOUR_TOKEN>' } },
      'constructor': { url: 'http://127.0.0.1:9/mcp' },
      'keyed': { url: 'https://keyed.example.com/mcp', headers: { 'X-API-Key': 'synthetic' } },
      'wrong-port': { command: 'printf', args: ['--port', 8080] },
      'wrong-container': { command: 'printf', args: '--port 8080' },
      'array-env': { command: 'printf', env: ['SETTING=fixture'] },
      'object-env-value': { command: 'printf', env: { SETTING: { toString: 'fixture' } } },
      'array-headers': { url: 'https://bad-headers.example.test/mcp', headers: [{ Authorization: 'Bearer fixture' }] },
    },
  }, null, 2))
  await expect(dialog.getByTestId('mcp-detection')).toContainText('10 servers found')
  await expect(dialog.getByText('Headers not supported', { exact: true })).toBeVisible()
  await expect(dialog.getByLabel('Add Keyed', { exact: true })).toBeDisabled()
  await expect(dialog.getByText('Arguments must be an array of strings')).toHaveCount(2)
  await expect(dialog.getByLabel('Add Wrong Port', { exact: true })).toBeDisabled()
  await expect(dialog.getByLabel('Add Wrong Container', { exact: true })).toBeDisabled()
  await expect(dialog.getByText('Environment must be a name-value object')).toHaveCount(2)
  await expect(dialog.getByText('Headers must be a name-value object')).toBeVisible()
  await expect(dialog.getByLabel('Add Bad Ftp', { exact: true })).toBeDisabled()
  for (const server of ['Array Env', 'Object Env Value', 'Array Headers'])
    await expect(dialog.getByLabel(`Add ${server}`, { exact: true })).toBeDisabled()
  const add = dialog.getByRole('button', { name: 'Add 3 MCPs', exact: true })
  await dialog.getByLabel('NOTES_TOKEN for Secret Notes').fill('synthetic-notes-token')
  // A private address is never granted network access silently.
  const privateSwitch = dialog.getByRole('switch', { name: 'Allow private network for Constructor' })
  await expect(privateSwitch).not.toBeChecked()
  await expect(add).toBeDisabled()
  await privateSwitch.check()
  await add.click()
  await expect(dialog).toBeHidden()
  const saved = await workspace.api('/api/mcps')
  const added = saved.map((item: { name: string, envKeys: string[] }) => [item.name, item.envKeys])
  expect(added).toEqual(expect.arrayContaining([['Notes', []], ['Secret Notes', ['NOTES_TOKEN']], ['Constructor', []]]))
  expect(saved.find((item: { name: string }) => item.name === 'Constructor').allowPrivateNetwork).toBe(true)
  expect(saved.some((item: { name: string }) => item.name === 'Keyed')).toBe(false)
  expect(saved.some((item: { name: string }) => ['Wrong Port', 'Wrong Container', 'Array Env', 'Object Env Value', 'Array Headers'].includes(item.name))).toBe(false)
  for (const name of ['Notes', 'Secret Notes'])
    await expect(page.locator('.mcp-row').filter({ has: page.getByRole('link', { name, exact: true }) })).toBeVisible()
})

test('importing a command with an empty argument is distinct from a command without arguments', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const saved = await workspace.api('/api/mcps', 'POST', {
    name: 'No Arguments',
    transport: 'stdio',
    command: 'printf',
  })
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, route => route.fulfill({ json: { state: 'connected', tools: [] } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({
    mcpServers: {
      'no-arguments': { command: 'printf' },
      'empty-argument': { command: 'printf', args: [''] },
    },
  }))
  await expect(dialog.getByLabel('Add No Arguments')).toBeDisabled()
  await expect(dialog.getByLabel('Add Empty Argument')).toBeChecked()
  await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog).toBeHidden()
  const connections = await workspace.api('/api/mcps')
  expect(connections).toEqual(expect.arrayContaining([
    expect.objectContaining({ id: saved.id, args: [] }),
    expect.objectContaining({ name: 'Empty Argument', args: [''] }),
  ]))
})

test('a Basic authorization template cannot be imported as Bearer', async ({ page }) => {
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({
    // eslint-disable-next-line no-template-curly-in-string -- A literal placeholder in pasted JSON.
    mcpServers: { 'basic-template': { url: 'https://remote.example.test/mcp', headers: { Authorization: 'Basic ${AUTH_B64}' } } },
  }))
  await expect(dialog.getByLabel('Add Basic Template')).toBeDisabled()
  await expect(dialog.getByText('Headers not supported', { exact: true })).toBeVisible()
  await expect(dialog.getByLabel('Token for Basic Template')).toHaveCount(0)
})

test('replacing a pasted URL clears the previous API token', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/mcps/probe', route => route.fulfill({
    json: {
      auth: 'bearer',
      error: '',
      name: '',
      privateNetwork: false,
      reachable: true,
      toolCount: null,
    },
  }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const token = dialog.getByLabel('API token', { exact: true })
  const add = dialog.getByRole('button', { name: 'Add and test', exact: true })

  await paste.fill('https://mcp.example.test/first')
  await token.fill('first-endpoint-fixture-token')
  await expect(add).toBeEnabled()
  await paste.fill('https://mcp.example.test/second')
  await expect(token).toHaveValue('')
  await expect(add).toBeDisabled()
})

test('a public bearer connection does not require access to a private OAuth provider', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/mcps/probe', route => route.fulfill({
    json: {
      auth: 'none',
      error: 'Private network access is disabled for this connection.',
      name: '',
      privateNetwork: true,
      endpointPrivateNetwork: false,
      reachable: true,
      toolCount: route.request().postDataJSON().url.endsWith('/imported') ? 1 : null,
    },
  }))
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, route => route.fulfill({ json: { state: 'connected', tools: [] } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  const open = page.getByRole('button', { name: 'Add MCP', exact: true })
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const direct = 'https://mixed-auth.example.test/direct'
  const imported = 'https://mixed-auth.example.test/imported'
  const bearer = 'https://mixed-auth.example.test/bearer-imported'

  await open.click()
  await paste.fill(direct)
  await expect(dialog.getByRole('switch', { name: 'Allow private network' })).toBeVisible()
  await dialog.getByRole('radio', { name: /API token/ }).click()
  await dialog.getByLabel('API token', { exact: true }).fill('fixture-token')
  await expect(dialog.getByRole('switch', { name: 'Allow private network' })).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Add and test', exact: true }).click()
  await expect(dialog).toBeHidden()
  await page.getByRole('link', { name: 'Back to MCPs', exact: true }).click()

  await open.click()
  await paste.fill(JSON.stringify({ mcpServers: { imported: { url: imported } } }))
  await expect(dialog.getByRole('switch', { name: 'Allow private network for Imported' })).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Add MCP', exact: true })).toBeDisabled()
  await dialog.getByRole('switch', { name: 'Use Imported without signing in' }).check()
  await expect(dialog.getByRole('switch', { name: 'Allow private network for Imported' })).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog).toBeHidden()

  await open.click()
  await paste.fill(JSON.stringify({ mcpServers: { imported: { url: bearer, headers: { Authorization: 'Bearer fixture-token' } } } }))
  await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog).toBeHidden()
  const connections = await workspace.api('/api/mcps') as { url: string, auth: string, allowPrivateNetwork: boolean }[]
  expect(connections.filter(item => [direct, imported, bearer].includes(item.url))).toEqual(expect.arrayContaining([
    expect.objectContaining({ url: direct, auth: 'bearer', allowPrivateNetwork: false }),
    expect.objectContaining({ url: imported, auth: 'none', allowPrivateNetwork: false }),
    expect.objectContaining({ url: bearer, auth: 'bearer', allowPrivateNetwork: false }),
  ]))
})

test('an import can stay anonymous after verifying an empty public tools catalogue', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/mcps/probe', route => route.fulfill({
    json: {
      auth: 'oauth',
      error: '',
      name: 'Public catalogue',
      privateNetwork: false,
      reachable: true,
      toolCount: 0,
    },
  }))
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, route => route.fulfill({ json: { state: 'connected', tools: [] } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const url = 'https://public-oauth.example.test/mcp'
  await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({ mcpServers: { imported: { url } } }))
  await expect(dialog.getByText('Sign in after')).toBeVisible()
  await dialog.getByRole('switch', { name: 'Use Imported without signing in' }).check()
  await expect(dialog.getByText('Sign in after')).toHaveCount(0)
  await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog).toBeHidden()
  const saved = await workspace.api('/api/mcps') as { url: string }[]
  expect(saved.find(item => item.url === url)).toMatchObject({ auth: 'none', allowPrivateNetwork: false })
})

test('an anonymous import still needs consent for a private MCP address', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/mcps/probe', (route) => {
    const allowed = route.request().postDataJSON().allowPrivateNetwork
    return route.fulfill({
      json: {
        auth: allowed ? 'oauth' : 'none',
        error: allowed ? '' : 'Private network access is disabled for this connection.',
        name: '',
        privateNetwork: true,
        endpointPrivateNetwork: true,
        reachable: allowed,
        toolCount: allowed ? 0 : null,
      },
    })
  })
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, route => route.fulfill({ json: { state: 'connected', tools: [] } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const url = 'https://private-catalogue.example.test/mcp'
  await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({ mcpServers: { imported: { url } } }))

  const network = dialog.getByRole('switch', { name: 'Allow private network for Imported' })
  const anonymous = dialog.getByRole('switch', { name: 'Use Imported without signing in' })
  const add = dialog.getByRole('button', { name: 'Add MCP', exact: true })
  await expect(add).toBeDisabled()
  await network.check()
  await anonymous.check()
  await network.uncheck()
  await expect(add).toBeDisabled()
  await network.check()
  await expect(anonymous).toBeChecked()
  await add.click()
  await expect(dialog).toBeHidden()

  const saved = await workspace.api('/api/mcps') as { url: string }[]
  expect(saved.find(item => item.url === url)).toMatchObject({ auth: 'none', allowPrivateNetwork: true })
})

test('batch probes leave relay capacity available and report unavailable checks', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const release = Promise.withResolvers<void>()
  let started = 0
  let active = 0
  let maximum = 0
  await page.route('**/mcps/probe', async (route) => {
    const request = route.request().postDataJSON()
    started++
    active++
    maximum = Math.max(maximum, active)
    await release.promise
    active--
    if (request.url.endsWith('/32'))
      return route.fulfill({ status: 503, json: { error: 'Could not verify fixture.' } })
    await route.fulfill({
      json: {
        auth: 'oauth',
        error: '',
        name: '',
        privateNetwork: false,
        reachable: true,
        toolCount: 1,
      },
    })
  })
  try {
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')
    const mcpServers = Object.fromEntries(Array.from({ length: 33 }, (_, index) => [
      `fixture-${index}`,
      { url: `https://batch-probe.example.test/mcp/${index}` },
    ]))
    await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({ mcpServers }))
    await expect.poll(() => started).toBe(4)
    release.resolve()
    await expect.poll(() => started).toBe(33)
    await expect(dialog.getByText('Check unavailable', { exact: true })).toBeVisible()
    expect(maximum).toBe(4)
  }
  finally {
    release.resolve()
  }
})

test('a registered OAuth client bypasses private automatic registration', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/mcps/probe', route => route.fulfill({
    json: {
      auth: 'oauth',
      error: '',
      name: 'Private registration',
      endpointPrivateNetwork: false,
      registrationPrivateNetwork: true,
      privateNetwork: false,
      reachable: true,
      toolCount: null,
    },
  }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const add = dialog.getByRole('button', { name: 'Add and sign in', exact: true })
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const url = 'https://private-registration.example.test/mcp'
  await paste.fill(url)
  await expect(dialog.getByText('Automatic OAuth registration needs private network access.')).toBeVisible()
  await expect(add).toBeDisabled()
  await dialog.getByText(/OAuth client and scopes/).click()
  await dialog.getByLabel('Client ID', { exact: true }).fill('registered-client')
  await expect(dialog.getByRole('switch', { name: 'Allow private network' })).toHaveCount(0)
  await expect(add).toBeEnabled()

  await paste.fill(JSON.stringify({ mcpServers: { imported: { url } } }))
  const importButton = dialog.getByRole('button', { name: 'Add MCP', exact: true })
  await expect(dialog.getByRole('switch', { name: 'Allow private network for Imported' })).toBeVisible()
  await expect(importButton).toBeDisabled()
  await dialog.getByLabel('Client ID for Imported', { exact: true }).fill('registered-import-client')
  await expect(dialog.getByRole('switch', { name: 'Allow private network for Imported' })).toHaveCount(0)
  await importButton.click()
  await expect(dialog).toBeHidden()
  const connections = await workspace.api('/api/mcps') as { url: string }[]
  expect(connections.find(item => item.url === url)).toMatchObject({
    auth: 'oauth',
    clientId: 'registered-import-client',
    allowPrivateNetwork: false,
  })
})

test('a different path on the same host requires its own private-network consent', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const calls: { url: string, allowPrivateNetwork: boolean }[] = []
  await page.route('**/mcps/probe', (route) => {
    const input = route.request().postDataJSON()
    calls.push(input)
    return route.fulfill({
      json: {
        auth: 'none',
        error: input.allowPrivateNetwork ? '' : 'Private network access is disabled for this connection.',
        name: '',
        privateNetwork: true,
        reachable: input.allowPrivateNetwork,
        toolCount: null,
      },
    })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const consent = dialog.getByRole('switch', { name: 'Allow private network' })
  const first = 'http://127.0.0.1:9001/first'
  const second = 'http://127.0.0.1:9001/second'
  await paste.fill(first)
  await consent.click()
  await expect.poll(() => calls.some(call => call.url === first && call.allowPrivateNetwork)).toBe(true)
  await paste.fill(second)
  await expect.poll(() => calls.find(call => call.url === second)?.allowPrivateNetwork).toBe(false)
  await expect(consent).not.toBeChecked()
  await expect(dialog.getByRole('button', { name: 'Add and test', exact: true })).toBeDisabled()
  expect(calls.some(call => call.url === second && call.allowPrivateNetwork)).toBe(false)
})

test('a late probe can require credentials before an unsent import row is added', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.clock.install()
  const releaseProbe = Promise.withResolvers<void>()
  const firstTesting = Promise.withResolvers<void>()
  const releaseTest = Promise.withResolvers<void>()
  await page.route('**/mcps/probe', async (route) => {
    await releaseProbe.promise
    await route.fulfill({
      json: {
        auth: 'bearer',
        error: '',
        name: '',
        privateNetwork: false,
        reachable: true,
        toolCount: null,
      },
    })
  })
  await page.route('**/test-at-revision', async (route) => {
    firstTesting.resolve()
    await releaseTest.promise
    const connection = (await workspace.api('/api/mcps')).find((item: { id: string }) => item.id === route.request().postDataJSON().id)
    await route.fulfill({ json: { ...connection, state: 'connected', tools: [] } })
  })
  try {
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')
    const endpoint = 'https://late-token-import.example.test/mcp'
    const probing = page.waitForRequest(request => request.url().endsWith('/mcps/probe'))
    await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({
      mcpServers: { first: { command: 'printf', args: ['first'] }, second: { url: endpoint } },
    }))
    await probing
    await page.clock.fastForward(8000)
    await dialog.getByRole('button', { name: 'Add 2 MCPs', exact: true }).click()
    await firstTesting.promise
    releaseProbe.resolve()
    const token = dialog.getByLabel('Token for Second', { exact: true })
    await expect(token).toBeVisible()
    releaseTest.resolve()
    await expect(dialog.getByText('Fill in the missing values for Second before adding it.')).toBeVisible()
    const connections = await workspace.api('/api/mcps') as { url: string }[]
    expect(connections.some(item => item.url === endpoint)).toBe(false)
    await token.fill('synthetic-token')
    await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
    await expect(dialog).toBeHidden()
    const saved = await workspace.api('/api/mcps') as { url: string }[]
    expect(saved.find(item => item.url === endpoint)).toMatchObject({ auth: 'bearer' })
  }
  finally {
    releaseProbe.resolve()
    releaseTest.resolve()
  }
})

test('a late probe keeps an uncertain batch creation on the original settings', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.clock.install()
  const releaseProbe = Promise.withResolvers<void>()
  const releaseCreate = Promise.withResolvers<void>()
  const secondAttempts: unknown[] = []
  let listUnavailable = false
  await page.route('**/mcps/probe', async (route) => {
    await releaseProbe.promise
    await route.fulfill({
      json: {
        auth: 'bearer',
        error: '',
        name: '',
        privateNetwork: false,
        reachable: true,
        toolCount: null,
      },
    })
  })
  await page.route(/\/mcps$/, async (route) => {
    const request = route.request()
    if (request.method() === 'GET' && listUnavailable)
      return route.fulfill({ status: 502, json: { error: 'List unavailable' } })
    if (request.method() === 'POST') {
      const input = request.postDataJSON()
      if (input.name === 'Import Second') {
        secondAttempts.push(input)
        if (secondAttempts.length === 1) {
          await releaseCreate.promise
          const response = await route.fetch()
          expect(response.ok()).toBe(true)
          listUnavailable = true
          return route.fulfill({ status: 502, json: { error: 'Creation response unavailable' } })
        }
      }
    }

    await route.continue()
  })
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, route => route.fulfill({ json: { state: 'connected', tools: [] } }))

  try {
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')
    await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({
      mcpServers: {
        'import-first': { command: 'printf', args: ['import-first'] },
        'import-second': { url: 'https://import.example.test/mcp' },
      },
    }))
    await expect(dialog.getByText('Checking how each server signs in…')).toBeVisible()
    await page.clock.fastForward(8000)
    const secondCreation = page.waitForRequest(request => request.url().endsWith('/mcps')
      && request.method() === 'POST' && request.postDataJSON().name === 'Import Second')
    await dialog.getByRole('button', { name: 'Add 2 MCPs', exact: true }).click()
    await secondCreation
    await expect(dialog.getByLabel('Server URL, command or JSON config')).toBeDisabled()
    const probeReply = page.waitForResponse(response => response.url().endsWith('/mcps/probe'))
    releaseProbe.resolve()
    await probeReply
    await expect(dialog.getByText('1 to fill', { exact: true })).toBeHidden()
    releaseCreate.resolve()
    await expect(dialog.getByText('Creation response unavailable')).toBeVisible()
    await expect(dialog.getByText('1 to fill', { exact: true })).toBeHidden()
    const retry = dialog.getByRole('button', { name: 'Add MCP', exact: true })
    await retry.click()
    await expect(dialog).toBeHidden()
    expect(secondAttempts).toEqual([expect.objectContaining({ auth: 'none', creationId: expect.any(String) }), secondAttempts[0]])
    expect((await workspace.api('/api/mcps')).find((item: { name: string }) => item.name === 'Import Second')).toMatchObject({ auth: 'none' })
  }
  finally {
    releaseProbe.resolve()
    releaseCreate.resolve()
  }
})

test('editing a partial import keeps acknowledged servers out of the retry', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  let staleList = false
  await page.route(/\/mcps$/, async (route) => {
    const request = route.request()
    if (request.method() === 'GET' && staleList)
      return route.fulfill({ status: 502, json: { error: 'List unavailable' } })
    if (request.method() === 'POST') {
      if (request.postDataJSON().name === 'Import Committed')
        staleList = true
      if (request.postDataJSON().name === 'Import Broken')
        return route.fulfill({ status: 502, json: { error: 'Fixture import failed' } })
    }

    await route.continue()
  })
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, route => route.fulfill({ json: { state: 'connected', tools: [] } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const first = { command: 'printf', args: ['committed'] }
  await paste.fill(JSON.stringify({
    mcpServers: {
      'import-committed': first,
      'import-broken': { command: 'printf', args: ['broken'] },
    },
  }))
  await dialog.getByRole('button', { name: 'Add 2 MCPs', exact: true }).click()
  await expect(dialog.getByText('Fixture import failed')).toBeVisible()

  await paste.fill(JSON.stringify({
    mcpServers: {
      'import-alias': first,
      'import-fixed': { command: 'printf', args: ['fixed'] },
    },
  }))
  await expect(dialog.getByLabel('Add Import Alias', { exact: true })).toBeDisabled()
  await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog).toBeHidden()
  const saved = await workspace.api('/api/mcps') as { name: string }[]
  expect(saved.filter(item => ['Import Committed', 'Import Alias', 'Import Fixed'].includes(item.name)).map(item => item.name).sort()).toEqual(['Import Committed', 'Import Fixed'])
})

test('a late probe preserves the settings for retrying an ambiguous creation', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const attempts: unknown[] = []
  let createdId: string
  const releaseProbe = Promise.withResolvers<void>()
  const url = 'https://retry-fixture.example.test/mcp'
  await page.route('**/mcps/probe', async (route) => {
    await releaseProbe.promise
    await route.fulfill({
      json: {
        auth: 'oauth',
        error: '',
        name: 'Late name',
        privateNetwork: false,
        reachable: true,
        toolCount: null,
      },
    })
  })
  await page.route(/\/mcps$/, async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    attempts.push(route.request().postDataJSON())
    if (attempts.length === 1) {
      const response = await route.fetch()
      expect(response.ok()).toBe(true)
      createdId = (await response.json()).id
      return route.fulfill({ status: 502, json: { error: 'Creation response unavailable' } })
    }

    await route.continue()
  })
  let tests = 0
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, (route) => {
    tests++
    return route.fulfill({ json: { state: 'connected', tools: [] } })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.clock.install()
  try {
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')
    const probeRequest = page.waitForRequest(request => request.url().endsWith('/mcps/probe'))
    await dialog.getByLabel('Server URL, command or JSON config').fill(url)
    await probeRequest
    const name = dialog.getByLabel('Name', { exact: true })
    const submittedName = await name.inputValue()
    const add = dialog.getByRole('button', { name: 'Add and test', exact: true })
    await page.clock.fastForward(8000)
    await add.click()
    await expect(dialog.getByText('Creation response unavailable')).toBeVisible()
    releaseProbe.resolve()
    await expect(dialog.getByText(/is slow to answer/)).toBeHidden()
    await expect(name).toHaveValue(submittedName)
    await name.fill('Changed after the response failed')
    await expect(dialog.getByText(/Retries use the settings from the first request/)).toBeVisible()
    await add.click()
    await expect(page.getByRole('heading', { name: submittedName, level: 1 })).toBeVisible()
    expect(attempts).toEqual([expect.objectContaining({ creationId: expect.any(String), auth: 'none' }), attempts[0]])
    const matches = (await workspace.api('/api/mcps') as { id: string, url: string }[])
      .filter(item => item.url === url)
    expect(matches.map(item => item.id)).toEqual([createdId!])
    expect(tests).toBe(0)
  }
  finally {
    releaseProbe.resolve()
  }
})

test('switching away from an uncertain single create requires checking the list before retry', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  let posts = 0
  let listUnavailable = false
  let createdId = ''
  await page.route('**/mcps/probe', route => route.fulfill({
    json: {
      auth: 'oauth',
      error: '',
      name: 'Detected OAuth',
      privateNetwork: false,
      reachable: true,
      toolCount: 1,
    },
  }))
  await page.route(/\/api\/mcps$/, async (route) => {
    if (route.request().method() === 'GET' && listUnavailable) {
      return route.fulfill({ status: 502, json: { error: 'List unavailable' } })
    }

    if (route.request().method() !== 'POST')
      return route.continue()
    posts++
    if (posts !== 1)
      return route.continue()
    const response = await route.fetch()
    expect(response.ok()).toBe(true)
    createdId = (await response.json()).id
    return route.fulfill({ status: 502, json: { error: 'Creation response unavailable' } })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const first = 'https://interrupted.example.test/first'
  await paste.fill(first)
  await dialog.getByRole('button', { name: 'Add and sign in', exact: true }).click()
  await expect(dialog.getByText('Creation response unavailable')).toBeVisible()
  await paste.fill('https://interrupted.example.test/second')
  await expect(dialog.getByRole('button', { name: 'Add and sign in', exact: true })).toBeEnabled()
  await paste.fill(first)
  await expect(dialog.getByText(/Close the form and check the MCP list/)).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Add and sign in', exact: true })).toBeDisabled()
  await paste.fill(JSON.stringify({ mcpServers: { renamed: { url: first } } }))
  await expect(dialog.getByText('Check MCP list', { exact: true })).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Add MCP', exact: true })).toBeDisabled()

  listUnavailable = true
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog.getByText('List unavailable')).toBeVisible()
  await paste.fill(first)
  listUnavailable = false
  await dialog.getByRole('button', { name: 'Check MCP list', exact: true }).click()
  await expect(dialog.getByText(/already uses this URL/)).toBeVisible()
  await expect(dialog.getByRole('button', { name: /^Add and (test|sign in)$/ })).toBeDisabled()
  const retry = dialog.getByRole('button', { name: 'Retry previous request', exact: true })
  await expect(retry).toBeEnabled()
  expect(posts).toBe(1)
  await workspace.api(`/api/mcps/${createdId}`, 'DELETE')
  await retry.click()
  await expect(dialog.getByText('This connection was already created and then deleted.')).toBeVisible()
  await expect(retry).toHaveCount(0)
  await expect(dialog.getByRole('button', { name: /^Add and (test|sign in)$/ })).toBeEnabled()
  expect(posts).toBe(2)
})

test('a rejected uncertain create can be discarded after checking the list', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const attempts: { creationId: string }[] = []
  await page.route(/\/api\/mcps$/, async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    attempts.push(route.request().postDataJSON())
    if (attempts.length !== 1)
      return route.continue()
    const response = await route.fetch()
    expect(response.status()).toBe(400)
    return route.fulfill({ status: 502, json: { error: 'Creation response unavailable' } })
  })
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, route => route.fulfill({ json: { state: 'connected', tools: [] } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const add = dialog.getByRole('button', { name: 'Add and test', exact: true })
  await paste.fill('PATH=fixture printf discarded-request')
  await add.click()
  await expect(dialog.getByText('Creation response unavailable')).toBeVisible()
  await paste.fill('printf discarded-request')
  await add.click()
  await expect(dialog.getByText('Environment variables cannot override the agent runtime or home.')).toBeVisible()
  await dialog.getByRole('button', { name: 'Check list and discard request', exact: true }).click()
  await add.click()
  await expect(dialog).toBeHidden()
  expect(attempts).toHaveLength(3)
  expect(attempts[1]).toEqual(attempts[0])
  expect(attempts[2]!.creationId).not.toBe(attempts[0]!.creationId)
})

test('a definite create rejection lets the private-network probe update the form', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const releaseProbe = Promise.withResolvers<void>()
  await page.route('**/mcps/probe', async (route) => {
    await releaseProbe.promise
    await route.fulfill({
      json: {
        auth: 'none',
        error: 'Private network access is disabled.',
        name: '',
        privateNetwork: true,
        reachable: false,
        toolCount: null,
      },
    })
  })
  await page.route(/\/api\/mcps$/, (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    return route.fulfill({ status: 400, json: { error: 'Invalid connection settings' } })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.clock.install()
  try {
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')
    const probe = page.waitForRequest(request => request.url().endsWith('/mcps/probe'))
    await dialog.getByLabel('Server URL, command or JSON config').fill('https://split-dns.example.test/mcp')
    await probe
    await page.clock.fastForward(8000)
    await dialog.getByRole('button', { name: 'Add and test', exact: true }).click()
    await expect(dialog.getByText('Invalid connection settings')).toBeVisible()
    releaseProbe.resolve()
    await expect(dialog.getByRole('switch', { name: 'Allow private network' })).not.toBeChecked()
    await expect(dialog.getByRole('button', { name: 'Add and test', exact: true })).toBeDisabled()
  }
  finally {
    releaseProbe.resolve()
  }
})

test('a stale list after closing Add MCP still reuses the original OAuth request', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const attempts: { creationId: string, auth: string, name: string }[] = []
  const url = 'https://recover-oauth.example.test/mcp'
  await page.route('**/mcps/probe', route => route.fulfill({
    json: {
      auth: 'oauth',
      error: '',
      name: 'Previously detected OAuth',
      privateNetwork: false,
      reachable: true,
      toolCount: 1,
    },
  }))
  await page.route(/\/api\/mcps$/, async (route) => {
    if (route.request().method() === 'GET' && attempts.length === 1)
      return route.fulfill({ json: { mcps: [] } })
    if (route.request().method() !== 'POST')
      return route.continue()
    attempts.push(route.request().postDataJSON())
    if (attempts.length === 1) {
      const response = await route.fetch()
      expect(response.ok()).toBe(true)
      return route.fulfill({ status: 502, json: { error: 'Creation response unavailable' } })
    }

    await route.continue()
  })

  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  const open = page.getByRole('button', { name: 'Add MCP', exact: true })
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const add = dialog.getByRole('button', { name: 'Add and sign in', exact: true })
  await open.click()
  await paste.fill(url)
  await add.click()
  await expect(dialog.getByText('Creation response unavailable')).toBeVisible()
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await open.click()
  await dialog.getByRole('button', { name: 'Retry previous request', exact: true }).click()
  await expect(dialog).toBeHidden()
  expect(attempts).toEqual([
    expect.objectContaining({ creationId: expect.any(String), auth: 'oauth', name: 'Previously detected OAuth' }),
    attempts[0],
  ])
  const saved = await workspace.api('/api/mcps') as { url: string }[]
  expect(saved.filter(item => item.url === url)).toHaveLength(1)
})

test('distinct entries in a pasted configuration keep separate creation identities', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  let secondAttempt = false
  await page.route(/\/mcps$/, (route) => {
    const request = route.request()
    if (request.method() === 'POST' && request.postDataJSON().name === 'Shared Second' && !secondAttempt) {
      secondAttempt = true
      return route.fulfill({ status: 502, json: { error: 'Second stanza unavailable' } })
    }

    return route.continue()
  })
  await page.route(/\/mcps\/[^/]+\/test-at-revision$/, route => route.fulfill({ json: { state: 'connected', tools: [] } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const endpoint = { command: 'printf', args: ['shared-fixture'] }
  await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({
    mcpServers: {
      'shared-first': { ...endpoint, env: { FIRST: 'first' } },
      'shared-second': { ...endpoint, env: { SECOND: 'second' } },
    },
  }))
  await dialog.getByRole('button', { name: 'Add 2 MCPs', exact: true }).click()
  await expect(dialog.getByText('Second stanza unavailable')).toBeVisible()
  await expect(dialog.getByLabel('Add Shared First')).toBeDisabled()
  await expect(dialog.getByLabel('Add Shared Second')).toBeChecked()
  await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog).toBeHidden()
  const saved = await workspace.api('/api/mcps') as { name: string, envKeys: string[] }[]
  expect(saved.filter(item => ['Shared First', 'Shared Second'].includes(item.name)))
    .toEqual(expect.arrayContaining([
      expect.objectContaining({ name: 'Shared First', envKeys: ['FIRST'] }),
      expect.objectContaining({ name: 'Shared Second', envKeys: ['SECOND'] }),
    ]))
})

test('an unsent import entry added elsewhere is excluded from the retry', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const attemptedNames: string[] = []
  await page.route(/\/api\/mcps$/, async (route) => {
    const request = route.request()
    if (request.method() === 'POST') {
      attemptedNames.push(request.postDataJSON().name)
      if (attemptedNames.length === 1) {
        await workspace.api('/api/mcps', 'POST', {
          name: 'Externally added',
          transport: 'stdio',
          command: 'node',
          args: ['second.js'],
        })
        return route.fulfill({ status: 502, json: { error: 'First stanza unavailable' } })
      }
    }

    return route.continue()
  })
  await page.route('**/test-at-revision', route => route.fulfill({ json: { state: 'connected', tools: [] } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill(JSON.stringify({
    mcpServers: {
      first: { command: 'node', args: ['first.js'] },
      second: { command: 'node', args: ['second.js'] },
    },
  }))
  await dialog.getByRole('button', { name: 'Add 2 MCPs', exact: true }).click()
  await expect(dialog.getByText('First stanza unavailable')).toBeVisible()
  await expect(dialog.getByLabel('Add Second', { exact: true })).toBeDisabled()
  await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog).toBeHidden()
  expect(attemptedNames).toEqual(['First', 'First'])
})

test('an older installation accepts a corrected create without running an unguarded test', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const requests: { name: string, creationId?: string }[] = []
  await page.route(/\/mcps$/, (route) => {
    const request = route.request()
    if (request.method() === 'POST') {
      const input = request.postDataJSON()
      requests.push(input)
      if (input.creationId)
        return route.fulfill({ status: 400, json: { error: 'unknown field `creationId`, expected `name`' } })
    }

    return route.continue()
  })
  const tests: string[] = []
  await page.route(/\/mcps\/[^/]+\/test(?:-at-revision)?$/, (route) => {
    tests.push(route.request().url())
    return route.fulfill({ json: { state: 'connected', tools: [] } })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  await paste.fill('PATH=fixture printf legacy-fixture')
  await dialog.getByLabel('Name', { exact: true }).fill('Older installation')
  const add = dialog.getByRole('button', { name: 'Add and test', exact: true })
  await add.click()
  await expect(dialog.getByText('Environment variables cannot override the agent runtime or home.')).toBeVisible()
  await paste.fill('printf legacy-fixture')
  await add.click()
  await expect(page.getByRole('heading', { name: 'Older installation', level: 1 })).toBeVisible()
  expect(requests).toHaveLength(4)
  expect(requests[0].creationId).toEqual(expect.any(String))
  expect(requests.map(request => request.creationId)).toEqual([requests[0].creationId, undefined, requests[0].creationId, undefined])
  expect(tests).toEqual([])
})

for (const legacy of [false, true]) {
  test(`an unexplained create 400 keeps recovery on a ${legacy ? 'legacy' : 'current'} manager`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const writes: unknown[] = []
    await page.route(/\/api\/mcps$/, async (route) => {
      const request = route.request()
      if (request.method() !== 'POST')
        return route.continue()
      const input = request.postDataJSON()
      if (legacy && input.creationId)
        return route.fulfill({ status: 400, json: { error: 'unknown field `creationId`, expected `name`' } })
      writes.push(input)
      if (writes.length !== 1)
        return route.continue()
      const response = await route.fetch()
      expect(response.ok()).toBe(true)
      return route.fulfill({ status: 400, json: {} })
    })

    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    const open = page.getByRole('button', { name: 'Add MCP', exact: true })
    const dialog = page.getByRole('dialog')
    await open.click()
    await dialog.getByLabel('Server URL, command or JSON config').fill('printf generic-400')
    await dialog.getByLabel('Name', { exact: true }).fill('Generic 400 fixture')
    await dialog.getByRole('button', { name: 'Add and test', exact: true }).click()
    await expect(dialog.getByText('Request failed. Please try again.')).toBeVisible()
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
    await open.click()
    if (legacy) {
      await expect(dialog.getByText('The MCP list already has a connection at this endpoint.')).toBeVisible()
      await expect(dialog.getByRole('button', { name: 'Retry after checking the list' })).toHaveCount(0)
      expect(writes).toHaveLength(1)
    }
    else {
      await dialog.getByRole('button', { name: 'Retry previous request', exact: true }).click()
      await expect(dialog).toBeHidden()
      expect(writes).toHaveLength(2)
      expect(writes[1]).toEqual(writes[0])
    }

    const connections = await workspace.api('/api/mcps') as { name: string }[]
    expect(connections.filter(item => item.name === 'Generic 400 fixture')).toHaveLength(1)
  })
}

test('a legacy creation can be retried explicitly after checking the list', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  let attempts = 0
  await page.route(/\/api\/mcps$/, (route) => {
    const request = route.request()
    if (request.method() !== 'POST')
      return route.continue()
    if (request.postDataJSON().creationId)
      return route.fulfill({ status: 400, json: { error: 'unknown field `creationId`, expected `name`' } })
    if (++attempts === 1)
      return route.fulfill({ status: 502, json: { error: 'Creation response unavailable' } })
    return route.continue()
  })

  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  const open = page.getByRole('button', { name: 'Add MCP', exact: true })
  const dialog = page.getByRole('dialog')
  await open.click()
  await dialog.getByLabel('Server URL, command or JSON config').fill('printf legacy-recovery')
  await dialog.getByLabel('Name', { exact: true }).fill('Legacy recovery')
  await dialog.getByRole('button', { name: 'Add and test', exact: true }).click()
  await expect(dialog.getByText('Creation response unavailable')).toBeVisible()
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await open.click()
  await dialog.getByRole('button', { name: 'Retry after checking the list', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Legacy recovery', exact: true, level: 1 })).toBeVisible()
  expect(attempts).toBe(2)
  const saved = await workspace.api('/api/mcps') as { name: string }[]
  expect(saved.filter(item => item.name === 'Legacy recovery')).toHaveLength(1)
})

test('the OAuth client-metadata refusal leads to the registered client settings', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const name = 'OAuth registration required'
  const created = await workspace.api('/api/mcps', 'POST', {
    name,
    url: 'https://cimd-refused.example.test/mcp',
    auth: 'oauth',
  })
  const reason = 'The provider rejected Cairn\'s OAuth client metadata. Enter a registered client ID under OAuth settings and connect again.'
  await page.route(/\/api\/mcps$/, async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    const item = data.mcps.find((mcp: { id: string }) => mcp.id === created.id)
    Object.assign(item, { state: 'needs-auth', error: reason })
    return route.fulfill({ response, json: data })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  const row = page.locator('[data-health="sign-in"]').filter({ hasText: name })
  await expect(row).toContainText(reason)
  await row.getByRole('button', { name: 'OAuth settings', exact: true }).click()
  await expect(page.getByLabel('Client ID', { exact: true })).toBeVisible()
  await expect(page.getByText(reason)).toBeVisible()
})

for (const setup of [
  {
    field: 'scopes',
    clientId: 'fixture-slack-client',
    scopes: '',
    reason: 'Enter the Slack user scopes approved for your app under OAuth settings.',
  },
  {
    field: 'Client ID',
    clientId: '',
    scopes: 'search:read.public',
    reason: 'Enter the Client ID from your Slack app under OAuth settings.',
  },
]) {
  test(`Slack OAuth settings handle missing ${setup.field}`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const name = `Slack ${setup.field} needed`
    const created = await workspace.api('/api/mcps', 'POST', {
      name,
      url: 'https://mcp.slack.com/mcp',
      auth: 'oauth',
      clientId: setup.clientId,
      scopes: setup.scopes,
    })
    await page.route(/\/api\/mcps$/, async (route) => {
      const response = await route.fetch()
      const data = await response.json()
      const item = data.mcps.find((mcp: { id: string }) => mcp.id === created.id)
      Object.assign(item, { state: 'error', error: setup.reason })
      return route.fulfill({ response, json: data })
    })
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    const row = page.locator('[data-health="error"]').filter({ hasText: name })
    await expect(row).toContainText(setup.reason)
    await row.getByRole('button', { name: 'OAuth settings', exact: true }).click()
    await expect(page.getByText('Slack Client ID and scopes required', { exact: false })).toBeVisible()
    await expect(page.getByLabel('Client ID', { exact: true })).toBeVisible()
    await expect(page.getByLabel('Scopes', { exact: true })).toBeVisible()
  })
}

test('an upgrade does not replay a legacy creation with a lost response', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  let oldManager = true
  let posts = 0
  await page.route(/\/api\/mcps$/, async (route) => {
    if (route.request().method() !== 'POST')
      return route.continue()
    posts++
    if (!oldManager)
      return route.continue()
    if (route.request().postDataJSON().creationId)
      return route.fulfill({ status: 400, json: { error: 'unknown field `creationId`, expected `name`' } })

    const response = await route.fetch()
    expect(response.ok()).toBe(true)
    return route.fulfill({ status: 502, json: { error: 'Creation response unavailable' } })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill('printf legacy-upgrade-fixture')
  await dialog.getByLabel('Name', { exact: true }).fill('Connection across upgrade')
  const add = dialog.getByRole('button', { name: 'Add and test', exact: true })
  await add.click()
  await expect(dialog.getByText('Creation response unavailable')).toBeVisible()
  oldManager = false
  await add.click()
  await expect(dialog.getByText(/Check the MCP list before adding it again/)).toBeVisible()
  expect(posts).toBe(2)
  expect((await workspace.api('/api/mcps') as { name: string }[]).filter(item => item.name === 'Connection across upgrade')).toHaveLength(1)
})

test('an import with no guarded test route offers a manual test', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let unguarded = 0
  await page.route(/\/mcps\/[^/]+\/test$/, (route) => {
    unguarded++
    return route.fulfill({ json: { state: 'connected', tools: [] } })
  })
  await page.route('**/test-at-revision', route => route.fulfill({ status: 404, json: { error: 'Not found' } }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill('{"mcpServers":{"manual":{"command":"printf","args":["manual-fixture"]}}}')
  await dialog.getByRole('button', { name: 'Add MCP', exact: true }).click()
  await expect(dialog).toBeHidden()
  await expect(page.getByText('1 MCP added. Select Test to check them on this installation.')).toBeVisible()
  expect(unguarded).toBe(0)
})

test('probe errors keep verified sign-in distinct from an undetected one', async ({ page }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/mcps/probe', (route) => {
    const url = route.request().postDataJSON().url
    const skipped = url.includes('?')
    const auth = url.includes('oauth-timeout') ? 'oauth' : url.includes('bearer-timeout') ? 'bearer' : 'none'
    const privateProvider = url.includes('private-oauth.example.test')
    return route.fulfill({
      json: {
        skipped,
        auth,
        error: privateProvider ? 'Private network access is disabled for this connection.' : skipped ? '' : 'The server took too long to answer.',
        name: '',
        privateNetwork: privateProvider,
        reachable: !skipped && auth !== 'oauth',
        toolCount: privateProvider ? 1 : null,
      },
    })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  await paste.fill('{"mcpServers":{"query":{"url":"https://query.example.test/mcp?hint=fixture"}}}')
  await expect(dialog.getByText('Test after adding', { exact: true })).toBeVisible()
  await expect(dialog.getByText('The server did not answer.')).toHaveCount(0)
  await paste.fill('https://timeout.example.test/mcp')
  await expect(dialog.getByText('The server took too long to answer.')).toBeVisible()
  await expect(dialog.getByText('Detected', { exact: true })).toHaveCount(0)
  await paste.fill('https://oauth-timeout.example.test/mcp')
  await expect(dialog.getByRole('button', { name: 'Add and sign in', exact: true })).toBeEnabled()
  await expect(dialog.getByText('The server took too long to answer.')).toBeVisible()
  await paste.fill('https://private-oauth.example.test/mcp')
  await expect(dialog.getByRole('switch', { name: 'Allow private network' })).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Add and test', exact: true })).toBeDisabled()
  await dialog.getByRole('radio', { name: /No sign-in/ }).click()
  await expect(dialog.getByRole('switch', { name: 'Allow private network' })).toHaveCount(0)
  await expect(dialog.getByRole('button', { name: 'Add and test', exact: true })).toBeEnabled()
  await paste.fill('{"mcpServers":{"required-token":{"url":"https://bearer-timeout.example.test/mcp"}}}')
  await expect(dialog.getByLabel('Token for Required Token')).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Add MCP', exact: true })).toBeDisabled()
})

test('an active effect filter remains clearable when a retest removes annotations', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const created = await workspace.api('/api/mcps', 'POST', {
    name: 'Effect filter fixture',
    url: 'https://effects.example.test/mcp',
  })
  const tool = {
    name: 'reset',
    title: 'Reset',
    description: null,
    inputSchema: {},
  }
  let tools: (typeof tool & { annotations?: { destructiveHint: boolean } })[] = [{ ...tool, annotations: { destructiveHint: true } }]
  await page.route(/\/api\/mcps$/, route => route.fulfill({ json: { mcps: [{ ...created, tools }] } }))
  await page.route('**/test-at-revision', (route) => {
    tools = [tool]
    return route.fulfill({
      json: {
        ...created,
        tools,
        state: 'connected',
        checkedAt: Date.now(),
      },
    })
  })
  await page.goto(workspacePath(`/mcps/${created.id}?section=tools`))
  await authenticateWorkspace(page)
  const effect = page.getByLabel('Effect', { exact: true })
  await effect.selectOption('destructive')
  await expect(page.getByRole('checkbox', { name: /Reset/ })).toBeVisible()
  await page.getByRole('button', { name: 'Test now', exact: true }).click()
  await expect(page.getByText('No matching tools.')).toBeVisible()
  await effect.selectOption('any')
  await expect(page.getByRole('checkbox', { name: /Reset/ })).toBeVisible()
})

test('a filtered family control describes and changes the matching tools', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const created = await workspace.api('/api/mcps', 'POST', {
    name: 'Tool family fixture',
    url: 'https://groups.example.test/mcp',
  })
  const tools = ['events', 'notes'].flatMap(family => ['read', 'write', 'archive', 'delete'].map(action => ({
    name: `${family}_${action}`,
    title: null,
    description: null,
    inputSchema: {},
    annotations: { readOnlyHint: action === 'read', destructiveHint: action === 'delete' },
  })))
  await page.route(/\/api\/mcps$/, route => route.fulfill({ json: { mcps: [{ ...created, tools }] } }))
  await page.goto(workspacePath(`/mcps/${created.id}?section=tools`))
  await authenticateWorkspace(page)
  await page.getByRole('radio', { name: /Only the tools I pick/ }).click()
  const effect = page.getByLabel('Effect', { exact: true })
  await effect.selectOption('read')
  const matching = page.getByRole('checkbox', { name: 'All matching Events tools', exact: true })
  await expect(matching).toBeChecked()
  await matching.uncheck()
  await effect.selectOption('any')
  await expect(page.getByRole('checkbox', { name: /events_read/ })).not.toBeChecked()
  await expect(page.getByRole('checkbox', { name: /events_delete/ })).toBeChecked()
})

test('a large catalogue requires the explicit tool policy before editing individual tools', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const created = await workspace.api('/api/mcps', 'POST', {
    name: 'Large catalogue',
    url: 'https://large.example.test/mcp',
  })
  await page.route(/\/mcps$/, async (route) => {
    const response = await route.fetch()
    const { mcps } = await response.json()
    const item = mcps.find((mcp: { id: string }) => mcp.id === created.id)
    item.tools = Array.from({ length: 501 }, (_, index) => ({
      name: `tool_${index}`,
      description: '',
      inputSchema: null,
    }))
    await route.fulfill({ response, json: { mcps } })
  })
  await page.goto(workspacePath(`/mcps/${created.id}?section=tools`))
  await authenticateWorkspace(page)
  const tool = page.locator('.mcp-tool').filter({ has: page.getByText('tool_0', { exact: true }) }).getByRole('checkbox')
  await expect(tool).toBeChecked()
  await expect(tool).toBeDisabled()
  await page.getByRole('radio', { name: /Only the tools I pick/ }).click()
  await expect(tool).not.toBeChecked()
  await expect(tool).toBeEnabled()
})

test('successful removals close their confirmations even if the list refresh fails', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const name = 'Removal confirmation fixture'
  const editedName = 'Pending name kept after removal'
  const created = await workspace.api('/api/mcps', 'POST', {
    name,
    transport: 'stdio',
    command: 'node',
    args: ['fixture.js'],
    env: { API_TOKEN: 'fixture-value' },
  })
  let removed = false
  let mutations = 0
  await page.route(/\/api\/mcps$/, (route) => {
    if (removed)
      return route.fulfill({ status: 502, json: { error: 'List unavailable' } })
    return route.continue()
  })
  await page.route(new RegExp(`/api/mcps/${created.id}(?:/disconnect)?$`), async (route) => {
    if (route.request().method() === 'PUT')
      return route.continue()
    const response = await route.fetch()
    expect(response.ok()).toBe(true)
    removed = true
    mutations++
    await route.fulfill({ response })
  })
  await page.goto(workspacePath(`/mcps/${created.id}?section=server`))
  await authenticateWorkspace(page)
  await page.getByLabel('Name', { exact: true }).fill(editedName)
  const menu = page.getByRole('button', { name: `Actions for ${name}` })
  const dialog = page.getByRole('dialog')
  await menu.click()
  await page.getByRole('menuitem', { name: 'Remove credentials', exact: true }).click()
  await dialog.getByRole('button', { name: 'Remove credentials', exact: true }).click()
  await expect(dialog).toBeHidden()
  await expect(page.getByText('Credentials removed', { exact: true })).toBeVisible()

  const pending = page.waitForResponse(response =>
    response.request().method() === 'PUT' && response.url().endsWith(`/api/mcps/${created.id}`))
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  const saved = await pending
  expect(saved.ok()).toBe(true)
  expect(saved.request().postDataJSON().revision).toBe(created.revision + 1)
  await page.getByRole('button', { name: `Actions for ${editedName}` }).click()
  await page.getByRole('menuitem', { name: 'Delete MCP', exact: true }).click()
  await dialog.getByRole('button', { name: 'Delete MCP', exact: true }).click()
  await expect(dialog).toBeHidden()
  await expect(page.getByRole('heading', { name: 'MCPs', level: 1, exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: editedName, exact: true })).toHaveCount(0)
  expect(mutations).toBe(2)
})

test('a stale list after credential removal does not rebase a draft to an intervening edit', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const name = 'Draft with intervening edit'
  const settings = {
    name,
    transport: 'stdio',
    url: '',
    command: 'node',
    args: ['fixture.js'],
    auth: 'none',
    clientId: '',
    scopes: '',
    allowPrivateNetwork: false,
    enabled: true,
    enabledTools: null,
  }
  const created = await workspace.api('/api/mcps', 'POST', settings)
  await page.goto(workspacePath(`/mcps/${created.id}?section=server`))
  await authenticateWorkspace(page)
  await page.getByLabel('Name', { exact: true }).fill('Pending local name')
  const external = await workspace.api(`/api/mcps/${created.id}`, 'PUT', {
    id: created.id,
    revision: created.revision,
    connection: { ...settings, name: 'Intervening name' },
  })
  await page.route(/\/api\/mcps$/, route => route.fulfill({ json: { mcps: [external] } }))
  await page.getByRole('button', { name: `Actions for ${name}` }).click()
  await page.getByRole('menuitem', { name: 'Remove credentials', exact: true }).click()
  const removal = page.waitForResponse(response => response.url().endsWith('/disconnect'))
  await page.getByRole('dialog').getByRole('button', { name: 'Remove credentials', exact: true }).click()
  expect(await (await removal).json()).toMatchObject({ completed: true, revision: created.revision + 2 })
  await expect(page.getByText('Credentials removed', { exact: true })).toBeVisible()

  const pending = page.waitForResponse(response =>
    response.request().method() === 'PUT' && response.url().endsWith(`/api/mcps/${created.id}`))
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  const refused = await pending
  expect(refused.request().postDataJSON().revision).toBe(created.revision)
  expect(refused.status()).toBe(409)
})

test('removing credentials preserves pending values and still detects concurrent edits', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const settings = {
    name: 'Revision fixture',
    transport: 'stdio',
    url: 'https://retired.example.test/mcp',
    command: 'printf',
    args: ['', 'line one\nline two'],
    auth: 'none',
    clientId: 'retired-client',
    scopes: 'read',
    allowPrivateNetwork: false,
    enabled: true,
    enabledTools: null,
  }
  const created = await workspace.api('/api/mcps', 'POST', { ...settings, env: { EXAMPLE_TOKEN: 'original-fixture' } })
  const removeCredentials = async () => {
    await page.getByRole('button', { name: 'Actions for Revision fixture' }).click()
    await page.getByRole('menuitem', { name: 'Remove credentials', exact: true }).click()
    const dialog = page.getByRole('dialog')
    await dialog.getByRole('button', { name: 'Remove credentials', exact: true }).click()
    await expect(dialog).toBeHidden()
  }

  const save = page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true })
  const stored = async () => (await workspace.api('/api/mcps')).find((item: { id: string }) => item.id === created.id)
  await page.goto(workspacePath(`/mcps/${created.id}?section=server`))
  await authenticateWorkspace(page)
  const name = page.getByLabel('Name', { exact: true })
  const available = page.getByRole('switch', { name: 'Available to agents' })
  await available.uncheck()
  const receivedSave = Promise.withResolvers<void>()
  const releaseSave = Promise.withResolvers<void>()
  await page.route(`**/mcps/${created.id}`, async (route) => {
    receivedSave.resolve()
    await releaseSave.promise
    await route.continue()
  }, { times: 1 })
  try {
    await save.click()
    await receivedSave.promise
    await expect(name).toBeDisabled()
    await expect(available).toBeDisabled()
  }
  finally {
    releaseSave.resolve()
  }

  await expect(save).toBeHidden()
  expect(await stored()).toMatchObject({ enabled: false, args: settings.args, envKeys: ['EXAMPLE_TOKEN'] })

  await page.getByLabel('Argument 1', { exact: true }).fill('first argument')
  await save.click()
  await expect(save).toBeHidden()
  const editedArgs = ['first argument', settings.args[1]]
  expect(await stored()).toMatchObject({ args: editedArgs })

  await page.getByRole('button', { name: 'Add variable' }).click()
  await page.getByLabel('Variable 2 name').fill('EMPTY')
  await save.click()
  await expect(save).toBeHidden()
  const withEmpty = await stored()
  expect(withEmpty.envKeys).toEqual(expect.arrayContaining(['EXAMPLE_TOKEN', 'EMPTY']))

  const tokenRow = withEmpty.envKeys.indexOf('EXAMPLE_TOKEN') + 1
  await page.getByLabel(`Variable ${tokenRow} value`).fill('replacement-fixture')
  await removeCredentials()
  await expect(page.getByLabel('Variable 1 value')).toHaveValue('replacement-fixture')
  await save.click()
  await expect(save).toBeHidden()
  const saved = await stored()
  expect(saved).toMatchObject({ args: editedArgs, envKeys: ['EXAMPLE_TOKEN'] })

  await name.fill('Pending rename')
  await workspace.api(`/api/mcps/${created.id}`, 'PUT', {
    id: created.id,
    revision: saved.revision,
    connection: { ...settings, command: 'echo' },
  })
  await removeCredentials()
  await save.click()
  await expect(page.getByText('This connection was changed elsewhere. Reload it before saving.')).toBeVisible()
  expect(await stored()).toMatchObject({ name: settings.name, command: 'echo' })
  await name.fill(settings.name)
  await expect(page.getByLabel('Command', { exact: true })).toHaveValue('echo')
  await expect(save).toBeHidden()
})

test('editing a pasted command keeps edits to unchanged environment assignments', async ({ page }) => {
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  const value = dialog.getByLabel('Variable 1 value')

  await paste.fill('SERVICE_KEY=original-fixture npx tools --first')
  await expect(dialog.getByText('Command tests run in the installation manager’s home directory.')).toBeVisible()
  await value.fill('edited-fixture')
  await paste.fill('SERVICE_KEY=original-fixture npx tools --second')
  await expect(value).toHaveValue('edited-fixture')
  await paste.fill('SERVICE_KEY=original-fixture npx tools --config=local.json')
  await expect(value).toHaveValue('edited-fixture')
  await paste.fill('SERVICE_KEY=original-fixture npx tools --label \'new')
  await expect(dialog.getByText('Complete the quoted or escaped text in the command.')).toBeVisible()
  await paste.fill('SERVICE_KEY=original-fixture npx tools --label \'new\'')
  await expect(value).toHaveValue('edited-fixture')
  await paste.fill('SERVICE_KEY=new-fixture npx tools --second')
  await expect(value).toHaveValue('new-fixture')

  await dialog.getByRole('button', { name: 'Add variable' }).click()
  await dialog.getByLabel('Variable 2 name').fill('SERVICE_KEY')
  await dialog.getByLabel('Variable 2 value').fill('duplicate-fixture')
  await expect(dialog.getByText('Use a unique name for each environment variable.')).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()
  await dialog.getByRole('button', { name: 'Remove variable 2' }).click()
  await paste.fill('SERVICE_KEY=<TOKEN> node another-server.js')
  await expect(value).toHaveValue('')
  await expect(dialog.getByLabel('Variable 1 name')).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Remove variable 1' })).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()
  await value.fill('typed-for-node-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> python -u different-server.py --mode fast')
  await expect(value).toHaveValue('')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()
  await value.fill('typed-for-python-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> python -u different-server.py --mode slow')
  await expect(value).toHaveValue('typed-for-python-fixture')
  await paste.fill('SERVICE_KEY=<OTHER_TOKEN> python -u different-server.py --mode slow')
  await expect(value).toHaveValue('')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()
  await paste.fill('SERVICE_KEY= python -u different-server.py --mode slow')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeEnabled()

  await paste.fill('SERVICE_KEY=<TOKEN> npm exec mcp-server --package=alpha')
  await value.fill('typed-for-alpha-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> npm exec mcp-server --package=beta')
  await expect(value).toHaveValue('')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()

  await dialog.getByRole('button', { name: 'Add variable' }).click()
  await dialog.getByLabel('Variable 2 name').fill('EXTRA')
  await dialog.getByLabel('Variable 2 value').fill('hand-added-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> pnpm exec npm run start --prefix alpha')
  await value.fill('typed-for-project-alpha-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> pnpm exec npm run start --prefix beta')
  await expect(value).toHaveValue('')
  await expect(dialog.getByLabel('Variable 2 value')).toHaveValue('hand-added-fixture')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()

  await paste.fill('SERVICE_KEY=<TOKEN> PYTHONPATH=/opt/provider-a python -m vendor_mcp')
  await value.fill('typed-for-provider-a-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> PYTHONPATH=/opt/provider-b python -m vendor_mcp')
  await expect(value).toHaveValue('')
  await expect(dialog.getByLabel('Variable 3 value')).toHaveValue('hand-added-fixture')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()
  await paste.fill('PYTHONPATH=/opt/provider-b python -m vendor_mcp')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeEnabled()

  await paste.fill('SERVICE_KEY=<TOKEN> PYTHONPATH=/opt/provider-a python -m vendor_mcp')
  await value.fill('typed-before-lookup-edit-fixture')
  await dialog.getByLabel('Variable 2 value').fill('/opt/provider-b')
  await expect(value).toHaveValue('')
  await expect(dialog.getByLabel('Variable 2 value')).toHaveValue('/opt/provider-b')
  await expect(dialog.getByLabel('Variable 3 value')).toHaveValue('hand-added-fixture')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()

  await dialog.getByRole('button', { name: 'Remove variable 2' }).click()
  await value.fill('typed-for-default-lookup-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> PYTHONPATH=/opt/provider-a python -m vendor_mcp --mode second')
  await expect(dialog.getByLabel('Variable 2 value')).toHaveValue('/opt/provider-a')
  await expect(value).toHaveValue('')
  await expect(dialog.getByLabel('Variable 3 value')).toHaveValue('hand-added-fixture')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()

  await paste.fill('SERVICE_KEY=<TOKEN> pnpm --filter=alpha exec service-mcp --config=local.json')
  await value.fill('typed-for-workspace-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> pnpm --filter=alpha exec service-mcp --config=other.json')
  await expect(value).toHaveValue('typed-for-workspace-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> pnpm --filter=beta exec service-mcp --config=other.json')
  await expect(value).toHaveValue('')

  await paste.fill('SERVICE_KEY=<TOKEN> TSX_TSCONFIG_PATH=/opt/a/tsconfig.json tsx watch ./server.ts')
  await value.fill('typed-for-tsx-fixture')
  await paste.fill('SERVICE_KEY=<TOKEN> TSX_TSCONFIG_PATH=/opt/b/tsconfig.json tsx watch ./server.ts')
  await expect(value).toHaveValue('')
  await expect(dialog.getByLabel('Variable 3 value')).toHaveValue('hand-added-fixture')
})

for (const kind of ['command', 'configuration'] as const) {
  test(`changing a private lookup asks for its password again in a ${kind}`, async ({ page }) => {
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
    const dialog = page.getByRole('dialog')
    const source = kind === 'command'
      ? 'UV_INDEX=<INDEX> UV_INDEX_PRIVATE_PASSWORD=<PASSWORD> uvx vendor-mcp'
      : JSON.stringify({
          mcpServers: {
            'registry-client': {
              command: 'uvx',
              args: ['vendor-mcp'],
              env: { UV_INDEX: '<INDEX>', UV_INDEX_PRIVATE_PASSWORD: '<PASSWORD>' },
            },
          },
        })
    await dialog.getByLabel('Server URL, command or JSON config').fill(source)
    const index = dialog.getByLabel(kind === 'command' ? 'Variable 1 value' : 'UV_INDEX for Registry Client')
    const password = dialog.getByLabel(kind === 'command' ? 'Variable 2 value' : 'UV_INDEX_PRIVATE_PASSWORD for Registry Client')
    const add = dialog.getByRole('button', { name: kind === 'command' ? 'Add and test' : 'Add MCP', exact: true })
    await password.pressSequentially('initial-password-fixture')
    await index.pressSequentially('private=https://a.example.test/simple')
    await expect(password).toHaveValue('initial-password-fixture')
    await expect(add).toBeEnabled()

    await index.press('Tab')
    await index.fill('private=https://b.example.test/simple')
    await expect(password).toHaveValue('')
    await expect(add).toBeDisabled()
    await password.pressSequentially('new-password-fixture')
    await expect(index).toHaveValue('private=https://b.example.test/simple')
    await expect(add).toBeEnabled()
  })
}

test('a pasted placeholder can borrow a manual value without owning its row', async ({ page }) => {
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  await paste.fill('node first.js')
  await dialog.getByRole('button', { name: 'Add variable' }).click()
  await dialog.getByLabel('Variable 1 name').fill('SERVICE_KEY')
  const value = dialog.getByLabel('Variable 1 value')
  await value.fill('hand-added-fixture')

  await paste.fill('SERVICE_KEY=<TOKEN> node second.js')
  await expect(value).toHaveValue('hand-added-fixture')
  await value.clear()
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()
  await value.fill('hand-added-fixture')
  await paste.fill('SERVICE_KEY=literal-fixture node second.js')
  await expect(value).toHaveValue('literal-fixture')
  await expect(dialog.getByLabel('Variable 2 value')).toHaveValue('hand-added-fixture')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeDisabled()
  await paste.fill('node third.js')
  await expect(dialog.getByLabel('Variable 1 name')).toHaveValue('SERVICE_KEY')
  await expect(value).toHaveValue('hand-added-fixture')
  await expect(dialog.getByRole('button', { name: 'Add and test' })).toBeEnabled()
})

test('pasted endpoints and commands mark unresolved values before probing or adding', async ({ page }) => {
  await useRelayForHttpMocks(page)
  const probes: string[] = []
  await page.route('**/mcps/probe', async (route) => {
    probes.push(route.request().postDataJSON().url)
    await route.fulfill({ status: 400, json: { error: 'Unresolved URL' } })
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  const placeholder = `\${input:mcpToken}`
  const paste = dialog.getByLabel('Server URL, command or JSON config')
  await paste.fill(JSON.stringify({
    servers: {
      'local-tools': { command: 'node', args: ['server.js', '--token', '<your-token>'] },
      'remote-tools': { url: `https://unresolved.example.test/${placeholder}` },
    },
  }))
  await expect(dialog.getByText('Replace URL or command placeholders in the pasted JSON.')).toHaveCount(2)
  await expect(dialog.getByLabel('Add Local Tools', { exact: true })).toBeDisabled()
  await expect(dialog.getByLabel('Add Remote Tools', { exact: true })).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Add MCP', exact: true })).toBeDisabled()
  await paste.fill('node server.js --token \'<YOUR_TOKEN>\'')
  await expect(dialog.getByText('Replace the placeholders in the URL or command.')).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Add and test', exact: true })).toBeDisabled()
  await paste.fill(`https://unresolved.example.test/${placeholder}`)
  await expect(dialog.getByRole('button', { name: 'Add and test', exact: true })).toBeDisabled()
  expect(probes).toEqual([])
})

test('an off connection can cancel pending OAuth sign-in', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const provider = await mcpProvider()
  try {
    const created = await workspace.api('/api/mcps', 'POST', {
      name: 'Off OAuth',
      url: `${provider.origin}/mcp`,
      auth: 'oauth',
      allowPrivateNetwork: true,
      enabled: false,
    })
    await workspace.api(`/api/mcps/${created.id}/connect`, 'POST', { native: false })
    await page.goto(workspacePath(`/mcps/${created.id}`))
    await authenticateWorkspace(page)
    await expect(connectionState(page)).toHaveText('Off')
    const cancelled = page.waitForResponse(response => response.url().endsWith('/cancel'))
    await page.getByRole('button', { name: 'Cancel sign-in', exact: true }).click()
    expect((await cancelled).ok()).toBe(true)
  }
  finally {
    await provider.close()
  }
})

test('an OAuth callback returns to the connection named by its state', async ({ page, workspace }) => {
  const provider = await mcpProvider()
  try {
    const input = { url: `${provider.origin}/mcp`, auth: 'oauth', allowPrivateNetwork: true }
    const first = await workspace.api('/api/mcps', 'POST', { ...input, name: 'First sign-in' })
    const second = await workspace.api('/api/mcps', 'POST', { ...input, name: 'Second sign-in' })
    const consent = await workspace.api(`/api/mcps/${first.id}/connect`, 'POST', { native: false })
    await workspace.api(`/api/mcps/${second.id}/connect`, 'POST', { native: false })
    await page.goto(workspacePath('/mcps'))
    await authenticateWorkspace(page)
    await page.evaluate(id => sessionStorage.setItem('cairn.mcp.oauth-return', id), second.id)
    const state = new URL(consent.url).searchParams.get('state')!
    await page.goto(workspacePath(`/mcps/callback?error=access_denied&state=${encodeURIComponent(state)}`))
    await expect(page.getByRole('heading', { name: 'First sign-in', exact: true, level: 1 })).toBeVisible()
    await expect(page).toHaveURL(`${workspace.url}${workspacePath(`/mcps/${first.id}`)}`)
  }
  finally {
    await provider.close()
  }
})

test('discarding a draft continues the original browser Back navigation', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const name = 'History fixture'
  await workspace.api('/api/mcps', 'POST', {
    name,
    transport: 'stdio',
    command: 'node',
    args: ['history.js'],
  })
  await page.goto(workspacePath('/connections'))
  await authenticateWorkspace(page)
  await page.getByRole('navigation', { name: 'Integrations' }).getByRole('link', { name: 'MCPs', exact: true }).click()
  await page.getByRole('link', { name, exact: true }).click()
  await page.getByRole('switch', { name: 'Available to agents' }).click()
  await page.evaluate(() => history.back())
  await page.getByRole('dialog', { name: 'Discard unsaved changes?' }).getByRole('button', { name: 'Discard changes' }).click()
  await expect(page).toHaveURL(url => url.pathname.endsWith('/mcps'))
  await page.evaluate(() => history.back())
  await expect(page).toHaveURL(url => url.pathname.endsWith('/connections'))
})

test('a browser history jump between connections asks before discarding edits', async ({ page, workspace }) => {
  const command = { transport: 'stdio', command: 'node', args: ['history.js'] }
  const first = await workspace.api('/api/mcps', 'POST', { ...command, name: 'Earlier connection' })
  await workspace.api('/api/mcps', 'POST', { ...command, name: 'Edited connection' })
  await page.goto(workspacePath(`/mcps/${first.id}`))
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: 'Earlier connection', exact: true })).toBeVisible()
  await page.getByRole('link', { name: 'Back to MCPs' }).click()
  await page.getByRole('link', { name: 'Edited connection', exact: true }).click()
  await page.getByRole('switch', { name: 'Available to agents' }).click()

  await page.evaluate(() => history.go(-2))
  const dialog = page.getByRole('dialog', { name: 'Discard unsaved changes?' })
  await expect(dialog).toBeVisible()
  await dialog.getByRole('button', { name: 'Discard changes', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Earlier connection', exact: true })).toBeFocused()
})

test('a late test result cannot restore a deleted connection when refreshing fails', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const name = 'Deleted during test'
  const created = await workspace.api('/api/mcps', 'POST', { name, transport: 'stdio', command: 'printf' })
  const received = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  let listUnavailable = false
  await page.route(/\/api\/mcps$/, route => listUnavailable && route.request().method() === 'GET'
    ? route.fulfill({ status: 503, json: { error: 'List unavailable' } })
    : route.continue())
  await page.route(new RegExp(`/mcps/${created.id}/test(?:-at-revision)?$`), async (route) => {
    received.resolve()
    await release.promise
    await route.fulfill({ json: { ...created, state: 'connected', checkedAt: Date.now() } })
  }, { times: 1 })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  const link = page.getByRole('link', { name, exact: true })
  const row = page.locator('.mcp-row').filter({ has: link })
  try {
    await row.getByRole('button', { name: 'Test', exact: true }).click()
    await received.promise
    await workspace.api(`/api/mcps/${created.id}`, 'DELETE')
    await link.click()
    await expect(page.getByText('This MCP no longer exists.', { exact: false })).toBeVisible()
    listUnavailable = true
    const refreshed = page.waitForResponse(response => response.url().endsWith('/api/mcps') && response.status() === 503)
    release.resolve()
    await refreshed
    await expect(page.getByText('This MCP no longer exists.', { exact: false })).toBeVisible()
    await expect(page.getByRole('heading', { name, exact: true })).toHaveCount(0)
  }
  finally {
    release.resolve()
  }
})

test('a late deletion does not change the destination chosen with Back', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const name = 'Delayed deletion'
  const created = await workspace.api('/api/mcps', 'POST', { name, transport: 'stdio', command: 'printf' })
  await page.goto(workspacePath('/connections'))
  await authenticateWorkspace(page)
  await page.getByRole('navigation', { name: 'Integrations' }).getByRole('link', { name: 'MCPs', exact: true }).click()
  await page.getByRole('link', { name, exact: true }).click()

  const received = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  await page.route(`**/mcps/${created.id}`, async (route) => {
    received.resolve()
    await release.promise
    await route.continue()
  }, { times: 1 })
  try {
    await page.getByRole('button', { name: `Actions for ${name}` }).click()
    await page.getByRole('menuitem', { name: 'Delete MCP', exact: true }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Delete MCP', exact: true }).click()
    await received.promise
    await page.evaluate(() => history.back())
    await expect(page).toHaveURL(url => url.pathname.endsWith('/mcps'))
    await page.evaluate(() => history.back())
    await expect(page).toHaveURL(url => url.pathname.endsWith('/connections'))
    const refreshed = page.waitForResponse(async (response) => {
      if (!response.url().endsWith('/api/mcps') || response.request().method() !== 'GET' || !response.ok())
        return false
      const { mcps } = await response.json()
      return !mcps.some((item: { id: string }) => item.id === created.id)
    })
    release.resolve()
    await refreshed
  }
  finally {
    release.resolve()
  }

  await expect(page.getByText('MCP deleted', { exact: true })).toBeVisible()
  await expect(page).toHaveURL(url => url.pathname.endsWith('/connections'))
  expect(await workspace.api('/api/mcps')).not.toContainEqual(expect.objectContaining({ id: created.id }))
})

test('a saved OAuth addition does not start sign-in after the user goes Back', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const received = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  let signIns = 0
  await page.route('**/mcps/probe', route => route.fulfill({
    json: {
      auth: 'oauth',
      reachable: true,
      name: 'Detached OAuth',
      error: '',
      privateNetwork: false,
    },
  }))
  await page.route(/\/api\/mcps$/, async (route) => {
    if (route.request().method() === 'POST') {
      received.resolve()
      await release.promise
    }

    await route.continue()
  })
  await page.route(/\/api\/mcps\/[^/]+\/connect$/, (route) => {
    signIns++
    return route.fulfill({ status: 400, json: { error: 'Unexpected sign-in' } })
  })

  await page.goto(workspacePath('/connections'))
  await authenticateWorkspace(page)
  await page.getByRole('navigation', { name: 'Integrations' }).getByRole('link', { name: 'MCPs', exact: true }).click()
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill('https://detached.example.test/mcp')
  try {
    await dialog.getByRole('button', { name: 'Add and sign in', exact: true }).click()
    await received.promise
    await page.evaluate(() => history.back())
    await expect(page).toHaveURL(url => url.pathname.endsWith('/connections'))
  }
  finally {
    release.resolve()
  }

  await expect(page.getByText('Connection saved.', { exact: true })).toBeVisible()
  await expect(page).toHaveURL(url => url.pathname.endsWith('/connections'))
  expect(signIns).toBe(0)
  expect(await workspace.api('/api/mcps')).toContainEqual(expect.objectContaining({ name: 'Detached OAuth', auth: 'oauth' }))
})

test('a late sign-in does not redirect a new instance of the MCP list', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const name = 'Delayed sign-in'
  const created = await workspace.api('/api/mcps', 'POST', {
    name,
    url: 'https://oauth-delayed.example.test/mcp',
    auth: 'oauth',
  })
  const received = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  const provider = `${workspace.url}/would-open-oauth-provider`
  await page.route(`**/mcps/${created.id}/connect`, async (route) => {
    received.resolve()
    await release.promise
    await route.fulfill({ json: { url: provider } })
  }, { times: 1 })
  await page.route(provider, route => route.fulfill({ body: 'OAuth provider' }))

  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  try {
    await page.getByRole('button', { name: `Sign in to ${name}`, exact: true }).click()
    await received.promise
    await page.getByRole('link', { name, exact: true }).click()
    await expect(page.getByRole('heading', { name, exact: true })).toBeVisible()
    await page.evaluate(() => history.back())
    await expect(page.getByRole('button', { name: `Sign in to ${name}`, exact: true })).toBeEnabled()
    const response = page.waitForResponse(item => item.url().endsWith(`/mcps/${created.id}/connect`))
    const redirected = page.waitForRequest(request => request.url() === provider, { timeout: 1500 })
      .then(() => true, (error) => {
        if (error.name !== 'TimeoutError')
          throw error
        return false
      })
    release.resolve()
    await response
    expect(await redirected).toBe(false)
    await expect(page).toHaveURL(url => url.pathname.endsWith('/mcps'))
  }
  finally {
    release.resolve()
  }
})

test('a late OAuth response preserves the health of the replacement settings', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const name = 'Replaced OAuth settings'
  const created = await workspace.api('/api/mcps', 'POST', {
    name,
    url: 'https://oauth-delayed.example.test/mcp',
    auth: 'oauth',
  })
  const received = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  await page.route(`**/mcps/${created.id}/connect`, async (route) => {
    received.resolve()
    await release.promise
    await route.fulfill({ json: { url: `${workspace.url}/outdated-provider` } })
  }, { times: 1 })

  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  try {
    await page.getByRole('button', { name: `Sign in to ${name}`, exact: true }).click()
    await received.promise
    await page.getByRole('link', { name, exact: true }).click()
    await page.getByRole('navigation', { name: 'MCP sections' }).getByRole('button', { name: /^Sign-in/ }).click()
    await page.getByRole('radio', { name: /^No sign-in/ }).click()
    const save = page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true })
    await save.click()
    await expect(save).toBeHidden()
    await expect(connectionState(page)).toHaveText('Not tested')

    const refreshed = page.waitForResponse(response => response.url().endsWith('/api/mcps') && response.request().method() === 'GET')
    release.resolve()
    await refreshed
    await expect(connectionState(page)).toHaveText('Not tested')
    await expect(page).toHaveURL(url => url.pathname.endsWith(`/mcps/${created.id}`))
  }
  finally {
    release.resolve()
  }
})

test('a created connection page can render before the list recovers', async ({ page }) => {
  await useRelayForHttpMocks(page)
  let listUnavailable = false
  let created: Record<string, unknown> | undefined
  await page.route(/\/api\/mcps$/, async (route) => {
    if (route.request().method() === 'GET') {
      if (listUnavailable)
        return route.fulfill({ status: 502, json: { error: 'List unavailable' } })
      return route.continue()
    }

    const response = await route.fetch()
    expect(response.ok()).toBe(true)
    created = await response.json()
    listUnavailable = true
    return route.fulfill({ response })
  })
  await page.route('**/test-at-revision', route => route.fulfill({
    json: {
      ...created,
      state: 'connected',
      checkedAt: Date.now(),
      tools: [],
    },
  }))
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill('printf detail-fixture')
  await dialog.getByLabel('Name', { exact: true }).fill('Created during list outage')
  await dialog.getByRole('button', { name: 'Add and test', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Created during list outage', level: 1 })).toBeVisible()
  await expect(connectionState(page)).toHaveText('Connected')
  await page.getByRole('navigation', { name: 'MCP sections' }).getByRole('button', { name: /^Server/ }).click()
  await expect(page.getByLabel('Command', { exact: true })).toHaveValue('printf')
})

test('a lower-revision list does not change the displayed settings or the discard baseline', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.setViewportSize({ width: 1200, height: 900 })
  const created = await workspace.api('/api/mcps', 'POST', {
    name: 'Latest saved settings',
    url: 'https://stale-list.example.test/mcp',
  })
  await page.route(/\/api\/mcps$/, (route) => {
    return route.fulfill({ json: { mcps: [{ ...created, state: 'connected' }] } })
  })
  await page.goto(workspacePath(`/mcps/${created.id}`))
  await authenticateWorkspace(page)
  const status = page.getByTestId('mcp-state')
  await expect(status).toHaveText('Connected')
  const footer = page.getByRole('region', { name: 'Unsaved changes' })
  await page.getByRole('switch', { name: 'Available to agents' }).click()
  await footer.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(footer).toBeHidden()
  await expect(status).toHaveText('Off')
  await expect(page.getByRole('button', { name: '0 agents with access' })).toBeVisible()

  await page.getByRole('navigation', { name: 'MCP sections' }).getByRole('button', { name: /^Server/ }).click()
  const name = page.getByLabel('Name', { exact: true })
  await name.fill('Discarded name')
  await footer.getByRole('button', { name: 'Discard', exact: true }).click()
  await expect(name).toHaveValue('Latest saved settings')
  const unicodeName = `${'a'.repeat(99)}😀`
  await name.fill(unicodeName)
  const savedResponse = page.waitForResponse(response =>
    response.request().method() === 'PUT' && response.url().endsWith(`/api/mcps/${created.id}`))
  await footer.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(footer).toBeHidden()
  const response = await savedResponse
  expect(response.ok()).toBe(true)
  expect(await response.json()).toMatchObject({ enabled: false, name: unicodeName, revision: created.revision + 2 })
})

test('sign-in from a saved connection still works when the list is a revision behind', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const created = await workspace.api('/api/mcps', 'POST', {
    name: 'OAuth on a stale list',
    url: 'https://stale-oauth.example.test/mcp',
    auth: 'oauth',
    clientId: 'fixture-client',
  })
  const provider = `${workspace.url}/current-oauth-provider`
  await page.route(/\/api\/mcps$/, route => route.fulfill({ json: { mcps: [created] } }))
  await page.route(`**/mcps/${created.id}/connect`, route => route.fulfill({ json: { url: provider } }))
  await page.route(provider, route => route.fulfill({ body: 'OAuth provider' }))
  await page.goto(workspacePath(`/mcps/${created.id}?section=server`))
  await authenticateWorkspace(page)
  await page.getByLabel('Name', { exact: true }).fill('Updated OAuth connection')
  const footer = page.getByRole('region', { name: 'Unsaved changes' })
  await footer.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(footer).toBeHidden()
  await expect(page.getByRole('heading', { name: 'Updated OAuth connection', exact: true })).toBeVisible()
  const request = page.waitForRequest(item => item.url().endsWith(`/mcps/${created.id}/connect`))
  await page.getByRole('button', { name: 'Actions for Updated OAuth connection' }).click()
  await page.getByRole('menuitem', { name: 'Sign in', exact: true }).click()
  expect((await request).postDataJSON().revision).toBe(created.revision + 1)
  await expect(page).toHaveURL(provider)
})

test('a replacement token follows its endpoint and automatic tests follow the saved revision', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.setViewportSize({ width: 1200, height: 900 })
  const created = await workspace.api('/api/mcps', 'POST', {
    name: 'Saved endpoint',
    url: 'https://endpoint.example.test/first',
    auth: 'bearer',
    token: 'stored-fixture-token',
    allowPrivateNetwork: true,
  })
  await page.goto(workspacePath(`/mcps/${created.id}?section=sign-in`))
  await authenticateWorkspace(page)
  const nav = page.getByRole('navigation', { name: 'MCP sections' })
  const token = page.getByLabel('API token', { exact: true })
  await token.fill('first-endpoint-fixture-token')
  await expect(page.getByRole('button', { name: 'Test now', exact: true })).toBeDisabled()
  await nav.getByRole('button', { name: /^Server/ }).click()
  await expect(page.getByLabel('Command', { exact: true })).toHaveCount(0)
  await page.getByLabel('Server URL', { exact: true }).fill('https://endpoint.example.test/second')
  await nav.getByRole('button', { name: /^Sign-in/ }).click()
  await expect(token).toHaveValue('')
  await token.fill('second-endpoint-fixture-token')

  await page.route('**/test-at-revision', async (route) => {
    const request = route.request().postDataJSON()
    expect(request).toEqual({ id: created.id, revision: created.revision + 1 })
    const replacement = (await workspace.api('/api/mcps')).find((item: { id: string }) => item.id === created.id)
    expect(replacement).toMatchObject({ allowPrivateNetwork: false })
    await workspace.api(`/api/mcps/${created.id}`, 'PUT', {
      id: created.id,
      revision: request.revision,
      connection: {
        name: 'Concurrent command',
        transport: 'stdio',
        url: '',
        command: 'printf',
        args: ['fixture'],
        auth: 'none',
        clientId: '',
        scopes: '',
        allowPrivateNetwork: false,
        enabled: true,
        enabledTools: null,
      },
    })
    await route.continue()
  }, { times: 1 })

  const response = page.waitForResponse(response => response.url().endsWith('/test-at-revision'))
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  expect((await response).status()).toBe(409)
  const saved = (await workspace.api('/api/mcps')).find((item: { id: string }) => item.id === created.id)
  expect(saved).toMatchObject({ transport: 'stdio', state: 'untested', checkedAt: null })
  await expect(page.getByRole('heading', { name: 'Concurrent command', exact: true, level: 1 })).toBeVisible()
  await page.route('**/test-at-revision', route => route.fulfill({ json: { ...saved, state: 'connected', tools: [] } }), { times: 1 })
  const manual = page.waitForResponse(response => response.url().endsWith('/test-at-revision'))
  await page.getByRole('button', { name: 'Test now', exact: true }).click()
  const retried = await manual
  expect(retried.status()).toBe(200)
  expect(retried.request().postDataJSON().revision).toBe(created.revision + 2)
})

test('automatic sign-in stops if the new connection was replaced before it starts', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await page.route('**/mcps/probe', route => route.fulfill({
    json: {
      auth: 'oauth',
      error: '',
      name: 'New OAuth connection',
      privateNetwork: false,
      reachable: true,
      toolCount: null,
    },
  }))
  await page.route(/\/api\/mcps\/[^/]+\/connect$/, async (route) => {
    const id = new URL(route.request().url()).pathname.split('/').at(-2)!
    const created = (await workspace.api('/api/mcps')).find((item: { id: string }) => item.id === id)
    expect(route.request().postDataJSON()).toEqual({ id, native: false, revision: created.revision })
    await workspace.api(`/api/mcps/${id}`, 'PUT', {
      id,
      revision: created.revision,
      connection: {
        name: 'Updated by another client',
        transport: 'http',
        url: 'https://replacement.example.test/mcp',
        command: '',
        args: [],
        auth: 'oauth',
        clientId: '',
        scopes: '',
        allowPrivateNetwork: false,
        enabled: true,
        enabledTools: null,
      },
    })
    await route.continue()
  })
  await page.goto(workspacePath('/mcps'))
  await authenticateWorkspace(page)
  await page.getByRole('button', { name: 'Add MCP', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('Server URL, command or JSON config').fill('https://new-sign-in.example.test/mcp')
  const response = page.waitForResponse(response => response.url().endsWith('/connect'))
  await dialog.getByRole('button', { name: 'Add and sign in', exact: true }).click()
  expect((await response).status()).toBe(409)
  await expect(page.getByRole('heading', { name: 'Updated by another client', level: 1 })).toBeVisible()
  const saved = (await workspace.api('/api/mcps')).find((item: { name: string }) => item.name === 'Updated by another client')
  expect(saved).toMatchObject({ state: 'untested', url: 'https://replacement.example.test/mcp' })
})
