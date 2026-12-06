import type {
  Browser,
  Page,
  Request,
  TestInfo,
} from '@playwright/test'
import type { AddressInfo } from 'node:net'
import type { Duplex } from 'node:stream'
import { once } from 'node:events'
import { createServer, request as httpRequest } from 'node:http'
import { connect } from 'node:net'
import { join } from 'node:path'
import process from 'node:process'
import { expect, test } from '@playwright/test'
import { MAIN_AGENT_ID } from '../../packages/contracts/constants'
import {
  expectClearedDraftStaysCleared,
  expectEditedAccountDraftSurvivesSend,
  expectLegacyDraftSurvivesRedirect,
  expectProvisionalDraftSurvivesAccount,
  fillSessionStorage,
  openAccountReturnInNewTab,
} from './account-draft-journey'
import { beaconRelayFixture, executeBeaconSql } from './beacon-relay-fixture'
import { enableChatPlan } from './chat-plan-setup'
import { signOutFromMenu } from './navigation'
import { relayProtocolVersion } from './relay-protocol'

test('installation subdomains preserve browser drafts and canonical account access', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'account-access')
})

test('installation subdomains preserve passkey reauthentication, deep links and access changes', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'account-reauth')
})

test('Back to Cairn recovers Plan under quota and clearing only the text keeps Plan across reload', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'plan-draft')
})

test('middle-clicking Back to Cairn restores a subdomain session draft and Plan in a new tab', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'second-tab-session')
})

test('editing a quota-limited subdomain draft in a second tab preserves the original Account snapshot', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'second-tab-quota')
})

test('a subdomain Account history entry cannot restore an explicitly cleared quota-limited Plan draft', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'cleared-draft')
})

test('a central legacy draft survives the subdomain redirect without leaking in HTTP', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'legacy-redirect')
})

test('a legacy draft transfer survives a transient subdomain session error and reload', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'legacy-session-error')
})

test('deleting a conversation in another tab preserves the rest of a pending draft transfer', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'legacy-transfer-deletion')
})

test('Plan fixture setup waits for a successful settings read after a 503', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'plan-setup-error')
})

test('sending an edited subdomain Account draft keeps the original return snapshot', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'edited-send')
})

test('a legacy draft survives email-code sign-in with clean Beacon URLs and is consumed once', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'legacy-sign-in')
})

test('a legacy draft survives subdomain OAuth sign-in through the central Beacon', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'legacy-oauth')
})

for (const method of ['google', 'email'] as const) {
  test(`reloading a path-based legacy draft before ${method} sign-in keeps the draft`, async ({ page, browser }, testInfo) => {
    await runInstallationSubdomainJourney(page, browser, testInfo, `legacy-reload-${method}`)
  })
}

test('two full tabs complete Google sign-in in order and recover their own legacy drafts', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'concurrent-oauth')
})

test('subdomain transfer follows the newer slug revision and keeps its Plan choice', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'newer-slug-transfer')
})

test('sending in one tab leaves the other tab’s Account draft intact', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'isolated-send')
})

test('a central pre-upgrade session draft transfers to the subdomain and is removed from central storage', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'legacy-session-redirect')
})

test('a central pre-upgrade draft transfers when the destination subdomain session storage is full', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'legacy-session-quota')
})

test('Back to Cairn recovers the first quota-limited draft after ten more Account visits', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'concurrent-drafts')
})

test('keyboard shortcuts from central Account focus the destination and preserve a quota-limited draft', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'account-shortcuts')
})

test('keyboard palette conversations from central Account focus the composer and keep the typed text private', async ({ page, browser }, testInfo) => {
  await runInstallationSubdomainJourney(page, browser, testInfo, 'account-palette')
})

for (const storage of ['session', 'quota'] as const) {
  test(`subdomain Account returns a member's provisional Plan draft (${storage})`, async ({ page, browser }, testInfo) => {
    await runInstallationSubdomainJourney(page, browser, testInfo, `provisional-${storage}`)
  })
}

