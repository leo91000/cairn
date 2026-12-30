import type { Locator, Page, WorkerInfo } from '@playwright/test'
import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import {
  copyFile,
  mkdir,
  mkdtemp,
  rm,
  writeFile,
} from 'node:fs/promises'
import { createServer } from 'node:http'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { test as base, expect } from '@playwright/test'
import agentWire from '../../packages/contracts/generated/agent-wire.json' with { type: 'json' }
import { beaconRelayFixture, executeBeaconSql } from './beacon-relay-fixture'
import { NativeFixture } from './native-fixture'

export interface Workspace {
  service: NativeFixture
  restart: () => Promise<void>
  url: string
  installationUrl: string
  projectPath: string
  api: (route: string, method?: string, body?: unknown) => Promise<any>
  signIn: (page: Page) => Promise<void>
  installationId: string
  installationSlug: string
  emailProof: () => { email: string, code: string }
  expireEmailDeliveryCooldown: () => void
  setAccountUsage: (id: string, value: unknown) => Promise<void>
  setOpenCodeGoUsage: (id: string, apiKey: string, value: unknown) => void
  setLegacyCodexLogin: (available: boolean) => Promise<void>
}

// One application per worker; navigation and sign-in share its real beacon context.
let currentWorkspace: Pick<Workspace, 'url' | 'installationSlug' | 'signIn'> | undefined

export const unreadOf = async (workspace: Workspace, id: string) => (await workspace.api('/api/chats')).find((chat: { id: string }) => chat.id === id)?.unread

export function workspacePath(route: string) {
  if (route.startsWith(currentWorkspace!.url))
    route = route.slice(currentWorkspace!.url.length)
  if (!route.startsWith('/') || route.startsWith('/installations/') || route.startsWith('/oauth') || route.startsWith('/authorize'))
    return route
  return `/installations/${currentWorkspace!.installationSlug}${route}`
}

export async function signIn(page: Page, route?: string) {
  if (route !== undefined)
    await page.goto(workspacePath(route))

  await currentWorkspace!.signIn(page)
}

// HTTP response fixtures must remain observable after background negotiation.
// Other journeys and the network bench still exercise the real direct transport.
export async function useRelayForHttpMocks(page: Page) {
  await page.route('**/direct/authorize', route => route.fulfill({ json: { available: false } }))
}

const browserTest = base.extend({
  context: async ({ context }, use) => {
    await use(context)

    // Drain registered HTTP routes on this fixture's context and its open pages
    // before Playwright closes them. Explicitly closed pages, separate contexts,
    // and handlers already removed by unroute or times remain their owners' responsibility.
    const drains = await Promise.allSettled([
      ...context.pages().map(page => page.unrouteAll({ behavior: 'wait' })),
      context.unrouteAll({ behavior: 'wait' }),
    ])
    const failures = drains.filter(result => result.status === 'rejected')
    if (failures.length)
      throw new AggregateError(failures.map(result => result.reason), 'HTTP route teardown failed')
  },
})

