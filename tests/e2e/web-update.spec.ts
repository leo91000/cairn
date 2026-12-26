import type { Page } from '@playwright/test'
import type { AddressInfo } from 'node:net'
import type { LiveBatch } from '../../packages/contracts/live'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { test as base, expect } from '@playwright/test'
import { build, preview } from 'vite'
import { openSettings } from './navigation'

// Exercise the shipped chunks without starting agents or needing account credentials.
const previousBuildId = '0'.repeat(64)
const chatListPath = '/api/installations/demo/api/chats'
const chatStreamPath = `${chatListPath}/stream`
const emptyChatList: LiveBatch = {
  events: [],
  state: {
    execution: null,
    chat: null,
    chats: [],
    artifacts: [],
  },
  reset: true,
  more: false,
}

const test = base.extend<object, { webUrl: string, previousBuild: string }>({
  // eslint-disable-next-line no-empty-pattern
  previousBuild: [async ({}, use) => {
    const directory = await mkdtemp(path.join(os.tmpdir(), 'cairn-previous-web-'))
    try {
      await build({
        configFile: 'apps/web/vite.config.ts',
        logLevel: 'silent',
        define: { __CAIRN_WEB_BUILD_ID__: JSON.stringify(previousBuildId) },
        build: { outDir: directory },
      })
      await use(directory)
    }
    finally {
      await rm(directory, { recursive: true, force: true })
    }
  }, { scope: 'worker' }],
  // Playwright requires destructuring even with no fixture dependencies.
  // eslint-disable-next-line no-empty-pattern
  webUrl: [async ({}, use) => {
    const server = await preview({
      configFile: 'apps/web/vite.config.ts',
      preview: { host: '127.0.0.1', port: 0 },
      plugins: [{
        name: 'chat-list-fixture',
        configurePreviewServer({ middlewares }) {
          middlewares.use((request, response, next) => {
            const pathname = request.url?.split('?')[0]
            // A final list read can outlive Playwright's routes at teardown.
            if (pathname === chatListPath) {
              response.writeHead(200, { 'Content-Type': 'application/json' })
              response.end('[]')
              return
            }

            if (pathname !== chatStreamPath)
              return next()

            // Keep the stream open until navigation. An immediate EOF schedules
            // a reconnect and a list read that can race the reload in WebKit.
            response.writeHead(200, { 'Content-Type': 'text/event-stream' })
            response.write(`id: 0\nevent: batch\ndata: ${JSON.stringify(emptyChatList)}\n\n`)
          })
        },
      }],
    })
    try {
      await use(`http://127.0.0.1:${(server.httpServer.address() as AddressInfo).port}`)
    }
    finally {
      await server.close()
    }
  }, { scope: 'worker' }],
})

async function account(page: Page, authenticated = true) {
  await page.route('**/api/**', (route) => {
    const pathname = new URL(route.request().url()).pathname
    if (pathname === chatListPath || pathname === chatStreamPath)
      return route.continue()
    const lists: Record<string, unknown> = {
      agents: { agents: [] },
      projects: { projects: [] },
      accounts: { accounts: [] },
      skills: [],
      mcps: { mcps: [] },
      nodes: [],
      plugins: { packages: [], capabilities: [], connections: [] },
      activity: [],
    }
    const output = pathname === '/api/account/session'
      ? {
          authenticated,
          account: { id: 'test-account', email: 'update@example.test' },
          csrf: 'test-csrf',
          installations: [{
            id: 'demo',
            slug: 'demo',
            name: 'Test installation',
            role: 'owner',
            online: false,
            updateRequired: false,
          }],
        }
      : lists[pathname.split('/').at(-1)!] ?? {}
    return route.fulfill({ json: output })
  })
}