async function runInstallationSubdomainJourney(
  initialPage: Page,
  browser: Browser,
  testInfo: TestInfo,
  scenario: 'account-access' | 'account-reauth' | 'account-shortcuts' | 'account-palette' | 'plan-draft' | 'second-tab-session' | 'second-tab-quota' | 'concurrent-drafts' | 'provisional-session' | 'provisional-quota' | 'cleared-draft' | 'legacy-redirect' | 'legacy-session-redirect' | 'legacy-session-quota' | 'legacy-session-error' | 'legacy-transfer-deletion' | 'legacy-sign-in' | 'legacy-oauth' | 'legacy-reload-google' | 'legacy-reload-email' | 'concurrent-oauth' | 'newer-slug-transfer' | 'isolated-send' | 'edited-send' | 'plan-setup-error',
) {
  let page = initialPage
  const browserName = browser.browserType().name()
  let proxyContext: Awaited<ReturnType<typeof browser.newContext>> | undefined
  test.setTimeout(120000)
  page.setDefaultTimeout(10000)
  // Different browser projects can run this journey at the same time.
  const portBase = Number(process.env.CAIRN_BROWSER_PORT_BASE ?? 4322)
  const beaconPort = portBase + 200 + testInfo.parallelIndex
  if (!Number.isInteger(portBase) || portBase < 1024 || beaconPort > 65535)
    throw new Error('CAIRN_BROWSER_PORT_BASE must select valid unprivileged fixture ports.')
  const fixture = await beaconRelayFixture(beaconPort)
  const database = new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!)
  const schema = `subdomains_${crypto.randomUUID().replaceAll('-', '')}`
  executeBeaconSql(database, `CREATE SCHEMA ${schema}`)
  const isolated = new URL(database)
  isolated.searchParams.set('options', `-c search_path=${schema}`)
  let frontPort = 0
  let holdOAuth = false
  let paletteRequests: { url: string, referrer: string }[] | undefined
  const forwardHost = (host: string) => host.startsWith('localhost:') ? `cairn.localhost:${frontPort}` : host
  const upgraded = new Set<Duplex>()
  const proxy = createServer((request, response) => {
    paletteRequests?.push({ url: request.url ?? '', referrer: request.headers.referer ?? '' })
    const provider = new URL(request.url || '/', `http://127.0.0.1:${frontPort}`)
    if (provider.pathname === '/test/provider/authorize') {
      const callback = new URL(provider.searchParams.get('redirect_uri')!)
      callback.searchParams.set('state', provider.searchParams.get('state')!)
      callback.searchParams.set('code', 'fixture-verified')
      if (holdOAuth) {
        response.writeHead(200, { 'content-type': 'text/html' })
          .end(`<a href="${callback.href.replaceAll('&', '&amp;')}">Authorize fixture sign-in</a>`)
        return
      }

      response.writeHead(302, { location: callback.href }).end()
      return
    }

    if (provider.pathname === '/test/provider/token') {
      response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ access_token: 'fixture-token', token_type: 'Bearer' }))
      return
    }

    if (provider.pathname === '/test/provider/userinfo') {
      response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ sub: 'fixture-owner', email: 'subdomain-owner@example.test', email_verified: true }))
      return
    }

    const upstream = httpRequest({
      hostname: '127.0.0.1',
      port: beaconPort,
      method: request.method,
      path: request.url,
      headers: { ...request.headers, host: forwardHost(request.headers.host || '') },
    }, (source) => {
      response.writeHead(source.statusCode || 502, source.headers)
      source.pipe(response)
    })
    upstream.on('error', () => {
      if (!response.destroyed)
        response.writeHead(502).end()
    })
    // A closed browser stream must release its Beacon and installation stream slots.
    response.on('close', () => upstream.destroy())
    request.on('aborted', () => upstream.destroy())
    request.pipe(upstream)
  })
  proxy.on('upgrade', (request, socket, head) => {
    upgraded.add(socket)
    socket.on('close', () => upgraded.delete(socket))
    const upstream = connect(beaconPort, '127.0.0.1', () => {
      const headers = Object.entries({ ...request.headers, host: forwardHost(request.headers.host || '') })
        .map(([key, value]) => `${key}: ${Array.isArray(value) ? value.join(', ') : value}`)
        .join('\r\n')
      upstream.write(`${request.method} ${request.url} HTTP/${request.httpVersion}\r\n${headers}\r\n\r\n`)
      upstream.write(head)
      socket.pipe(upstream)
      upstream.pipe(socket)
    })
    upstream.on('error', () => socket.destroy())
    socket.on('error', () => upstream.destroy())
  })
  proxy.listen(0, '127.0.0.1')
  await once(proxy, 'listening')
  frontPort = (proxy.address() as AddressInfo).port
  const origin = `http://cairn.localhost:${frontPort}`
  try {
    if (browserName === 'webkit') {
      proxyContext = await browser.newContext({ proxy: { server: `http://127.0.0.1:${frontPort}` } })
      page = await proxyContext.newPage()
      page.setDefaultTimeout(10000)
    }

    const beacon = fixture.beacon(isolated.toString(), {
      CAIRN_BEACON_ORIGIN: origin,
      CAIRN_BEACON_INSTALLATION_SUBDOMAINS: 'true',
      CAIRN_BEACON_GOOGLE_CLIENT_ID: 'fixture-google',
      CAIRN_BEACON_GOOGLE_CLIENT_SECRET: 'fixture-only',
      CAIRN_BEACON_GOOGLE_AUTHORIZATION_URL: `http://127.0.0.1:${frontPort}/test/provider/authorize`,
      CAIRN_BEACON_GOOGLE_TOKEN_URL: `http://127.0.0.1:${frontPort}/test/provider/token`,
      CAIRN_BEACON_GOOGLE_USERINFO_URL: `http://127.0.0.1:${frontPort}/test/provider/userinfo`,
    })
    await fixture.waitForBeacon(beacon, 7000)

    async function signInWithEmail() {
      if (fixture.messages.length) {
        // Advance the disposable fixture's delivery cooldown between sign-ins.
        executeBeaconSql(isolated, 'UPDATE account_rate_limits SET resets_at = now() - interval \'1 second\' WHERE key LIKE \'email:%\'')
      }

      const nextMessage = fixture.messages.length + 1
      await page.getByLabel('Email address').fill('subdomain-owner@example.test')
      await page.getByRole('button', { name: 'Send code', exact: true }).click()
      await expect.poll(() => fixture.messages.length).toBe(nextMessage)
      await page.getByLabel('Email code').fill(fixture.messages.at(-1)!.match(/\b\d{8}\b/)![0])
      await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    }

    async function signInForDraftJourney() {
      if (scenario === 'legacy-oauth' || scenario === 'concurrent-oauth' || scenario === 'legacy-reload-google')
        await page.getByRole('button', { name: 'Continue with Google', exact: true }).click()
      else
        await signInWithEmail()
    }

    await page.goto(origin)
    await signInForDraftJourney()
    await page.getByRole('button', { name: 'Add an installation', exact: true }).click()
    const code = await page.getByLabel('Installation claim code').inputValue()
    fixture.start('target/debug/cairn', {
      DATA_DIR: join(fixture.root, 'data'),
      AGENT_HOME: join(fixture.root, 'home'),
      WORKSPACE_ROOTS: fixture.root,
      NODE_ENV: 'test',
      WORKER_ENABLED: 'false',
      PORT: '0',
      CAIRN_BEACON_ORIGIN: `http://localhost:${frontPort}`,
      CAIRN_INSTALLATION_CLAIM_CODE: code,
      CAIRN_INSTALLATION_NAME: 'Subdomain installation',
    })
    await expect(async () => {
      await page.getByRole('button', { name: 'Refresh installations', exact: true }).click()
      await expect(page.getByRole('navigation', { name: 'Workspace navigation', exact: true })).toBeVisible()
    }).toPass({ timeout: 20000 })
    const hostedOrigin = new URL(page.url()).origin
    expect(hostedOrigin).toMatch(/http:\/\/[a-z]+-[a-z]+-[a-f0-9]{8}\.cairn\.localhost:/)
    await page.goto(`${hostedOrigin}/beacon.html`)
    await expect(page).toHaveURL(`${hostedOrigin}/`)
    const session = await page.evaluate(async () => (await fetch('/api/account/session')).json())
    const installation = session.installations[0]
    const csrf = { 'origin': hostedOrigin, 'x-csrf-token': session.csrf }
    const composer = page.getByLabel('Message', { exact: true })
    const planToggle = page.getByRole('button', { name: 'Plan first', exact: true })
    const installationApi = `${hostedOrigin}/api/installations/${installation.id}`

    async function installationRequest(path: string, method?: string, body?: unknown) {
      const response = await page.evaluate(async ({
        url,
        method,
        headers,
        body,
      }) => {
        const response = await fetch(url, { method, headers, body })
        return { status: response.status, text: await response.text() }
      }, {
        url: installationApi + path,
        method,
        headers: { ...csrf, 'Content-Type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      })
      expect(response.status, `${method ?? 'GET'} ${path}`).toBe(200)
      return JSON.parse(response.text)
    }

    if (scenario === 'plan-setup-error') {
      const path = `${installationApi}/api/settings/chat-plan`
      const methods: string[] = []
      await page.route(path, (route) => {
        methods.push(route.request().method())
        return methods.length === 1
          ? route.fulfill({ status: 503, json: { error: 'Installation temporarily unavailable' } })
          : route.continue()
      })

      await enableChatPlan(installationRequest)
      await page.unroute(path)
      const reads = methods.filter(method => method === 'GET')
      expect(reads.length).toBeGreaterThanOrEqual(2)
      expect(methods).toEqual([...reads, 'PUT'])
      await page.goto(`${hostedOrigin}/chats`)
      await expect(planToggle).toBeEnabled()
      return
    }

    if (scenario === 'legacy-transfer-deletion') {
      await enableChatPlan(installationRequest)

      const deleted = await installationRequest('/api/chats', 'POST', {})
      const retained = await installationRequest('/api/chats', 'POST', {})
      const accountUrl = `${origin}/installations/${installation.slug}/settings/account`
      await page.goto(accountUrl)
      await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
      await page.evaluate(({ id, deleted, retained }) => {
        const prefix = `cairn-chat-draft:${id}:`
        for (const [chat, text] of [[deleted, 'Delete this draft'], [retained, 'Keep this Plan draft']]) {
          sessionStorage.setItem(prefix + chat, text)
          sessionStorage.setItem(`${prefix}${chat}:plan`, 'true')
        }
      }, { id: installation.id, deleted: deleted.slug, retained: retained.id })
      const sessionPath = `${hostedOrigin}/api/account/session`
      let failedSession = false
      await page.route(sessionPath, (route) => {
        if (route.request().frame() === page.mainFrame() && !failedSession) {
          failedSession = true
          return route.fulfill({ status: 503 })
        }

        return route.continue()
      })

      const destination = `${hostedOrigin}/chats/${retained.slug}`
      await page.goto(`${origin}/installations/${installation.id}/chats/${retained.slug}`)
      await expect(page).toHaveURL(destination)
      await expect(page.getByText('Unable to reach Cairn. Please try again.', { exact: true })).toBeVisible()
      expect(failedSession).toBe(true)

      const deletingTab = await page.context().newPage()
      try {
        await deletingTab.goto(`${hostedOrigin}/chats/${deleted.slug}`)
        await deletingTab.getByRole('button', { name: 'Chat details', exact: true }).click()
        await deletingTab.getByRole('menuitem', { name: 'Delete conversation', exact: true }).click()
        await deletingTab.getByRole('button', { name: 'Delete now', exact: true }).click()
        await expect(deletingTab).toHaveURL(`${hostedOrigin}/chats`)
      }
      finally {
        await deletingTab.close()
      }

      const transferred = await page.evaluate(() => Object.keys(localStorage)
        .filter(key => key.startsWith('cairn-draft-transfer:'))
        .flatMap(key => Object.values(JSON.parse(localStorage.getItem(key)!).drafts)))
      expect(transferred.sort()).toEqual(['Keep this Plan draft', 'true'])
      await page.reload()
      await expect(page).toHaveURL(destination)
      await expect(composer).toHaveValue('Keep this Plan draft')
      await expect(planToggle).toHaveAttribute('aria-pressed', 'true')
      expect(await page.evaluate(() => Object.values(sessionStorage))).not.toContain('Delete this draft')
      return
    }

    if (scenario === 'legacy-session-error') {
      const entry = `${origin}/installations/${installation.slug}/chats`
      const destination = `${hostedOrigin}/chats`
      const legacyUrl = `${entry}?draft=example`
      const requests: Request[] = []
      let sessionFailures = 0
      page.on('request', request => requests.push(request))
      await page.route(legacyUrl, route => route.continue({ url: entry }), { times: 1 })
      await page.route(`${hostedOrigin}/api/account/session`, (route) => {
        if (route.request().frame() === page.mainFrame() && sessionFailures === 0) {
          sessionFailures++
          return route.fulfill({ status: 503 })
        }

        return route.fallback()
      })

      await page.goto(legacyUrl)
      await expect(page.getByText('Unable to reach Cairn. Please try again.', { exact: true })).toBeVisible()
      await expect(page).toHaveURL(destination)
      await expect(composer).toHaveCount(0)
      expect(requests.some(request => new URL(request.url()).pathname === '/browser/drafts')).toBe(true)
      expect(sessionFailures).toBe(1)
      await page.reload()
      await expect(page).toHaveURL(destination)
      await expect(composer).toHaveValue('example')
      for (const request of requests) {
        if (request.url() !== legacyUrl)
          expect(request.url()).not.toContain('example')
        expect(await request.headerValue('referer') ?? '').not.toContain('example')
      }

      expect(await page.evaluate(() => document.referrer)).not.toContain('example')
      return
    }

    if (scenario === 'legacy-redirect') {
      const entry = `${origin}/installations/${installation.slug}/chats`
      const destination = `${hostedOrigin}/chats`
      const legacyUrl = `${entry}?draft=example`
      const scripts = `${hostedOrigin}/assets/**`
      await page.route(legacyUrl, route => route.continue({ url: entry }), { times: 1 })
      await page.route(scripts, (route) => {
        const request = route.request()
        // The small handoff frame can save the draft even when the workspace
        // document cannot load its entry script.
        return request.resourceType() === 'script' && request.frame() === page.mainFrame()
          ? route.abort()
          : route.continue()
      })
      await page.goto(legacyUrl)
      await expect(page).toHaveURL(url => url.origin === hostedOrigin && url.pathname === '/chats')
      expect(page.url()).not.toContain('example')
      expect(new URL(page.url()).searchParams.get('cairn_draft_transfer')).toMatch(/^[a-f0-9-]{36}$/)
      await expect(composer).toHaveCount(0)
      await page.unroute(scripts)
      await page.reload()
      await expect(page).toHaveURL(destination)
      await expect(composer).toHaveValue('example')
      const cleanTab = await page.context().newPage()
      try {
        await expectLegacyDraftSurvivesRedirect(cleanTab, entry, destination)
      }
      finally {
        await cleanTab.close()
      }

      return
    }

    if (scenario === 'concurrent-oauth') {
      await signOutFromMenu(page)
      await expect(page).toHaveURL(`${origin}/`)
      holdOAuth = true
      const second = await page.context().newPage()
      try {
        const tabs = [page, second]
        const drafts = ['private-draft-of-tab-A', 'private-draft-of-tab-B']
        const central = `${origin}/installations/${installation.slug}/chats`
        const requests: Request[] = []
        const links = drafts.map(text => `${central}?draft=${text}`)
        for (const [index, tab] of tabs.entries()) {
          tab.on('request', request => requests.push(request))
          const link = links[index]!
          await tab.route(link, route => route.continue({ url: central }), { times: 1 })
          await tab.goto(link)
          await expect(tab).toHaveURL(central)
          await expect(tab.getByLabel('Email address')).toBeVisible()
          await fillSessionStorage(tab)
        }

        for (const tab of tabs) {
          await tab.getByRole('button', { name: 'Continue with Google', exact: true }).click()
          await expect(tab.getByRole('link', { name: 'Authorize fixture sign-in' })).toBeVisible()
        }

        for (const [index, tab] of tabs.entries()) {
          await tab.getByRole('link', { name: 'Authorize fixture sign-in' }).click()
          await expect(tab).toHaveURL(`${hostedOrigin}/chats`)
          await expect(tab.getByLabel('Message', { exact: true })).toHaveValue(drafts[index]!)
          for (const text of drafts)
            expect(await tab.evaluate(() => document.referrer)).not.toContain(text)
        }

        expect(requests.filter(request => new URL(request.url()).pathname === '/test/provider/authorize')).toHaveLength(2)
        for (const request of requests) {
          const url = decodeURIComponent(request.url())
          const referrer = request.headers().referer ?? ''
          for (const text of drafts) {
            if (!links.includes(request.url()))
              expect(url).not.toContain(text)
            expect(referrer).not.toContain(text)
          }
        }
      }
      finally {
        await second.close()
      }

      return
    }

    if (scenario === 'newer-slug-transfer') {
      await enableChatPlan(installationRequest)
      const chat = await installationRequest('/api/chats', 'POST', { agentId: MAIN_AGENT_ID })
      await page.goto(`${origin}/installations/${installation.slug}/settings/account`)
      await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
      await page.evaluate(({ accountId, installationId, chat }) => {
        const generation = localStorage.getItem(`cairn-draft-generation:${accountId}`) ?? '-'
        const scope = `account:${accountId}:${generation}:${installationId}`
        for (const [key, text, plan, timestamp] of [
          [chat.id, 'Older ordinary UUID draft', 'false', '100'],
          [chat.slug, 'Newer slug Plan draft', 'true', '200'],
        ]) {
          sessionStorage.setItem(`cairn-chat-draft:${scope}:${key}`, text)
          sessionStorage.setItem(`cairn-chat-draft:${scope}:${key}:plan`, plan)
          sessionStorage.setItem(`cairn-chat-draft-meta:${scope}:${key}`, timestamp)
        }
      }, { accountId: session.account.id, installationId: installation.id, chat })

      const destination = `${hostedOrigin}/chats/${chat.slug}`
      await page.goto(`${origin}/installations/${installation.id}/chats/${chat.slug}`)
      await expect(page).toHaveURL(destination)
      await expect(composer).toHaveValue('Newer slug Plan draft')
      await expect(planToggle).toHaveAttribute('aria-pressed', 'true')
      await page.reload()
      await expect(composer).toHaveValue('Newer slug Plan draft')
      await expect(planToggle).toHaveAttribute('aria-pressed', 'true')
      return
    }

    if (scenario === 'legacy-sign-in' || scenario === 'legacy-oauth') {
      const destination = `${hostedOrigin}/chats`
      const legacyUrl = `${destination}?draft=example`
      await signOutFromMenu(page)
      await expect(page).toHaveURL(`${origin}/`)
      await page.route(legacyUrl, route => route.continue({ url: destination }), { times: 1 })
      await page.goto(legacyUrl)
      await expect(page).toHaveURL(url => url.origin === origin && url.searchParams.has('return_to'))
      await expect(page.getByLabel('Email address')).toBeVisible()
      const signIn = new URL(page.url())
      expect(signIn.origin).toBe(origin)
      expect(decodeURIComponent(signIn.href)).not.toContain('example')
      const returnUrl = new URL(signIn.searchParams.get('return_to')!)
      expect(returnUrl.href).not.toContain('example')
      expect(returnUrl.searchParams.get('cairn_legacy_draft_handoff')).toMatch(/^[a-f0-9-]{36}$/)
      await signInForDraftJourney()
      await expect(page).toHaveURL(destination)
      await expect(composer).toHaveValue('example')

      await signOutFromMenu(page)
      await expect(page).toHaveURL(`${origin}/`)
      // Reusing the original return link cannot replay the draft after logout.
      await page.goto(signIn.href)
      await signInForDraftJourney()
      await expect(page).toHaveURL(destination)
      await expect(composer).toHaveValue('')
      return
    }

    if (scenario === 'legacy-reload-google' || scenario === 'legacy-reload-email') {
      await signOutFromMenu(page)
      await expect(page).toHaveURL(`${origin}/`)
      const entry = `${origin}/installations/${installation.slug}/chats`
      const legacyUrl = `${entry}?draft=sample`
      await page.route(legacyUrl, route => route.continue({ url: entry }), { times: 1 })
      await page.goto(legacyUrl)
      await expect(page.getByLabel('Email address')).toBeVisible()
      await expect(page).toHaveURL(entry)
      await page.reload()
      await expect(page.getByLabel('Email address')).toBeVisible()
      await expect(page).toHaveURL(entry)
      await signInForDraftJourney()
      await expect(page).toHaveURL(`${hostedOrigin}/chats`)
      await expect(composer).toHaveValue('sample')
      return
    }

    if (scenario === 'account-palette') {
      const accountUrl = `${origin}/installations/${installation.slug}/settings/account`
      const destination = `${hostedOrigin}/chats`
      const phrase = 'A private phrase from central Account'
      const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
      const search = palette.getByRole('combobox', { name: 'Search', exact: true })
      paletteRequests = []

      for (const text of ['', phrase]) {
        await page.goto(accountUrl)
        await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
        await page.keyboard.press('Control+k')
        await expect(search).toBeFocused()
        if (text)
          await search.fill(text)
        const label = text ? `Start a conversation: “${text}”` : 'New conversation'
        await expect(palette.getByRole('option', { selected: true })).toContainText(label)

        const arrival = page.waitForRequest(request => request.isNavigationRequest() && request.frame() === page.mainFrame()
          && new URL(request.url()).origin === hostedOrigin && new URL(request.url()).pathname === '/chats')
        await search.press('Enter')
        const url = new URL((await arrival).url())
        expect(url.searchParams.get('cairn_workspace_keyboard')).toBe('destination')
        if (text)
          expect(url.searchParams.get('cairn_draft_transfer')).toMatch(/^[a-f0-9-]{36}$/)
        await expect(page).toHaveURL(destination)
        await expect(composer).toHaveValue(text)
        await expect(composer).toBeFocused()
        const referrer = await page.evaluate(() => document.referrer)
        expect(decodeURIComponent(referrer).replaceAll('+', ' ')).not.toContain(phrase)

        if (!text)
          await composer.fill('Draft already saved in the installation')
      }

      expect(paletteRequests.some(({ url }) => new URL(url, hostedOrigin).pathname === '/browser/drafts')).toBe(true)
      for (const { url, referrer } of paletteRequests) {
        expect(decodeURIComponent(url).replaceAll('+', ' ')).not.toContain(phrase)
        expect(decodeURIComponent(referrer).replaceAll('+', ' ')).not.toContain(phrase)
      }

      return
    }

    if (scenario === 'legacy-session-redirect' || scenario === 'legacy-session-quota') {
      await enableChatPlan(installationRequest)
      if (scenario === 'legacy-session-quota')
        await fillSessionStorage(page)

      const accountUrl = `${origin}/installations/${installation.slug}/settings/account`
      const profile = page.getByRole('heading', { name: 'Profile', exact: true })
      const key = `cairn-chat-draft:${installation.id}:new:${MAIN_AGENT_ID}:`
      const text = 'Plan saved on central Beacon before the upgrade'
      await page.goto(accountUrl)
      await expect(profile).toBeVisible()
      await page.evaluate(({ key, text }) => {
        sessionStorage.setItem(key, text)
        sessionStorage.setItem(`${key}:plan`, 'true')
      }, { key, text })

      await page.goto(`${origin}/installations/${installation.id}/chats`)
      await expect(page).toHaveURL(`${hostedOrigin}/chats`)
      await expect(composer).toHaveValue(text)
      await expect(page.getByRole('button', { name: 'Plan first', exact: true })).toHaveAttribute('aria-pressed', 'true')

      if (scenario === 'legacy-session-quota') {
        expect(await page.evaluate(text => ({
          session: Object.values(sessionStorage).includes(text),
          fallback: Object.keys(localStorage).some(key => key.startsWith('cairn-working-drafts:') && localStorage.getItem(key)?.includes(text)),
          mailbox: Object.keys(localStorage).some(key => key.startsWith('cairn-draft-transfer:')),
        }), text)).toEqual({ session: false, fallback: true, mailbox: false })
        await page.evaluate(() => sessionStorage.removeItem('test-quota-padding'))
        await page.reload()
        await expect(composer).toHaveValue(text)
        await expect(page.getByRole('button', { name: 'Plan first', exact: true })).toHaveAttribute('aria-pressed', 'true')
      }

      await page.goto(accountUrl)
      await expect(profile).toBeVisible()
      expect(await page.evaluate(key => [sessionStorage.getItem(key), sessionStorage.getItem(`${key}:plan`)], key)).toEqual([null, null])
      return
    }

    const accountDraftBackups = (tab = page) => tab.evaluate(() => Object.keys(localStorage).filter(key => key.startsWith('cairn-account-drafts:')))
    const opaqueDraftId = 'cairn_account_drafts'

    async function openAccountWithDraft(text: string, workspace: string, tab = page) {
      const navigation = tab.waitForRequest((request) => {
        const url = new URL(request.url())
        return request.isNavigationRequest() && url.origin === origin && url.pathname.endsWith('/settings/account')
      })
      const sidebar = tab.getByRole('complementary', { name: 'Sidebar' })
      await sidebar.getByRole('button', { name: /^Account(?::|$)/ }).click()
      await tab.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
      const request = await navigation
      await expect(tab.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
      const accountUrl = new URL(request.url())
      expect(accountUrl.searchParams.get('workspace_return')).toBe(workspace)
      const id = accountUrl.searchParams.get(opaqueDraftId)
      expect(id).toBeTruthy()
      for (const value of [...accountUrl.searchParams.values(), request.url(), await request.headerValue('referer'), await tab.evaluate(() => document.referrer)]) {
        const decoded = decodeURIComponent(value ?? '').replaceAll('+', ' ')
        if (text)
          expect(decoded).not.toContain(text)
        expect(decoded).not.toContain('draft=')
      }

      if (text)
        expect(await tab.evaluate(() => window.name)).not.toContain(text)
      expect(await accountDraftBackups(tab)).toEqual([])
      return id
    }

    async function followDraftReturnLink(text: string, id: string | null) {
      const navigation = page.waitForRequest((request) => {
        const url = new URL(request.url())
        return request.isNavigationRequest() && url.origin === hostedOrigin && url.searchParams.get(opaqueDraftId) === id
      })
      await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
      const request = await navigation
      await expect(page).toHaveURL(url => url.origin === hostedOrigin && !url.searchParams.has(opaqueDraftId))
      if (text) {
        for (const value of [request.url(), await request.headerValue('referer'), await page.evaluate(() => document.referrer)])
          expect(decodeURIComponent(value ?? '').replaceAll('+', ' ')).not.toContain(text)
      }
    }

    if (scenario === 'account-shortcuts') {
      const workspace = `${hostedOrigin}/chats`
      const text = 'Continue this draft after leaving Account with a shortcut'
      await page.goto(workspace)
      await expect(composer).toBeEditable()
      await fillSessionStorage(page)
      await composer.fill(text)
      expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(false)

      const destinations = [
        ['r', '/rules', page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })],
        ['f', '/', page.locator('.fil [data-responsive-nav="fil-filter"]:visible')],
        ['u', '/runs', page.getByRole('heading', { name: 'Run history', exact: true, level: 1 })],
      ] as const
      for (const [key, path, focus] of destinations) {
        const draftId = await openAccountWithDraft(text, workspace)
        const arrival = page.waitForRequest(request => request.isNavigationRequest() && request.url().startsWith(`${hostedOrigin}${path}?`))
        await page.keyboard.press('g')
        await page.keyboard.press(key)
        const url = new URL((await arrival).url())
        expect(url.searchParams.get(opaqueDraftId)).toBe(draftId)
        expect(url.searchParams.get('cairn_workspace_keyboard')).toBe('destination')
        await expect(page).toHaveURL(`${hostedOrigin}${path}`)
        await expect(focus).toBeFocused()

        await page.getByRole('complementary', { name: 'Sidebar' }).getByRole('link', { name: 'New conversation', exact: true }).click()
        await expect(composer).toHaveValue(text)
      }

      const settingsDestinations = [
        ['Integrations', '/connections', page.getByRole('navigation', { name: 'Integrations' }).getByRole('link', { name: 'Connections', exact: true })],
        ['Sensitive zone', '/settings/sensitive', page.getByRole('heading', { name: 'Sensitive zone', exact: true, level: 2 })],
      ] as const
      for (const [label, path, focus] of settingsDestinations) {
        const draftId = await openAccountWithDraft(text, workspace)
        const link = page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: label, exact: true })
        await link.focus()
        const arrival = page.waitForRequest(request => request.isNavigationRequest() && request.url().startsWith(`${hostedOrigin}${path}?`))
        await page.keyboard.press('Enter')
        const url = new URL((await arrival).url())
        expect(url.searchParams.get(opaqueDraftId)).toBe(draftId)
        expect(url.searchParams.get('cairn_workspace_keyboard')).toBe('destination')
        await expect(page).toHaveURL(`${hostedOrigin}${path}`)
        await expect(focus).toBeFocused()

        await page.getByRole('complementary', { name: 'Sidebar' }).getByRole('link', { name: 'Back to Cairn', exact: true }).click()
        await expect(composer).toHaveValue(text)
      }

      return
    }

    if (scenario === 'isolated-send' || scenario === 'edited-send') {
      const chat = await page.evaluate(async ({ id, headers }) => (await fetch(`/api/installations/${id}/api/chats`, {
        method: 'POST',
        headers: { ...headers, 'Content-Type': 'application/json' },
        body: '{}',
      })).json(), { id: installation.id, headers: csrf })
      const path = `/chats/${chat.slug}`
      const chatUrl = `${hostedOrigin}${path}`
      if (scenario === 'edited-send') {
        await expectEditedAccountDraftSurvivesSend(page, chatUrl)
        return
      }

      const otherTab = await page.context().newPage()
      try {
        await page.goto(chatUrl)
        await composer.fill('Draft in the sending tab')
        await otherTab.goto(chatUrl)
        const privateDraft = 'Different draft in the Account tab'
        await otherTab.getByLabel('Message', { exact: true }).fill(privateDraft)
        await openAccountWithDraft(privateDraft, chatUrl, otherTab)
        await page.getByRole('button', { name: 'Send', exact: true }).click()
        await expect(composer).toHaveValue('')

        const restored = await openAccountReturnInNewTab(otherTab)
        try {
          await expect(restored).toHaveURL(chatUrl)
          await expect(restored.getByLabel('Message', { exact: true })).toHaveValue(privateDraft)
        }
        finally {
          await restored.close()
        }
      }
      finally {
        await otherTab.close()
      }

      return
    }

    if (scenario === 'concurrent-drafts') {
      const workspace = `${hostedOrigin}/chats`
      const text = 'Keep the first unfinished draft'
      await page.goto(workspace)
      await expect(composer).toBeVisible()
      await fillSessionStorage(page)
      await composer.fill(text)
      expect(await page.evaluate(draft => Object.values(sessionStorage).includes(draft), text)).toBe(false)
      const firstId = await openAccountWithDraft(text, workspace)

      for (let index = 1; index <= 10; index++) {
        const tab = await page.context().newPage()
        try {
          const otherText = `Unfinished draft from tab ${index}`
          const otherComposer = tab.getByLabel('Message', { exact: true })
          await tab.goto(workspace)
          await expect(otherComposer).toBeVisible()
          await fillSessionStorage(tab)
          await otherComposer.fill(otherText)
          await openAccountWithDraft(otherText, workspace, tab)
        }
        finally {
          await tab.close()
        }
      }

      await followDraftReturnLink(text, firstId)
      await expect(composer).toHaveValue(text)
      expect(await accountDraftBackups()).toHaveLength(11)
      return
    }

    if (scenario !== 'account-access' && scenario !== 'account-reauth') {
      const workspace = `${hostedOrigin}/chats`
      await enableChatPlan(installationRequest)
      if (scenario === 'provisional-session' || scenario === 'provisional-quota') {
        const agent = fixture.seed.agent({ name: 'Research agent' })
        const email = 'subdomain-draft-member@example.test'
        const apiRoot = `/api/installations/${installation.id}`
        const ownerWrite = (path: string, method: 'POST' | 'PUT', body: Record<string, string>) => page.evaluate(async ({
          url,
          method,
          body,
          csrf,
        }) => {
          const response = await fetch(url, {
            method,
            headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf },
            body: JSON.stringify(body),
          })
          return response.ok
        }, {
          url: `${apiRoot}${path}`,
          method,
          body,
          csrf: session.csrf,
        })
        expect(await ownerWrite('/sharing/invitations', 'POST', { email })).toBe(true)
        const member = await browser.newContext({
          viewport: { width: 1440, height: 900 },
          serviceWorkers: 'block',
          ...(browserName === 'webkit' ? { proxy: { server: `http://127.0.0.1:${frontPort}` } } : {}),
        })
        try {
          const tab = await member.newPage()
          await tab.goto(origin)
          await tab.getByLabel('Email address', { exact: true }).fill(email)
          const previousMessages = fixture.messages.length
          await tab.getByRole('button', { name: 'Send code', exact: true }).click()
          await expect.poll(() => fixture.messages.length).toBeGreaterThan(previousMessages)
          await tab.getByLabel('Email code', { exact: true }).fill(fixture.messages.at(-1)!.match(/\b\d{8}\b/)![0])
          await tab.getByRole('button', { name: 'Sign in', exact: true }).click()
          await tab.getByRole('button', { name: 'Accept invitation', exact: true }).click()
          await expect(tab).toHaveURL(url => url.origin === hostedOrigin)
          const memberSession = await tab.evaluate(() => fetch('/api/account/session').then(response => response.json()))
          const accountId = memberSession.account.id
          expect(await ownerWrite(`/api/agents/${agent.id}/accounts/${accountId}`, 'PUT', { agentId: agent.id, accountId })).toBe(true)
          const usable = await tab.evaluate(path => fetch(path).then(response => response.json()), `${apiRoot}/api/usable-agents`)
          expect(usable).toEqual({ agentIds: [agent.id] })
          await expectProvisionalDraftSurvivesAccount(tab, workspace, installation.id, agent.name, scenario === 'provisional-quota')
        }
        finally {
          await member.close()
        }

        return
      }

      await page.goto(workspace)
      if (scenario === 'cleared-draft') {
        await expectClearedDraftStaysCleared(page, workspace)
        return
      }

      await expect(planToggle).toBeEnabled()
      if (scenario !== 'second-tab-session')
        await fillSessionStorage(page)

      if (scenario === 'second-tab-session' || scenario === 'second-tab-quota') {
        const quota = scenario === 'second-tab-quota'
        const text = 'Plan a rehearsal in the original tab'
        await composer.fill(text)
        await planToggle.click()
        await expect(planToggle).toHaveAttribute('aria-pressed', 'true')
        expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(!quota)
        const id = await openAccountWithDraft(text, workspace)

        const tab = await openAccountReturnInNewTab(page)
        try {
          const secondComposer = tab.getByRole('textbox', { name: 'Message', exact: true })
          const secondPlan = tab.getByRole('button', { name: 'Plan first', exact: true })
          await expect(secondComposer).toHaveValue(text)
          await expect(secondPlan).toHaveAttribute('aria-pressed', 'true')
          if (quota) {
            // WebKit can load a middle-clicked tab before context init scripts
            // are installed. Force quota on a fresh navigation in the same tab.
            const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
            const returnUrl = new URL((await back.getAttribute('href'))!, page.url())
            await tab.addInitScript(() => {
              const set = Storage.prototype.setItem
              Storage.prototype.setItem = function (key, value) {
                if (this === sessionStorage)
                  throw new DOMException('Storage full', 'QuotaExceededError')
                return set.call(this, key, value)
              }
            })
            await tab.evaluate(() => sessionStorage.clear())
            await tab.goto(returnUrl.href)
            await expect(secondComposer).toHaveValue(text)
            await expect(secondPlan).toHaveAttribute('aria-pressed', 'true')
            expect(await tab.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(false)
            await secondComposer.fill('Second tab edited its own draft')
            await secondPlan.click()
            await tab.reload()
            await expect(secondComposer).toHaveValue('Second tab edited its own draft')
            await expect(secondPlan).toHaveAttribute('aria-pressed', 'false')
          }
          else {
            expect(await tab.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(true)
          }
        }
        finally {
          await tab.close()
        }

        await followDraftReturnLink(text, id)
        await expect(composer).toHaveValue(text)
        await expect(planToggle).toHaveAttribute('aria-pressed', 'true')
        return
      }

      await expect(composer).toHaveValue('')
      await planToggle.click()
      await expect(planToggle).toHaveAttribute('aria-pressed', 'true')
      const planOnlyId = await openAccountWithDraft('', workspace)
      await followDraftReturnLink('', planOnlyId)
      await expect(composer).toHaveValue('')
      await expect(planToggle).toHaveAttribute('aria-pressed', 'true')

      const text = 'Plan the rehearsal at the harbor'
      await composer.fill(text)
      const draftId = await openAccountWithDraft(text, workspace)
      await followDraftReturnLink(text, draftId)
      await expect(composer).toHaveValue(text)
      await expect(planToggle).toHaveAttribute('aria-pressed', 'true')

      await composer.fill('')
      await page.reload()
      await expect(composer).toHaveValue('')
      await expect(planToggle).toHaveAttribute('aria-pressed', 'true')
      expect((await accountDraftBackups()).some(key => key.endsWith(`:${draftId}`))).toBe(true)

      await planToggle.click()
      await page.evaluate(() => sessionStorage.removeItem('test-quota-padding'))
      return
    }

    const desktopViewport = page.viewportSize()!
    const chat = await page.evaluate(async ({ id, headers }) => (await fetch(`/api/installations/${id}/api/chats`, { method: 'POST', headers: { ...headers, 'Content-Type': 'application/json' }, body: '{}' })).json(), { id: installation.id, headers: csrf })
    if (scenario === 'account-reauth') {
      const conversationReturnUrl = `${hostedOrigin}/chats/${chat.slug}?source=account#reply`
      await page.goto(conversationReturnUrl)
      await page.getByLabel('Message', { exact: true }).fill('Keep this draft across origins')
      await page.getByRole('button', { name: /^(Send|Queue)$/, exact: true }).click()
      await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()

      if (browserName !== 'webkit') {
        await page.goto(`${hostedOrigin}/settings`)
        await expect(page.getByRole('button', { name: 'Add passkey', exact: true })).toHaveCount(0)
        await expect(page.getByRole('button', { name: 'Send confirmation code', exact: true })).toHaveCount(0)
        await page.getByRole('button', { name: 'Open account settings', exact: true }).click()
        await expect(page).toHaveURL(new RegExp(`^${origin}/installations/${installation.slug}/settings/account\\?return_to=`))
        const cdp = await page.context().newCDPSession(page)
        await cdp.send('WebAuthn.enable')
        await cdp.send('WebAuthn.addVirtualAuthenticator', {
          options: {
            protocol: 'ctap2',
            transport: 'internal',
            hasResidentKey: true,
            hasUserVerification: true,
            isUserVerified: true,
            automaticPresenceSimulation: true,
          },
        })
        await page.getByRole('button', { name: 'Add passkey', exact: true }).click()
        await expect(page.getByText('My passkey', { exact: true })).toBeVisible()
        await page.getByRole('button', { name: 'Add Google', exact: true }).click()
        await expect(page.getByRole('button', { name: 'Remove Google subdomain-owner@example.test', exact: true })).toBeVisible()
        await page.getByRole('button', { name: 'Back to installation', exact: true }).click()
        await expect(page).toHaveURL(conversationReturnUrl)
        await page.goto(`${hostedOrigin}/chats/${chat.slug}`)
        await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
      }

      // Opening Settings then Account from a conversation preserves the conversation as Back to Cairn across origins.
      await page.getByRole('link', { name: 'Settings', exact: true }).click()
      await expect(page.getByRole('button', { name: 'Open account settings', exact: true })).toBeVisible()
      await page.getByRole('button', { name: 'Open account settings', exact: true }).click()
      await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
      expect(new URL(page.url()).origin).toBe(origin)
      await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/chats/${chat.slug}`)
      await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
      // Account settings also open directly from the account menu on the canonical origin,
      // and moving from there to an installation Settings section preserves Back to Cairn.
      await page.getByRole('button', { name: /^Account: subdomain-owner@example\.test$/ }).press('Enter')
      await expect(page.getByRole('menuitem', { name: 'Account settings', exact: true })).toBeFocused()
      await page.keyboard.press('Enter')
      await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
      await expect(page.getByRole('heading', { name: 'Account', exact: true })).toBeFocused()
      await expect(page).toHaveURL(url => !url.searchParams.has('cairn_account_focus'))
      expect(new URL(page.url()).origin).toBe(origin)
      await page.addInitScript((workspaceOrigin) => {
        if (location.origin !== workspaceOrigin || !['/agents', '/projects'].includes(location.pathname))
          return
        const prefix = 'cairn-workspace-return:'
        for (const key of Object.keys(sessionStorage).filter(key => key.startsWith(prefix)))
          sessionStorage.removeItem(key)
        const set = Storage.prototype.setItem
        Storage.prototype.setItem = function (key, value) {
          if (this === sessionStorage && key.startsWith(prefix))
            throw new DOMException('Storage full', 'QuotaExceededError')
          return set.call(this, key, value)
        }
      }, hostedOrigin)
      await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Agents', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/agents`)
      await expect(page.getByRole('heading', { name: 'Agents', exact: true, level: 1 })).toBeVisible()
      await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Agents', exact: true }).click()
      await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Projects', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/projects`)
      await page.goBack()
      await expect(page).toHaveURL(`${hostedOrigin}/agents`)
      await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Projects', exact: true }).click()
      // Reloading after moving through Settings preserves the cross-origin return when session storage is full.
      await page.reload()
      await expect(page.getByRole('heading', { name: 'Projects', exact: true, level: 1 })).toBeVisible()
      await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/chats/${chat.slug}`)
      await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()

      const accountBookmark = `${origin}/installations/${installation.slug}/settings/account`
      if (browserName === 'webkit') {
        for (const layout of ['desktop', 'phone'] as const) {
          await test.step(`keyboard return from a bookmarked Account page on ${layout}`, async () => {
            await page.setViewportSize(layout === 'phone' ? { width: 390, height: 844 } : desktopViewport)
            await page.goto(accountBookmark)
            await expect(page).toHaveURL(accountBookmark)
            const back = layout === 'phone'
              ? page.getByRole('button', { name: 'Back to installation', exact: true })
              : page.getByRole('link', { name: 'Back to Cairn', exact: true })
            await back.press('Enter')
            await expect(page).toHaveURL(`${hostedOrigin}/`)
            const heading = layout === 'phone' ? 'Fil' : 'Pick up where your agents are.'
            await expect(page.getByRole('heading', { name: heading, exact: true, level: 1 })).toBeFocused()
            const arrived = await page.evaluate(() => performance.getEntriesByType('navigation')[0]!.name)
            expect(new URL(arrived).searchParams.get('cairn_workspace_keyboard')).toBe('1')
          })
        }

        return
      }

      executeBeaconSql(isolated, 'UPDATE web_sessions SET last_proof_at=clock_timestamp() - interval \'1 hour\'')
      await page.getByRole('link', { name: 'Settings', exact: true }).click()
      await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Sensitive zone', exact: true }).click()
      await page.getByRole('button', { name: 'Revoke and forget installation', exact: true }).click()
      await page.getByRole('button', { name: 'Confirm identity', exact: true }).click()
      await expect(page.getByRole('dialog', { name: 'Confirm identity', exact: true })).toBeVisible()
      expect(new URL(page.url()).origin).toBe(origin)
      await page.getByRole('button', { name: 'Confirm with a passkey', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/settings/sensitive`)
      await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/chats/${chat.slug}`)
      await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
      await signOutFromMenu(page)
      await expect(page).toHaveURL(`${origin}/`)
      await page.goto(`${hostedOrigin}/beacon.html`)
      await expect(page.getByLabel('Email address')).toBeVisible()
      expect(new URL(page.url()).origin).toBe(origin)
      await page.goto(`${hostedOrigin}/chats/${chat.slug}`)
      await expect(page.getByLabel('Email address')).toBeVisible()
      expect(new URL(page.url()).origin).toBe(origin)
      await page.getByRole('button', { name: 'Sign in with a passkey', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/chats/${chat.slug}`)
      await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
      await signOutFromMenu(page)
      await expect(page).toHaveURL(`${origin}/`)
      const oauthDeepLink = `${hostedOrigin}/chats/${chat.slug}?source=oauth#reply`
      await page.goto(oauthDeepLink)
      await expect(page.getByLabel('Email address')).toBeVisible()
      await page.getByRole('button', { name: 'Continue with Google', exact: true }).click()
      await expect(page).toHaveURL(oauthDeepLink)
      await expect(page.getByLabel('Message', { exact: true })).toHaveValue('')

      // Establish a fresh proof on the canonical origin before changing access.
      await page.goto(`${hostedOrigin}/settings/sensitive`)
      await page.getByRole('button', { name: 'Revoke and forget installation', exact: true }).click()
      await page.getByRole('button', { name: 'Confirm identity', exact: true }).click()
      await page.getByRole('button', { name: 'Confirm with a passkey', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/settings/sensitive`)
      await page.goto(`${origin}/installations/${installation.slug}/settings/account`)
      const extra = await page.evaluate(async (protocol) => {
        const session = await (await fetch('/api/account/session')).json()
        const headers = { 'X-CSRF-Token': session.csrf, 'Content-Type': 'application/json' }
        const claimed: string[] = []
        for (const name of ['Detached installation', 'Shared installation']) {
          const code = await (await fetch('/api/installations/claim-code', { method: 'POST', headers, body: '{}' })).json()
          const identity = await (await fetch('/api/relay/claim', { method: 'POST', headers, body: JSON.stringify({ code: code.code, name, protocol }) })).json()
          claimed.push(identity.installationId)
        }

        const listed = await (await fetch('/api/account/session')).json()
        return listed.installations.filter((item: { id: string }) => claimed.includes(item.id))
      }, relayProtocolVersion)
      const detached = extra.find((item: { name: string }) => item.name === 'Detached installation')
      const shared = extra.find((item: { name: string }) => item.name === 'Shared installation')
      const secondOwner = crypto.randomUUID()
      executeBeaconSql(isolated, `INSERT INTO cairn_accounts (id,email) VALUES ('${secondOwner}','second-owner@example.test'); UPDATE installations SET owner_id='${secondOwner}' WHERE id='${shared.id}'; INSERT INTO installation_members (installation_id,account_id) VALUES ('${shared.id}','${session.account.id}')`)
      const detachedOrigin = origin.replace('cairn.localhost', `${detached.slug}.cairn.localhost`)
      const sharedOrigin = origin.replace('cairn.localhost', `${shared.slug}.cairn.localhost`)
      await page.goto(`${sharedOrigin}/settings/sensitive`)
      await page.getByRole('button', { name: 'Leave installation', exact: true }).click()
      await page.getByRole('button', { name: 'Confirm leaving', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/`)
      await page.goto(`${detachedOrigin}/settings/sensitive`)
      await page.getByRole('button', { name: 'Detach installation', exact: true }).click()
      await page.getByRole('button', { name: 'Confirm detachment', exact: true }).click()
      await expect(page).toHaveURL(`${hostedOrigin}/`)

      for (const layout of ['desktop', 'phone'] as const) {
        await test.step(`keyboard return from a bookmarked Account page on ${layout}`, async () => {
          await page.setViewportSize(layout === 'phone' ? { width: 390, height: 844 } : desktopViewport)
          await page.goto(accountBookmark)
          await expect(page).toHaveURL(accountBookmark)
          const back = layout === 'phone'
            ? page.getByRole('button', { name: 'Back to installation', exact: true })
            : page.getByRole('link', { name: 'Back to Cairn', exact: true })
          await back.press('Enter')
          await expect(page).toHaveURL(`${hostedOrigin}/`)
          const heading = layout === 'phone' ? 'Fil' : 'Pick up where your agents are.'
          await expect(page.getByRole('heading', { name: heading, exact: true, level: 1 })).toBeFocused()
          const arrived = await page.evaluate(() => performance.getEntriesByType('navigation')[0]!.name)
          expect(new URL(arrived).searchParams.get('cairn_workspace_keyboard')).toBe('1')
        })
      }

      await page.setViewportSize(desktopViewport)

      await page.goto(`${hostedOrigin}/settings/sensitive`)
      await page.getByRole('button', { name: 'Revoke and forget installation', exact: true }).click()
      await page.getByRole('button', { name: 'Confirm revocation', exact: true }).click()
      await expect(page).toHaveURL(`${origin}/`)
      await expect(page.getByRole('heading', { name: 'No installations yet', exact: true })).toBeVisible()
      const afterAccessChanges = await page.evaluate(async () => (await fetch('/api/account/session')).json())
      expect(afterAccessChanges.installations).toEqual([])
      return
    }

    const legacy = `${origin}/installations/${installation.id}/chats/${chat.id}?bookmark=yes#reply`
    await page.goto(origin)
    await expect(page).toHaveURL(`${hostedOrigin}/`)
    const accountUrl = `${origin}/installations/${installation.slug}/settings/account`
    await page.goto(accountUrl)
    await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
    await page.keyboard.press('Control+k')
    await expect(page.getByRole('combobox', { name: 'Search', exact: true })).toBeFocused()
    await page.keyboard.press('Enter')
    await expect(page).toHaveURL(`${hostedOrigin}/chats`)
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeFocused()
    await page.goto(accountUrl)
    await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
    await page.evaluate(({ accountId, id, chatId }) => sessionStorage.setItem(`cairn-chat-draft:account:${accountId}:-:${id}:${chatId}`, 'Keep this draft across origins'), { accountId: session.account.id, id: installation.id, chatId: chat.id })
    await page.goto(legacy)
    await expect(page).toHaveURL(`${hostedOrigin}/chats/${chat.id}?bookmark=yes#reply`)
    await expect(page.getByLabel('Message', { exact: true })).toHaveValue('Keep this draft across origins')
    await page.reload()
    await expect(page.getByLabel('Message', { exact: true })).toHaveValue('Keep this draft across origins')
    await page.getByRole('button', { name: /^(Send|Queue)$/, exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
    await page.goto(legacy)
    await expect(page).toHaveURL(`${hostedOrigin}/chats/${chat.id}?bookmark=yes#reply`)
    await expect(page.getByLabel('Message', { exact: true })).toHaveValue('')

    const cookie = (await page.context().cookies(origin)).find(cookie => cookie.name === 'cairn_session')!
    expect(cookie.domain).toBe('.cairn.localhost')
    expect(cookie.httpOnly).toBe(true)

    // Private assets and a live stream keep using the installation's internal UUID.
    const attachmentId = crypto.randomUUID()
    const attachmentPath = `/api/installations/${installation.id}/api/chats/${chat.slug}/attachments/${attachmentId}`
    const attachment = await page.evaluate(async ({ path, headers }) => {
      const uploaded = await fetch(`${path}?name=notes.txt`, {
        method: 'PUT',
        headers: { ...headers, 'Content-Type': 'application/octet-stream' },
        body: 'A private attachment',
      })
      return { uploaded: uploaded.ok, downloaded: await (await fetch(path)).text() }
    }, { path: attachmentPath, headers: csrf })
    expect(attachment.uploaded).toBe(true)
    expect(attachment.downloaded).toBe('A private attachment')
    const pendingMailboxes = await page.evaluate(() => Object.keys(localStorage).filter(key => key.startsWith('cairn-draft-transfer:')))
    expect(pendingMailboxes).toEqual([])

    // A direct navigation starts a new document and must restore the return path from tab storage.
    const conversationUrl = `${hostedOrigin}/chats/${chat.slug}`
    await page.goto(conversationUrl)
    await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
    // The target origin preserves newer drafts, including the empty draft left by Send.
    await page.evaluate(({ accountId, id, chatId }) => {
      const key = `cairn-chat-draft:account:${accountId}:-:${id}:${chatId}`
      sessionStorage.removeItem(key)
      sessionStorage.removeItem(`${key}:plan`)
    }, { accountId: session.account.id, id: installation.id, chatId: chat.id })
    await page.goto(`${hostedOrigin}/settings/account`)
    await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
    const redirectedAccountUrl = new URL(page.url())
    expect(redirectedAccountUrl.origin).toBe(origin)
    expect(redirectedAccountUrl.searchParams.get('workspace_return')).toBe(conversationUrl)
    const accountDraft = 'Keep this draft when returning from Account settings'
    await page.evaluate(({
      accountId,
      id,
      chatId,
      draft,
    }) => sessionStorage.setItem(`cairn-chat-draft:account:${accountId}:-:${id}:${chatId}`, draft), {
      accountId: session.account.id,
      id: installation.id,
      chatId: chat.id,
      draft: accountDraft,
    })
    await page.getByRole('link', { name: 'Back to Cairn', exact: true }).press('Enter')
    await expect(page).toHaveURL(conversationUrl)
    await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
    const openRow = page.getByRole('complementary', { name: 'Sidebar' })
      .getByRole('button', { name: 'Open “Keep this draft across origins”', exact: true })
    await expect(openRow).toHaveAttribute('aria-current', 'page')
    await expect(openRow).toBeFocused()
    await expect(composer).toHaveValue(accountDraft)
    await composer.fill('')

    await page.goto(`${hostedOrigin}/`)
    await page.getByRole('button', { name: 'Search workspace', exact: true }).click()
    const palette = page.getByRole('dialog', { name: 'Search and commands', exact: true })
    const unsent = 'Pineapples report to the midnight observatory'
    await palette.getByRole('combobox', { name: 'Search', exact: true }).fill(unsent)
    await palette.getByRole('option', { name: /^Start a conversation:/ }).click()
    await expect(composer).toHaveValue(unsent)

    await page.getByRole('link', { name: 'Settings', exact: true }).press('Enter')
    const beaconNavigation = page.waitForRequest((request) => {
      const url = new URL(request.url())
      return request.isNavigationRequest() && url.origin === origin && url.pathname.endsWith('/settings/account')
    })
    await page.getByRole('button', { name: 'Open account settings', exact: true }).press('Enter')
    const requestedAccount = new URL((await beaconNavigation).url())
    expect(requestedAccount.searchParams.get('workspace_return')).toBe(`${hostedOrigin}/chats`)
    for (const value of requestedAccount.searchParams.values()) {
      expect(decodeURIComponent(value).replaceAll('+', ' ')).not.toContain(unsent)
      expect(decodeURIComponent(value)).not.toContain('draft=')
    }

    await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Back to Cairn', exact: true }).press('Enter')
    await expect(page).toHaveURL(`${hostedOrigin}/chats`)
    await expect(composer).toHaveValue(unsent)
    await composer.fill('')

    await page.addInitScript((workspaceOrigin) => {
      if (location.origin === workspaceOrigin && localStorage.getItem('test-long-account-visit') === '1') {
        const now = Date.now
        Date.now = () => now() + 6 * 60 * 1000
      }
    }, hostedOrigin)

    await test.step('browser Back after six minutes and an immediate reload preserve a quota-limited draft', async () => {
      const privateDraft = 'The private rehearsal begins at the harbor'
      const workspace = `${hostedOrigin}/chats`
      await fillSessionStorage(page)
      await page.evaluate(() => document.documentElement.dataset.beforeAccount = 'true')
      await composer.fill(privateDraft)
      expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), privateDraft)).toBe(false)

      await page.evaluate(() => localStorage.setItem('test-long-account-visit', '1'))
      const id = await openAccountWithDraft(privateDraft, workspace)
      await page.goBack()
      await expect(composer).toBeVisible()
      if (await page.locator('html').getAttribute('data-before-account') === 'true')
        await page.reload()
      await expect(page.locator('html')).not.toHaveAttribute('data-before-account', 'true')
      await expect(page).toHaveURL(workspace)
      expect(await page.evaluate(() => Date.now())).toBeGreaterThan(Date.now() + 5 * 60 * 1000)
      await expect(composer).toHaveValue(privateDraft)
      expect((await accountDraftBackups()).some(key => key.endsWith(`:${id}`))).toBe(true)
      expect(await page.evaluate(() => document.referrer)).not.toContain(privateDraft)

      await page.reload()
      await expect(composer).toHaveValue(privateDraft)
      await page.evaluate(() => sessionStorage.removeItem('test-quota-padding'))
      await page.reload()
      await expect(composer).toHaveValue(privateDraft)
      expect((await accountDraftBackups()).some(key => key.endsWith(`:${id}`))).toBe(true)
      await composer.fill('')
      await page.evaluate(() => localStorage.removeItem('test-long-account-visit'))
    })

    await test.step('Back to Cairn after six minutes preserves a quota-limited search draft through reload and edits', async () => {
      await page.evaluate(() => localStorage.setItem('test-full-session-storage', '1'))
      await page.addInitScript((workspaceOrigin) => {
        if (location.origin !== workspaceOrigin || localStorage.getItem('test-full-session-storage') !== '1')
          return
        const set = Storage.prototype.setItem
        Storage.prototype.setItem = function (key, value) {
          if (this === sessionStorage)
            throw new DOMException('Storage full', 'QuotaExceededError')
          return set.call(this, key, value)
        }
      }, hostedOrigin)
      await page.goto(`${hostedOrigin}/`)
      const privateDraft = 'The owls moved the private rehearsal to Thursday'
      await page.getByRole('button', { name: 'Search workspace', exact: true }).click()
      await palette.getByRole('combobox', { name: 'Search', exact: true }).fill(privateDraft)
      await palette.getByRole('option', { name: /^Start a conversation:/ }).click()
      await expect(composer).toHaveValue(privateDraft)
      await expect(page).toHaveURL(`${hostedOrigin}/chats`)

      const workspace = `${hostedOrigin}/chats`
      await page.evaluate(() => localStorage.setItem('test-long-account-visit', '1'))
      const id = await openAccountWithDraft(privateDraft, workspace)
      await followDraftReturnLink(privateDraft, id)
      await expect(page).toHaveURL(workspace)
      expect(await page.evaluate(() => Date.now())).toBeGreaterThan(Date.now() + 5 * 60 * 1000)
      await expect(composer).toHaveValue(privateDraft)
      expect((await accountDraftBackups()).some(key => key.endsWith(`:${id}`))).toBe(true)

      await page.reload()
      await expect(composer).toHaveValue(privateDraft)
      const edited = `${privateDraft} evening`
      await composer.fill(edited)
      await page.reload()
      await expect(composer).toHaveValue(edited)
      await composer.fill('')
      await page.reload()
      await expect(composer).toHaveValue('')
      await page.evaluate(() => localStorage.removeItem('test-long-account-visit'))
    })

    await test.step('Back to Cairn preserves an existing chat draft across an initial session 503', async () => {
      const privateDraft = 'The private rehearsal still needs a pianist'
      await page.goto(conversationUrl)
      await composer.fill(privateDraft)
      const id = await openAccountWithDraft(privateDraft, conversationUrl)
      const sessionUrl = `${hostedOrigin}/api/account/session`
      await page.route(sessionUrl, route => route.request().frame() === page.mainFrame()
        ? route.fulfill({ status: 503 })
        : route.continue())
      await followDraftReturnLink(privateDraft, id)
      await expect(page.getByText('Unable to reach Cairn. Please try again.', { exact: true })).toBeVisible()
      await expect(page).toHaveURL(conversationUrl)
      await expect(composer).toHaveCount(0)
      expect((await accountDraftBackups()).some(key => key.endsWith(`:${id}`))).toBe(true)

      await page.unroute(sessionUrl)
      await page.reload()
      await expect(composer).toHaveValue(privateDraft)
      await page.getByRole('button', { name: /^(Send|Queue)$/, exact: true }).click()
      await expect(composer).toHaveValue('')
      await page.reload()
      await expect(composer).toHaveValue('')
      await page.evaluate(() => localStorage.removeItem('test-full-session-storage'))
    })

    await page.addInitScript((workspaceOrigin) => {
      if (location.origin !== workspaceOrigin || location.pathname !== '/rules')
        return
      const set = Storage.prototype.setItem
      Storage.prototype.setItem = function (key, value) {
        if (this === sessionStorage)
          throw new DOMException('Storage full', 'QuotaExceededError')
        return set.call(this, key, value)
      }
    }, hostedOrigin)
    const rulesUrl = `${hostedOrigin}/rules?source=account#rules`
    await page.goto(rulesUrl)
    const rulesHeading = page.getByRole('heading', { name: 'Rules', exact: true, level: 1 })
    await expect(rulesHeading).toBeVisible()
    await page.getByRole('link', { name: 'Settings', exact: true }).press('Enter')
    await page.getByRole('button', { name: 'Open account settings', exact: true }).press('Enter')
    await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
    expect(new URL(page.url()).origin).toBe(origin)
    await expect(page.getByRole('heading', { name: 'Account', exact: true })).toBeFocused()
    await expect(page).toHaveURL(url => !url.searchParams.has('cairn_account_focus'))
    await page.getByRole('link', { name: 'Back to Cairn', exact: true }).press('Enter')
    await expect(page).toHaveURL(rulesUrl)
    await expect(rulesHeading).toBeFocused()

    await page.setViewportSize({ width: 390, height: 844 })
    const phoneConversationUrl = `${conversationUrl}?source=account#reply`
    await page.goto(phoneConversationUrl)
    await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
    const backToFil = page.getByRole('link', { name: 'Back to the Fil', exact: true })
    await backToFil.focus()
    await page.keyboard.press('g')
    await page.keyboard.press('s')
    const accountSection = page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Account', exact: true })
    await accountSection.press('Enter')
    await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
    expect(new URL(page.url()).origin).toBe(origin)
    await page.addInitScript((workspaceOrigin) => {
      if (location.origin !== workspaceOrigin || !new URLSearchParams(location.search).has('cairn_workspace_keyboard'))
        return
      const open = IDBFactory.prototype.open
      IDBFactory.prototype.open = function (name, version) {
        if (name === 'cairn-history-v3')
          throw new DOMException('History storage unavailable', 'SecurityError')
        return open.call(this, name, version)
      }
    }, hostedOrigin)
    const detailStream = '**/api/chats/*/stream?**'
    let detailRequested = false
    const releaseDetail = Promise.withResolvers()
    await page.route(detailStream, async (route) => {
      detailRequested = true
      await releaseDetail.promise
      await route.continue()
    })
    try {
      await page.getByRole('button', { name: 'Back to installation', exact: true }).press('Enter')
      await expect(page).toHaveURL(phoneConversationUrl)
      await expect.poll(() => detailRequested).toBe(true)
      await expect(page.getByRole('heading', { name: 'New conversation', level: 1, exact: true })).toBeAttached()
      await expect(backToFil).toBeFocused()
      await expect(backToFil).toBeInViewport({ ratio: 1 })
    }
    finally {
      releaseDetail.resolve(undefined)
      await page.unrouteAll({ behavior: 'wait' })
    }

    await expect(page.getByRole('heading', { name: 'Keep this draft across origins', exact: true })).toBeVisible()
    await expect(backToFil).toBeFocused()

    await page.addInitScript(() => {
      if (location.pathname !== '/settings' || innerWidth > 420)
        return
      const set = Storage.prototype.setItem
      Storage.prototype.setItem = function (key, value) {
        if (this === sessionStorage)
          throw new DOMException('Storage full', 'QuotaExceededError')
        return set.call(this, key, value)
      }
    })
    await page.goto(`${hostedOrigin}/settings`)
    const account = page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Account', exact: true })
    await account.press('Enter')
    await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
    await expect(page).toHaveURL(url => url.origin === origin)
    await page.getByRole('button', { name: 'Back to settings', exact: true }).press('Enter')
    await expect(page).toHaveURL(`${hostedOrigin}/settings`)
    await expect(account).toBeFocused()

    await page.setViewportSize(desktopViewport)

    await signOutFromMenu(page)
    await expect(page).toHaveURL(`${origin}/`)
    await page.goto(`${hostedOrigin}/beacon.html`)
    await expect(page.getByLabel('Email address')).toBeVisible()
    await expect(page).toHaveURL(url => url.origin === origin)
  }
  finally {
    await proxyContext?.close()
    await fixture.close()
    for (const socket of upgraded)
      socket.destroy()
    proxy.closeAllConnections()
    await new Promise<void>(resolve => proxy.close(() => resolve()))
    executeBeaconSql(database, `DROP SCHEMA ${schema} CASCADE`)
  }
}