async function withWorkspace(
  use: (workspace: Workspace) => Promise<void>,
  workerInfo: Pick<WorkerInfo, 'parallelIndex' | 'project'>,
) {
  const portBase = Number(process.env.CAIRN_BROWSER_PORT_BASE ?? 4322)
  if (!Number.isInteger(portBase) || portBase < 1024 || portBase + 100 + workerInfo.parallelIndex > 65535)
    throw new Error('CAIRN_BROWSER_PORT_BASE must select valid unprivileged installation and beacon ports.')

  const database = new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!)
  const directory = await mkdtemp(path.join(os.tmpdir(), 'cairn-browser-'))
  const home = path.join(directory, 'home')
  const projectPath = path.join(directory, 'project')
  const port = portBase + workerInfo.parallelIndex
  const managerUrl = `http://127.0.0.1:${port}`
  const beacon = await beaconRelayFixture(port + 100)
  const url = beacon.url
  const schema = `browser_${crypto.randomUUID().replaceAll('-', '')}`
  let schemaCreated = false
  const isolatedDatabase = new URL(database)
  isolatedDatabase.searchParams.set('options', `-c search_path=${schema}`)
  const accountEmail = `${schema}@example.test`
  const codexHome = path.join(home, '.codex')
  const codexAuth = path.join(codexHome, 'auth.json')
  let legacyCodexLogin = true
  const syncLegacyCodexLogin = async () => {
    if (!legacyCodexLogin) {
      await rm(codexAuth, { force: true })
      return
    }

    await mkdir(codexHome, { recursive: true })
    await writeFile(codexAuth, JSON.stringify({
      tokens: { access_token: 'synthetic-browser-access', refresh_token: 'synthetic-browser-refresh', account_id: 'fixture' },
    }), { mode: 0o600 })
  }

  const config = {
    dataDir: path.join(directory, 'data'),
    home,
    workspaceRoots: [projectPath],
    codexBin: path.resolve('tests/fixtures/codex.mjs'),
    publicUrl: managerUrl,
    logger: false,
    host: '127.0.0.1',
    port,
    workerEnabled: true,
  }
  const service = new NativeFixture(config)
  const configuration = path.join(directory, 'config.json')
  const usageFile = path.join(directory, 'usage.json')
  const usage: Record<string, unknown> = {}
  const goUsage = new Map<string, unknown>()
  const go = createServer((request, response) => {
    const key = request.headers.authorization?.replace(/^Bearer /, '') ?? ''
    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(goUsage.get(key) ?? {
      usage: {
        rolling: { status: 'ok', percent: 25, resetsAt: new Date(Date.now() + 7200_000).toISOString() },
        weekly: { status: 'ok', percent: 60, resetsAt: new Date(Date.now() + 86400_000).toISOString() },
        monthly: { status: 'ok', percent: 85, resetsAt: new Date(Date.now() + 604800_000).toISOString() },
      },
    }))
  })
  const binary = path.join(directory, 'cairn')
  let log = ''
  let claimCode = ''
  const start = () => {
    const child = spawn(binary, [], {
      env: {
        ...process.env,
        CAIRN_CONFIG: configuration,
        CAIRN_FIXTURE_USAGE: usageFile,
        CAIRN_BEACON_ORIGIN: url,
        CAIRN_INSTALLATION_CLAIM_CODE: claimCode,
        CAIRN_INSTALLATION_NAME: 'Browser workspace',
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    child.stdout.on('data', chunk => log += chunk)
    child.stderr.on('data', chunk => log += chunk)
    return child
  }

  let child: ReturnType<typeof start>
  let closed: ReturnType<typeof once>
  const stop = async () => {
    if (!child || child.exitCode !== null || child.signalCode !== null)
      return
    child.kill('SIGTERM')
    const force = setTimeout(() => child.kill('SIGKILL'), 10000)
    await closed
    clearTimeout(force)
  }

  const waitForHealth = async (timeout: number) => {
    const signal = AbortSignal.timeout(timeout)
    await expect.poll(async () => {
      if (child.exitCode !== null)
        throw new Error(`Native backend exited: ${log}`)
      if (child.signalCode !== null)
        throw new Error(`Native backend terminated by ${child.signalCode}`)

      return fetch(`${managerUrl}/health`, { signal }).then(response => response.ok).catch(() => false)
    }, { timeout, message: 'Waiting for the native backend to answer /health' }).toBe(true)
  }

  let headers: Record<string, string> = { 'content-type': 'application/json', 'origin': url }
  let installationId = ''
  let installationSlug = ''
  const login = async () => {
    // Request a real email proof; never weaken the service's delivery limits.
    let challenge: { challenge: string } | undefined
    await expect.poll(async () => {
      const response = await fetch(`${url}/api/account/email-code`, {
        method: 'POST',
        headers,
        body: JSON.stringify({ email: accountEmail }),
      })
      if (response.ok)
        challenge = await response.json()
      else if (response.status !== 429)
        throw new Error(`Email sign-in failed: ${response.status}`)
      return response.ok
    }, { timeout: 70000 }).toBe(true)
    const code = beacon.messages.at(-1)!.match(/\b\d{8}\b/)![0]
    const response = await fetch(`${url}/api/account/verify`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ challenge: challenge!.challenge, code }),
    })
    expect(response.ok).toBe(true)
    const session = await response.json()
    headers = { ...headers, 'cookie': response.headers.get('set-cookie')!.split(';')[0]!, 'x-csrf-token': session.csrf }
  }

  const ensureSession = async () => {
    const response = await fetch(`${url}/api/account/session`, { headers })
    if (!(await response.json()).authenticated) {
      // Logout revokes the shared proof. Re-sign-in must wait for the real
      // per-address delivery cooldown; assertions keep their own deadlines.
      const info = browserTest.info()
      info.setTimeout(info.timeout + 70000)
      await login()
    }
  }

  const apiPath = (route: string) => route.startsWith('/api/')
    ? `/api/installations/${installationId}${route.startsWith('/api/tokens') ? route.slice(4) : route}`
    : route
  const api = async (route: string, method = 'GET', body?: unknown) => {
    await ensureSession()
    // Journey setup uses concise settings; every actual request still uses the current
    // complete command. Browser-generated calls are exercised independently of this helper.
    const profile = route.match(/^\/api\/agents(?:\/([0-9a-f-]+))?(\/preview)?$/)
    if (profile && body && typeof body === 'object' && !('settings' in body) && ['POST', 'PUT'].includes(method)) {
      const patch = body as Record<string, any>
      const current = profile[1] ? await api(`/api/agents/${profile[1]}`) : null
      const defaults = current ?? agentWire.creates[0].settings
      const {
        id: _id,
        revision: _revision,
        createdAt: _createdAt,
        avatar: _avatar,
        codingAgentDefaults: _codingAgentDefaults,
        ...settings
      } = { ...defaults, ...patch }
      settings.access = { ...defaults.access, ...patch.access }
      delete settings.creationId
      delete settings.nativeNodeReviews
      delete settings.reapproveDelegations
      const review = { nativeNodeReviews: patch.nativeNodeReviews ?? [], reapproveDelegations: patch.reapproveDelegations ?? [] }
      body = profile[1]
        ? {
            agentId: profile[1],
            revision: patch.revision ?? current.revision,
            settings,
            review,
          }
        : { ...(Object.hasOwn(patch, 'creationId') ? { creationId: patch.creationId } : {}), settings, review }
    }

    if (method === 'PUT' && /^\/api\/nodes\/[0-9a-f-]+$/.test(route) && body && typeof body === 'object' && !('revision' in body)) {
      const node = (await api('/api/nodes')).find((node: { id: string }) => route.endsWith(`/${node.id}`))
      body = { ...body, revision: node?.revision }
    }

    const response = await fetch(`${url}${apiPath(route)}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) })
    const result = await response.json()
    expect(response.ok, JSON.stringify(result)).toBe(true)
    return route === '/api/agents' && method === 'GET' ? result.agents : route === '/api/mcps' && method === 'GET' ? result.mcps : result
  }

  const signIn = async (page: Page) => {
    // Navigation's load event can precede the SPA's first session request.
    // Settle that view before adding cookies, so its installation redirect
    // cannot race the reload below.
    const initialAccountView = page.getByLabel('Email address')
      .or(page.getByRole('button', { name: 'Sign out', exact: true, includeHidden: true }))
      .or(page.getByRole('button', { name: /^Account(?::|$)/, includeHidden: true }))
    await expect(initialAccountView.first()).toBeAttached()

    // An authenticated root briefly renders Sign out before choosing its
    // installation. Settle that redirect before cookies or reload, while
    // keeping accounts without installations on their stable account page.
    if (new URL(page.url()).pathname === '/' && await page.getByRole('button', { name: 'Sign out', exact: true, includeHidden: true }).count()) {
      const existing = await (await page.request.get(`${url}/api/account/session`)).json()
      if (existing.authenticated && existing.installations.length) {
        await page.waitForURL(url => url.pathname.startsWith('/installations/'))
        await expect(initialAccountView.first()).toBeAttached()
      }
    }

    await ensureSession()
    const [name, value] = headers.cookie!.split('=')
    await page.context().addCookies([{
      name: name!,
      value: value!,
      url,
      httpOnly: true,
      sameSite: 'Lax',
    }])
    await page.reload()
    await expect(page.getByLabel('Email address')).toHaveCount(0)
  }

  try {
    executeBeaconSql(database, `CREATE SCHEMA ${schema}`)
    schemaCreated = true
    await Promise.all([mkdir(home), mkdir(projectPath)])

    go.listen(0, '127.0.0.1')
    await once(go, 'listening')
    const goPort = (go.address() as { port: number }).port
    await writeFile(configuration, JSON.stringify({
      ...config,
      claudeBin: path.resolve('tests/fixtures/claude.mjs'),
      opencodeBin: path.resolve('tests/fixtures/opencode.mjs'),
      opencodeGoUsageUrl: `http://127.0.0.1:${goPort}/usage`,
      antigravityBin: path.resolve('tests/fixtures/antigravity.mjs'),
    }))
    await writeFile(usageFile, '{}')

    // A developer may rebuild Cargo while this fixture is active. Keep the
    // supervisor's current executable stable for the entire browser journey.
    await copyFile(process.env.CAIRN_TEST_BINARY || path.resolve('target/debug/cairn'), binary)

    const beaconChild = beacon.beacon(isolatedDatabase.toString())
    await beacon.waitForBeacon(beaconChild)
    await login()
    const claim = await fetch(`${url}/api/installations/claim-code`, { method: 'POST', headers, body: '{}' })
    expect(claim.ok).toBe(true)
    claimCode = (await claim.json()).code
    child = start()
    closed = once(child, 'exit')

    // A fresh installation initializes its data directory and claims its identity
    // before serving requests. Keep the relay's online check independent.
    await waitForHealth(30000)
    await expect.poll(async () => {
      const response = await fetch(`${url}/api/installations`, { headers })
      const installations = await response.json()
      installationId = installations[0]?.id || ''
      installationSlug = installations[0]?.slug || installationId
      return installations[0]?.online === true
    }, { timeout: 15000 }).toBe(true)
    currentWorkspace = {
      url,
      installationSlug,
      signIn,
    }

    // Use the legacy host login until a journey adds its own managed account.
    // Set it after the one-time account import so Connections still starts empty.
    await api('/api/accounts')
    await syncLegacyCodexLogin()

    if (!workerInfo.project.metadata.emptyWorkspace) {
      const agent = service.agent({ name: 'Release engineer' })
      const project = await service.project({ name: 'Design system', path: projectPath })
      await service.skills.save('review', '---\nname: review\ndescription: Review the project carefully\n---\nInspect the project and report checks.')
      const startChat = async (text: string) => {
        const chat = service.queueChat({ agentId: agent.id, projectId: project.id }, 'Weekly dependency review', text)
        await expect.poll(() => service.chats.detail(chat.id).execution, { timeout: 10000 }).not.toBeNull()
        return chat.id
      }

      const succeeded = await startChat('Review dependencies and report the checks you ran. fixture:activity')
      await expect.poll(() => service.chats.detail(succeeded).execution?.status, { timeout: 30000 }).toBe('succeeded')
      const cancelled = await startChat('fixture:hang')
      await api(`/api/chats/${cancelled}/stop`, 'POST')
      await expect.poll(() => service.chats.detail(cancelled).execution?.status, { timeout: 30000 }).toBe('cancelled')
    }

    await use({
      url,
      installationUrl: managerUrl,
      installationId,
      installationSlug,
      signIn,
      emailProof: () => ({ email: accountEmail, code: beacon.messages.at(-1)?.match(/\b\d{8}\b/)?.[0] ?? '' }),
      expireEmailDeliveryCooldown: () => {
        const digest = createHash('sha256').update(accountEmail).digest('hex')
        executeBeaconSql(isolatedDatabase, `UPDATE account_rate_limits SET resets_at = now() - interval '1 second' WHERE key = 'email:${digest}'`)
      },
      projectPath,
      service,
      api,
      restart: async () => {
        await stop()
        await rm(codexAuth, { force: true })
        claimCode = ''
        child = start()
        closed = once(child, 'exit')
        await waitForHealth(15000)
        // Local readiness precedes reconnection to the beacon relay.
        await expect.poll(async () => {
          const response = await fetch(`${url}${apiPath('/api/agents')}`, { headers })
          return response.ok
        }, { timeout: 15000 }).toBe(true)
        await api('/api/accounts')
        await syncLegacyCodexLogin()
      },
      setLegacyCodexLogin: async (available) => {
        legacyCodexLogin = available
        await syncLegacyCodexLogin()
      },
      setAccountUsage: async (id, value) => {
        usage[id] = value
        await writeFile(usageFile, JSON.stringify(usage))
      },
      setOpenCodeGoUsage: (id, apiKey, value) => {
        goUsage.set(apiKey, value)
        // Let the next explicit refresh poll the fixture without waiting a minute.
        const account = service.store.accountFixture(id)
        if (account.usage)
          account.usage.attemptedAt = Date.now() - 60001
        service.store.saveAccountFixture(account)
      },
    })
  }
  finally {
    await stop()
    if (go.listening)
      await new Promise<void>(resolve => go.close(() => resolve()))
    await beacon.close()
    if (schemaCreated)
      executeBeaconSql(database, `DROP SCHEMA ${schema} CASCADE`)

    currentWorkspace = undefined
    await rm(directory, { recursive: true, force: true })
  }
}