test('offers recovery when Connections cannot load after a deployment', async ({ page, webUrl, previousBuild }) => {
  let deployed = false
  // Two actual builds give the old tab stale imports and the reload fresh URLs.
  // Reusing a failed module URL would test a transient outage, not a deployment.
  await page.route(`${webUrl}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname
    if (pathname.startsWith('/api/'))
      return route.fallback()
    if (pathname === '/web-build.json' && !deployed)
      return route.fulfill({ json: { buildId: previousBuildId } })
    if (!route.request().isNavigationRequest() && !pathname.endsWith('.js'))
      return route.fallback()
    const directory = deployed ? 'dist' : previousBuild
    let file = path.join(directory, route.request().isNavigationRequest() ? 'index.html' : pathname)
    try {
      await readFile(file)
    }
    catch {
      file = path.join(directory, 'index.html')
    }

    return route.fulfill({ path: file, headers: { 'cache-control': 'no-store' } })
  })
  await account(page)
  // Phones reach Connections from Settings, wide windows from the Space.
  const [origin, title] = page.viewportSize()!.width <= 640 ? ['settings', 'Settings'] : ['projects', 'Projects']
  await page.goto(`${webUrl}/installations/demo/${origin}`)
  await expect(page.getByRole('heading', { name: title, exact: true, level: 1 })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Reload Cairn' })).toHaveCount(0)
  deployed = true
  const errors: string[] = []
  page.on('pageerror', error => errors.push(error.message))
  await openSettings(page, 'Connections')
  await expect(page.getByRole('alert').filter({ hasText: 'Reload Cairn' })).toContainText('This page couldn’t load.')
  await expect(page).toHaveURL(`${webUrl}/installations/demo/${origin}`)
  await expect(page.getByRole('heading', { name: title, exact: true, level: 1 })).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('web-update.png') })
  await page.getByRole('button', { name: 'Reload Cairn' }).click()
  await expect(page).toHaveURL(`${webUrl}/installations/demo/connections`)
  await expect(page.getByRole('heading', { name: 'Connections', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Reload Cairn' })).toHaveCount(0)
  expect(errors).toEqual([])
})

test('keeps a failed initial route recoverable without a reload loop', async ({ page, webUrl }) => {
  await account(page)
  await page.route('**/assets/Settings-*.js', route => route.abort('failed'))
  const destination = `${webUrl}/installations/demo/settings?view=account#profile`
  let documents = 0
  page.on('request', request => documents += Number(request.isNavigationRequest()))
  await page.goto(destination)
  await expect(page.getByRole('button', { name: 'Reload Cairn' })).toBeVisible()
  expect(documents).toBe(1)
  await page.getByRole('button', { name: 'Reload Cairn' }).click()
  await expect(page.getByRole('button', { name: 'Reload Cairn' })).toBeVisible()
  expect(documents).toBe(2)
  await page.unroute('**/assets/Settings-*.js')
  await page.getByRole('button', { name: 'Reload Cairn' }).click()
  await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 1 })).toBeVisible()
  await expect(page).toHaveURL(destination)
  expect(documents).toBe(3)
})

test('announces a deployed build on focus and waits for the user to reload', async ({ page, webUrl }) => {
  await account(page, false)
  const current = JSON.parse(await readFile('dist/web-build.json', 'utf8'))
  let build = current
  await page.route('**/web-build.json', route => route.fulfill({ json: build }))
  await page.goto(`${webUrl}/?return_to=keep#draft`)
  const email = page.getByRole('textbox', { name: 'Email address', exact: true })
  await email.fill('draft@example.test')
  await expect(page.getByRole('button', { name: 'Reload Cairn' })).toHaveCount(0)
  build = { buildId: current.buildId === 'a'.repeat(64) ? 'b'.repeat(64) : 'a'.repeat(64) }
  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  await expect(page.getByRole('alert')).toContainText('A new version of Cairn is ready.')
  await expect(email).toHaveValue('draft@example.test')
  await expect(page).toHaveURL(`${webUrl}/?return_to=keep#draft`)
  await page.getByRole('button', { name: 'Reload Cairn' }).click()
  await expect(email).toBeEmpty()
  await expect(page).toHaveURL(`${webUrl}/?return_to=keep#draft`)
})