// Journeys share their application across tests so they can check persistence.
export const test = browserTest.extend<object, { workspace: Workspace }>({
  // Playwright requires a destructuring pattern even with no fixture dependencies.
  // eslint-disable-next-line no-empty-pattern
  workspace: [async ({}, use, info) => withWorkspace(use, info), { scope: 'worker', timeout: 120000 }],
  baseURL: async ({ workspace }, use) => use(workspace.url),
})

// Independent scenarios get their own application, database and rate limits.
export const isolatedWorkspaceTest = browserTest.extend<{ workspace: Workspace }>({
  // eslint-disable-next-line no-empty-pattern
  workspace: [async ({}, use, info) => withWorkspace(use, info), { timeout: 120000 }],
  baseURL: async ({ workspace }, use) => use(workspace.url),
})

export { expect } from '@playwright/test'

// Visible in the viewport is not enough inside dialogs: sticky headers and footers can cover feedback.
export async function expectUncovered(locator: Locator) {
  await expect.poll(() => locator.evaluate((element) => {
    const bounds = element.getBoundingClientRect()
    return element.contains(document.elementFromPoint(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2))
  })).toBe(true)
}

export async function expectSingleScroll(page: Page) {
  const report = await page.evaluate(() => {
    const scrolls = (element: Element) => element.clientHeight > 0 && element.scrollHeight > element.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(element).overflowY)
    const nested: string[] = []
    for (const element of document.querySelectorAll('*')) {
      if (element.matches('textarea') || element.closest('.vs-popup, .theme-popover') || !scrolls(element))
        continue
      for (let parent = element.parentElement; parent; parent = parent.parentElement) {
        if (scrolls(parent))
          nested.push(`${element.className} inside ${parent.className}`)
      }
    }

    return { root: document.documentElement.scrollHeight - innerHeight, horizontal: document.documentElement.scrollWidth - innerWidth, nested }
  })
  expect(report).toEqual({ root: 0, horizontal: 0, nested: [] })
}

export function initializeRepository(projectPath: string) {
  execFileSync('git', ['init', '-b', 'main', projectPath])
  execFileSync('git', ['-C', projectPath, '-c', 'user.name=Test', '-c', 'user.email=test@example.test', 'commit', '--allow-empty', '-m', 'Initial'])
}

// A followed reader stays at the end when its viewport shrinks; a paused one keeps its offset.
export async function expectFollowing(page: Page) {
  const scroller = page.getByRole('region', { name: 'Activity output' })
  const viewport = page.viewportSize()!
  await page.setViewportSize({ ...viewport, height: viewport.height - 120 })
  await expect.poll(() => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(2)
  await page.setViewportSize(viewport)
}

export async function openChatDetails(page: Page) {
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  const details = page.getByTestId('conversation-panel')
  return { details, action: (name: string) => details.getByRole('button', { name, exact: true }) }
}

export async function closeChatDetails(page: Page) {
  const panel = page.getByTestId('conversation-panel')
  await panel.getByRole('button', { name: 'Close conversation panel' }).click()
  await expect(panel).toBeHidden()
}

export async function expectPanelStatus(page: Page, text: string | RegExp) {
  const { details } = await openChatDetails(page)
  await expect(details.getByText(text, { exact: true })).toBeVisible()
  await closeChatDetails(page)
}

export async function openPhoneConversations(page: Page) {
  await page.getByRole('button', { name: 'Conversations', exact: true }).click()
}

export async function expectChatReady(page: Page) {
  await expectPanelStatus(page, 'Ready')
}

// Settings and rights are written on their tab; what an agent can reach opens from its card.
const agentSettings: Record<string, string> = { Instructions: 'identity', Model: 'model', Limits: 'advanced' }

/** Shows a section of an agent's page, from wherever that page is. */
export async function openAgentSection(page: Page, name: string) {
  const tabs = page.getByRole('navigation', { name: 'Agent sections' })
  await expect(tabs).toBeAttached()
  const inline = agentSettings[name] ?? (name === 'Elevated rights' ? 'powers' : undefined)
  if (inline) {
    const section = page.locator(`#agent-section-${inline}`)
    if (!await section.isVisible())
      await tabs.getByRole('link', { name: agentSettings[name] ? 'Settings' : 'Access' }).click()
    await expect(section).toBeVisible()
    return
  }

  const heading = page.getByRole('heading', { name, exact: true, level: 2 })
  if (await page.getByRole('link', { name: 'Back to access', exact: true }).isVisible() && await heading.isVisible())
    return

  await tabs.getByRole('link', { name: 'Access' }).click()
  await page.getByRole('button', { name: `Change ${name}`, exact: true }).click()
  await expect(heading).toBeFocused()
}

// New agents start restricted, and restricted agents need an isolated runner. Journeys that
// run a drafted agent on the shared runner grant it everything, as the owner would.
export async function grantFullAccess(page: Page) {
  for (const [section, group] of [['Projects', 'Projects access'], ['Skills', 'Skills access'], ['MCP & tools', 'MCP connections access']]) {
    await openAgentSection(page, section!)
    await page.getByRole('group', { name: group }).getByRole('button', { name: 'All, including future', exact: true }).click()
  }
}

// Creates the agent drafted on /agents/new and waits for its own page.
export async function createAgent(page: Page) {
  // The created agent's page loads who may use it; a navigation that cancels that request
  // surfaces in WebKit as a page error, so callers continue once it has answered.
  const members = page.waitForResponse(response => new URL(response.url()).pathname.endsWith('/sharing'), { timeout: 15000 }).catch(() => undefined)
  await page.getByRole('button', { name: 'Create agent', exact: true }).click()
  await expect(page).toHaveURL(/\/agents\/[0-9a-f-]{36}$/)
  await members
  return page.url().split('/').at(-1)!
}

// Saves the agent page; `review` confirms the review dialog that powers and secrets require.
export async function saveAgent(page: Page, review = false) {
  const bar = page.getByRole('region', { name: 'Unsaved changes' })
  await bar.getByRole('button', { name: 'Save', exact: true }).click()
  if (review) {
    const dialog = page.getByRole('dialog', { name: 'Review before saving' })
    await dialog.getByRole('button', { name: 'Save', exact: true }).click()
    await expect(dialog).toHaveCount(0)
  }

  await expect(bar).toHaveCount(0)
}
