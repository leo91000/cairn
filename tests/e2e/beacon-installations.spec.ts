import type { ChildProcess } from 'node:child_process'
import { Buffer } from 'node:buffer'
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import {
  mkdir,
  mkdtemp,
  rm,
  writeFile,
} from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { expect, test } from '@playwright/test'
import { fillSessionStorage } from './account-draft-journey'
import { expectHelp } from './help'
import { revokeMcpClient } from './mcp-revocation'
import { NativeFixture } from './native-fixture'
import { openSettings, sidebar } from './navigation'

test('selects installations, remembers the last one and honours deep workspace URLs', async ({ page }) => {
  test.setTimeout(120000)
  const root = await mkdtemp(join(tmpdir(), 'cairn-selector-'))
  const children: ChildProcess[] = []
  const messages: string[] = []
  let installationLog = ''
  await Promise.all([mkdir(join(root, 'data')), mkdir(join(root, 'home'))])
  const seed = new NativeFixture({
    dataDir: join(root, 'data'),
    home: join(root, 'home'),
    workspaceRoots: [root],
    workerEnabled: false,
    logger: false,
  })
  const mail = createServer(async (request, response) => {
    if (new URL(request.url!, 'http://localhost').pathname === '/test-callback') {
      response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>MCP client</title><p>Authorization received</p>')
      return
    }

    let body = ''
    for await (const chunk of request)
      body += chunk
    messages.push(JSON.parse(body).text)
    response.writeHead(200, { 'content-type': 'application/json' }).end('{}')
  })
  mail.listen(0, '127.0.0.1')
  await once(mail, 'listening')
  const mailPort = (mail.address() as { port: number }).port
  const url = 'http://localhost:4396'

  function start(binary: string, env: NodeJS.ProcessEnv, args: string[] = []) {
    const child = spawn(binary, args, { env: { ...process.env, ...env }, stdio: ['ignore', 'ignore', 'pipe'] })
    child.stderr?.on('data', chunk => installationLog += chunk)
    children.push(child)
    return child
  }

  start('target/debug/cairn-beacon', {
    CAIRN_BEACON_DATABASE_URL: process.env.CAIRN_BEACON_TEST_DATABASE_URL,
    CAIRN_BEACON_ORIGIN: url,
    CAIRN_BEACON_LISTEN: '127.0.0.1:4396',
    CAIRN_BEACON_EMAIL_ENDPOINT: `http://127.0.0.1:${mailPort}/emails`,
    CAIRN_BEACON_EMAIL_KEY: 'fixture-only',
    CAIRN_BEACON_EMAIL_FROM: 'cairn@example.test',
  })
  try {
    await expect.poll(() => fetch(`${url}/health`).then(response => response.ok).catch(() => false)).toBe(true)
    await page.goto(url)
    const email = `selector-${Date.now()}@example.test`
    await page.getByLabel('Email address').fill(email)
    await page.getByRole('button', { name: 'Send code', exact: true }).click()
    await expect.poll(() => messages.length).toBe(1)
    await page.getByLabel('Email code').fill(messages[0]!.match(/\b\d{8}\b/)![0])
    await page.getByRole('button', { name: 'Sign in', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'No installations yet' })).toBeVisible()
    await page.getByRole('button', { name: 'Add an installation', exact: true }).click()
    const code = await page.getByLabel('Installation claim code').inputValue()
    await expect(page.getByLabel('Installation command', { exact: true })).toHaveValue(`curl -fsSL '${url}/install.sh' | sudo bash -s -- --claim-code '${code}'`)
    expect((await page.request.get(`${url}/install.sh`)).status()).toBe(200)
    start('target/debug/cairn', {
      DATA_DIR: join(root, 'data'),
      AGENT_HOME: join(root, 'home'),
      WORKSPACE_ROOTS: root,
      WORKER_ENABLED: 'false',
      NODE_ENV: 'test',
      PORT: '0',
      CAIRN_BEACON_ORIGIN: url,
      CAIRN_INSTALLATION_CLAIM_CODE: code,
      CAIRN_INSTALLATION_NAME: 'Home',
      CAIRN_NODE_IMAGE: `registry.example/cairn@sha256:${'1'.repeat(64)}`,
    })
    await expect.poll(async () => {
      const session = await (await page.request.get(`${url}/api/account/session`)).json()
      return session.installations.length
    }, { message: installationLog, timeout: 30000 }).toBe(1)
    await expect(async () => {
      await page.getByRole('button', { name: 'Refresh installations', exact: true }).click()
      await expect(page).toHaveURL(/\/installations\/[^/]+\/$/)
    }).toPass({ timeout: 15000 })
    await expect(page.getByRole('navigation', { name: 'Workspace navigation', exact: true })).toBeVisible()
    await expect(page.getByRole('combobox', { name: 'Current installation' })).toHaveCount(0)
    await openSettings(page, 'Agents')
    await expect(page).toHaveURL(/\/installations\/[^/]+\/agents$/)
    await expect(page.getByRole('heading', { name: 'Agents', exact: true })).toBeVisible()
    await page.reload()
    await expect(page.getByRole('heading', { name: 'Agents', exact: true })).toBeVisible()
    // Without an address, the beacon introduces the machine to the manager. The
    // command pins the manager's certificate, so relayed traffic stays encrypted.
    await openSettings(page, 'Machines')
    await page.getByRole('button', { name: 'Add a machine', exact: true }).click()
    const nodeDialog = page.getByRole('dialog', { name: 'Add a machine' })
    await nodeDialog.getByRole('button', { name: 'About Adding a machine', exact: true }).click()
    await expect(nodeDialog.getByText('no manager address, certificate or open port is needed')).toBeVisible()
    await expect(nodeDialog.getByText('encrypted end to end')).toBeVisible()
    await page.keyboard.press('Escape')
    await nodeDialog.getByLabel('Machine name').fill('Office machine')
    await nodeDialog.getByRole('button', { name: 'Create enrollment code' }).click()
    const beaconScript = `${url}/install/node.sh`.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
    await expect(nodeDialog.getByLabel('Machine installation command')).toHaveText(new RegExp(`^curl --fail --silent --show-error '${beaconScript}' \\| sudo bash -s -- '[0-9a-f-]{36}' firecracker [0-9a-f]{64}$`))
    await nodeDialog.getByRole('button', { name: 'Hide code' }).click()
    // A LAN or VPN address remains available to keep node traffic off the beacon.
    await nodeDialog.getByLabel('Machine name').fill('VPN machine')
    await nodeDialog.getByText('Connect directly instead').click()
    await nodeDialog.getByLabel('Direct manager address', { exact: true }).fill('https://manager.vpn.example:4310/')
    await nodeDialog.getByRole('button', { name: 'Create enrollment code' }).click()
    await expect(nodeDialog.getByLabel('Machine installation command')).toHaveText('curl --fail --silent --show-error \'https://manager.vpn.example:4310/internal/nodes/install.sh\' | sudo bash -s -- \'https://manager.vpn.example:4310\'')
    await expect(nodeDialog.getByLabel('Machine installation command')).not.toContainText(url)
    await expect(nodeDialog.getByLabel('Single-use enrollment code')).toHaveText(/^[\w-]{43}$/)
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 900 })
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    }

    await page.setViewportSize({ width: 1440, height: 900 })
    await page.keyboard.press('Escape')
    await page.getByRole('link', { name: 'Agents', exact: true }).click()
    const firstUrl = page.url()
    await openSettings(page, 'Installation')
    await page.getByRole('button', { name: 'Add an installation', exact: true }).click()
    const secondCode = await page.getByLabel('Installation claim code').inputValue()
    await expect(page.getByLabel('Installation command', { exact: true })).toHaveValue(`curl -fsSL '${url}/install.sh' | sudo bash -s -- --claim-code '${secondCode}'`)
    await Promise.all([mkdir(join(root, 'office-data')), mkdir(join(root, 'office-home'))])
    const officeEnvironment = {
      DATA_DIR: join(root, 'office-data'),
      AGENT_HOME: join(root, 'office-home'),
      WORKSPACE_ROOTS: root,
      WORKER_ENABLED: 'false',
      NODE_ENV: 'test',
      PORT: '0',
      CAIRN_BEACON_ORIGIN: url,
      CAIRN_INSTALLATION_CLAIM_CODE: secondCode,
      CAIRN_INSTALLATION_NAME: 'Office',
    }
    let office = start('target/debug/cairn', officeEnvironment)
    await expect.poll(async () => {
      const session = await (await page.request.get(`${url}/api/account/session`)).json()
      return session.installations.length
    }, { timeout: 30000 }).toBe(2)
    await page.reload()
    await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
    const selector = page.getByRole('combobox', { name: 'Current installation' })
    await expect(selector).toBeVisible()
    await selector.press('ArrowDown')
    await expect(selector).toHaveAttribute('aria-expanded', 'true')
    await selector.press('End')
    await selector.press('Enter')
    await expect(page).toHaveURL(/\/installations\/[^/]+\/$/)
    const officeUrl = page.url()
    const stoppedForOffline = once(office, 'exit')
    office.kill('SIGTERM')
    await stoppedForOffline
    await expect.poll(async () => (await (await page.request.get(`${url}/api/installations`)).json())
      .find((entry: { name: string }) => entry.name === 'Office')
      ?.online).toBe(false)
    await page.reload()
    await expect(selector).toHaveValue('Office')
    await expect(page.getByRole('status', { name: 'Installation availability', exact: true })).toHaveText('Offline')
    await selector.press('ArrowDown')
    await expect(page.getByRole('option', { name: 'Office', exact: true })).toContainText('Offline')
    await selector.press('Home')
    await selector.press('Enter')
    await expect(page).toHaveURL(firstUrl.replace(/agents$/, ''))
    await expect(selector).toHaveValue('Home')
    office = start('target/debug/cairn', officeEnvironment)
    await expect.poll(async () => (await (await page.request.get(`${url}/api/installations`)).json())
      .find((entry: { name: string }) => entry.name === 'Office')
      ?.online).toBe(true)
    await selector.click()
    await page.getByRole('option', { name: 'Office', exact: true }).click()
    expect(officeUrl).not.toBe(firstUrl.replace(/agents$/, ''))
    await page.goto(url)
    await expect(page).toHaveURL(officeUrl)
    await expect(selector).toHaveValue('Office')
    const homeUrl = firstUrl.replace(/agents$/, '')
    await page.goto(firstUrl)
    await expect(page.getByRole('heading', { name: 'Agents', exact: true })).toBeVisible()
    await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
    await expect(selector).toHaveValue('Home')
    await page.goto(url)
    await expect(page).toHaveURL(homeUrl)
    await openSettings(page, 'Installation')
    await page.getByRole('button', { name: 'Rename installation', exact: true }).click({ timeout: 7000 })
    const homeName = 'My home · Paris · Atelier de développement et de maintenance'
    await page.getByLabel('Installation name', { exact: true }).fill(homeName)
    await page.getByRole('button', { name: 'Save installation name', exact: true }).click()
    await expect(page.getByRole('heading', { name: `Installation “${homeName}”`, exact: true })).toBeVisible()
    await page.reload()
    await expect(page.getByRole('heading', { name: `Installation “${homeName}”`, exact: true })).toBeVisible()
    for (const theme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: theme })
      for (const width of [1440, 390, 320]) {
        await page.setViewportSize({ width, height: width === 320 ? 568 : 900 })
        await page.goto(homeUrl)
        // Phones fold the installation into the Fil header and its Connection sheet.
        if (width < 641) {
          await expect(sidebar(page)).toBeHidden()
          const header = page.getByRole('group', { name: 'Installation', exact: true })
          await expect(header.getByRole('status', { name: 'Installation availability', exact: true })).toHaveText('Online')
          await header.getByRole('button', { name: homeName, exact: true }).click()
          await expect(page.getByRole('dialog', { name: 'Connection', exact: true })).toBeVisible()
        }
        else {
          const header = sidebar(page).getByRole('group', { name: 'Installation', exact: true })
          await expect(header).toBeVisible()
          await expect(header.getByRole('button', { name: /^Connection: Online · (Direct|Relay)$/ })).toBeVisible()
        }

        await expect(selector).toHaveAttribute('title', homeName)
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
        await page.screenshot({ path: test.info().outputPath(`installation-picker-${theme}-${width}-closed.png`) })
        await selector.click()
        const list = page.getByRole('listbox', { name: 'Current installation', exact: true })
        await expect(list).toBeVisible()
        await expect(list.getByRole('option', { name: homeName, exact: true })).toContainText('Online')
        const bounds = (await list.boundingBox())!
        expect(bounds.x).toBeGreaterThanOrEqual(0)
        expect(bounds.x + bounds.width).toBeLessThanOrEqual(width)
        expect(bounds.y + bounds.height).toBeLessThanOrEqual(page.viewportSize()!.height)
        await page.screenshot({ path: test.info().outputPath(`installation-picker-${theme}-${width}-open.png`) })
        await selector.press('Escape')
        await expect(selector).toHaveValue(homeName)
        await expect(selector).toBeFocused()
      }
    }

    await page.setViewportSize({ width: 1440, height: 900 })
    await page.emulateMedia({ colorScheme: 'light' })
    await page.goto(homeUrl)
    await page.getByRole('link', { name: 'New conversation', exact: true }).first().click()
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('A conversation at home')
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(page).toHaveURL(/\/installations\/[^/]+\/chats\/[^/]+$/)
    await expect(page.getByRole('heading', { name: 'A conversation at home', exact: true })).toBeVisible()
    const conversationUrl = page.url()
    await page.reload()
    await expect(page.getByRole('heading', { name: 'A conversation at home', exact: true })).toBeVisible()
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('A home-only draft')
    await selector.click()
    await page.getByRole('option', { name: 'Office', exact: true }).click()
    await page.getByRole('link', { name: 'New conversation', exact: true }).first().click()
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
    await expect(page.getByRole('link', { name: /A conversation at home/ })).toHaveCount(0)
    await page.goto(conversationUrl)
    await expect(page.getByRole('heading', { name: 'A conversation at home', exact: true })).toBeVisible()
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('A home-only draft')
    await page.getByRole('link', { name: 'New conversation', exact: true }).first().click()
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Only Home’s new conversation')
    await selector.click()
    await page.getByRole('option', { name: 'Office', exact: true }).click()
    await page.getByRole('link', { name: 'New conversation', exact: true }).first().click()
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
    await page.goto(`${firstUrl.replace(/agents$/, '')}chats`)
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Only Home’s new conversation')
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('A file in my home installation')
    await page.getByLabel('Attach files').setInputFiles({ name: 'hello.txt', mimeType: 'text/plain', buffer: Buffer.from('A relayed file') })
    await page.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(page).toHaveURL(/\/installations\/[^/]+\/chats\/[^/]+$/)
    await page.getByRole('button', { name: 'More actions for hello.txt', exact: true }).first().click()
    const download = page.getByRole('menu', { name: 'Actions for hello.txt' }).getByRole('menuitem', { name: 'Download' })
    await expect(download).toHaveAttribute('href', /\/api\/installations\/[^/]+\/api\/chats\/[^/]+\/attachments\//)
    const file = await page.request.get(new URL((await download.getAttribute('href'))!, url).href)
    expect(file.status()).toBe(200)
    expect(await file.text()).toBe('A relayed file')
    const chat = seed.store.list('chats').find(item => page.url().endsWith(item.slug || item.id))!
    seed.chatRun(chat.id, 'Relayed files')
    seed.store.updateRun(chat.id, { status: 'succeeded', finishedAt: Date.now() })
    const artifact = {
      id: randomUUID(),
      chatId: chat.id,
      messageId: null,
      key: 'notes',
      version: 1,
      title: 'Relayed notes',
      name: 'notes.md',
      kind: 'markdown',
      mediaType: 'text/markdown',
      size: 23,
      createdAt: Date.now(),
      url: '',
      group: '',
      previewStatus: 'none',
    }
    await mkdir(join(root, 'data', 'artifacts'), { recursive: true })
    await writeFile(join(root, 'data', 'artifacts', artifact.id), '# Notes from my machine')
    seed.store.insertArtifact(artifact)
    seed.store.event(chat.id, 'item.completed', 'Notes', {
      item: {
        id: 'notes-reply',
        type: 'agent_message',
        text: `[Read the notes](/api/chats/${chat.id}/artifacts/${artifact.id})`,
      },
    })
    await page.reload()
    const notesLink = page.getByRole('link', { name: 'Read the notes', exact: true })
    await expect(notesLink).toHaveAttribute('href', /\/api\/installations\/[^/]+\/api\/chats\/[^/]+\/artifacts\//)
    await notesLink.click()
    await expect(page.getByRole('heading', { name: 'Notes from my machine', exact: true })).toBeVisible()
    const notesDownload = page.getByRole('link', { name: 'Download original', exact: true })
    await expect(notesDownload).toHaveAttribute('href', /\/api\/installations\/[^/]+\/api\/chats\/[^/]+\/artifacts\//)
    const notesResponse = await page.request.get(new URL((await notesDownload.getAttribute('href'))!, url).href)
    expect(notesResponse.status()).toBe(200)
    expect(await notesResponse.text()).toBe('# Notes from my machine')
    await page.getByRole('button', { name: 'Share file', exact: true }).click()
    await page.getByRole('button', { name: 'Enable public link', exact: true }).click()
    const publicArtifactUrl = await page.getByRole('textbox', { name: 'Public link', exact: true }).inputValue()
    await page.getByRole('button', { name: 'Close viewer', exact: true }).click()
    await openSettings(page, 'Agents')
    await page.getByRole('main').getByRole('link', { name: 'Main agent', exact: true }).click()
    await page.getByRole('navigation', { name: 'Agent sections' }).getByRole('link', { name: 'Settings' }).click()
    const portrait = page.getByRole('region', { name: 'Agent portrait' })
    await portrait.getByLabel('Upload agent portrait').setInputFiles('tests/fixtures/artifacts/thumbnail.png')
    await expect(portrait.locator('img')).toHaveJSProperty('naturalWidth', 256)
    await expect(portrait.locator('img')).toHaveAttribute('src', /\/api\/installations\/[^/]+\/api\/agents\//)
    // The portrait is saved immediately: the agent page has nothing left to save.
    await expect(page.getByRole('region', { name: 'Unsaved changes' })).toHaveCount(0)
    await openSettings(page, 'Installation')
    await expect(page).toHaveURL(/\/installations\/[^/]+\/settings\/installation$/)
    await expect(page.getByRole('heading', { name: 'Settings', exact: true })).toBeVisible()
    await expect(page.getByRole('heading', { name: 'Conversation storage', exact: true })).toHaveCount(0)
    await expect(page.getByLabel('MCP server URL', { exact: true })).toHaveValue(`${url}/mcp`)
    await page.getByRole('button', { name: 'New token', exact: true }).click()
    await page.getByRole('dialog').getByLabel('Name', { exact: true }).fill('Browser MCP client')
    await page.getByRole('button', { name: 'Create token', exact: true }).click()
    await expect(page.getByText('Browser MCP client', { exact: true })).toBeVisible()

    const tokenDialog = page.getByRole('dialog')
    await expect(tokenDialog.getByText('Shown once. Store it securely.', { exact: true })).toBeVisible()
    await expectHelp(tokenDialog, 'this token', 'use it as a Bearer token in your MCP client')
    await tokenDialog.getByRole('button', { name: 'Close dialog', exact: true }).click()
    await page.getByRole('button', { name: 'Revoke Browser MCP client', exact: true }).click()
    await expect(page.getByText('Browser MCP client', { exact: true })).toHaveCount(0)

    const callbackUrl = `http://127.0.0.1:${mailPort}/test-callback`
    const client = await (await page.request.post(`${url}/oauth/register`, {
      data: {
        client_name: 'Browser OAuth client',
        redirect_uris: [callbackUrl],
      },
    })).json()
    const { createHash } = await import('node:crypto')
    const verifier = 'a'.repeat(43)
    const parameters = new URLSearchParams({
      client_id: client.client_id,
      redirect_uri: callbackUrl,
      response_type: 'code',
      code_challenge_method: 'S256',
      code_challenge: createHash('sha256').update(verifier).digest('base64url'),
      scope: 'read',
      state: 'browser-state',
      resource: `${url}/mcp`,
    })
    await page.goto(`${url}/oauth/authorize?${parameters}`)
    await expect(page.getByRole('heading', { name: /^Let “Browser OAuth client” into / })).toBeVisible()
    await page.getByRole('combobox', { name: 'Installation', exact: true }).click()
    await page.getByRole('option', { name: homeName, exact: true }).click()
    await page.getByRole('button', { name: 'Allow access', exact: true }).click()
    await expect(page).toHaveURL(/test-callback\?state=browser-state&code=/)
    expect(new URL(page.url()).origin).toBe(new URL(callbackUrl).origin)
    const authorizationCode = new URL(page.url()).searchParams.get('code')!
    const exchange = await page.request.post(`${url}/oauth/token`, {
      form: {
        grant_type: 'authorization_code',
        client_id: client.client_id,
        redirect_uri: callbackUrl,
        code: authorizationCode,
        code_verifier: verifier,
        resource: `${url}/mcp`,
      },
    })
    expect(exchange.status()).toBe(200)
    const oauthToken = (await exchange.json()).access_token
    await page.goto(firstUrl.replace(/agents$/, 'settings/installation'))
    await expect(page.getByText('Browser OAuth client', { exact: true })).toBeVisible()
    await revokeMcpClient(page, () => page.getByRole('button', { name: 'Revoke Browser OAuth client', exact: true }).click(), url)
    await expect(page.getByText('Browser OAuth client', { exact: true })).toHaveCount(0)
    expect((await page.request.post(`${url}/mcp`, { headers: { authorization: `Bearer ${oauthToken}` }, data: { jsonrpc: '2.0', id: 1, method: 'tools/list' } })).status()).toBe(401)
    await page.goto(homeUrl)
    for (const width of [1440, 390, 320]) {
      await page.setViewportSize({ width, height: 900 })
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
      if (width < 641)
        await expect(sidebar(page)).toBeHidden()
      else
        await expect(sidebar(page).getByRole('combobox', { name: 'Current installation', exact: true })).toBeVisible()
      await page.screenshot({ path: test.info().outputPath(`installation-selector-${width}.png`) })
    }

    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(conversationUrl)
    await expect(page.getByRole('heading', { name: 'A conversation at home', exact: true })).toBeVisible()
    const switchDraft = 'Draft kept across installation switch'
    const homeComposer = page.getByRole('textbox', { name: 'Message', exact: true })
    await fillSessionStorage(page)
    await homeComposer.fill(switchDraft)
    expect(await page.evaluate(value => Object.values(sessionStorage).includes(value), switchDraft)).toBe(false)
    await expect(selector).toHaveValue(homeName)
    await selector.click()
    await page.getByRole('option', { name: 'Office', exact: true }).click()
    await expect(selector).toHaveValue('Office')
    await selector.click()
    await page.getByRole('option', { name: homeName, exact: true }).click()
    await expect(selector).toHaveValue(homeName)
    await page.goto(conversationUrl)
    await expect(homeComposer).toHaveValue(switchDraft)
    await homeComposer.fill('')
    await page.evaluate(() => sessionStorage.clear())

    await page.goto(`${url}/installations/${randomUUID()}/agents`)
    await expect(page.getByRole('alert')).toContainText('unavailable or no longer accessible')
    await expect(page.getByRole('heading', { name: 'Agents', exact: true })).toHaveCount(0)
    await page.goto(homeUrl)
    await expect(selector).toHaveValue(homeName)
    await selector.click()
    await page.getByRole('option', { name: 'Office', exact: true }).click()
    const rotation = start('target/debug/cairn', officeEnvironment, ['rotate-token'])
    const [rotationStatus] = await once(rotation, 'exit')
    expect(rotationStatus, installationLog).toBe(0)
    const officeStopped = once(office, 'exit')
    office.kill('SIGTERM')
    await officeStopped
    start('target/debug/cairn', officeEnvironment)
    await expect.poll(async () => (await (await page.request.get(`${url}/api/installations`)).json())
      .find((entry: { name: string }) => entry.name === 'Office')
      ?.online).toBe(true)
    await openSettings(page, 'Installation')
    await page.getByRole('navigation', { name: 'Settings sections' }).getByRole('link', { name: 'Sensitive zone', exact: true }).click()
    await page.getByRole('button', { name: 'Revoke and forget installation', exact: true }).click()
    await expect(page.getByText('Its data stays on the machine.')).toBeVisible()
    await page.getByRole('button', { name: 'Confirm revocation', exact: true }).click()
    await expect(page).toHaveURL(firstUrl.replace(/agents$/, ''))
    const remaining = await (await page.request.get(`${url}/api/installations`)).json()
    expect(remaining.map((entry: { name: string }) => entry.name)).toEqual([homeName])
    await page.goto(conversationUrl)
    await expect(page.getByRole('heading', { name: 'A conversation at home', exact: true })).toBeVisible()

    const installationExit = once(children[1]!, 'exit')
    children[1]!.kill('SIGTERM')
    await installationExit
    await expect.poll(async () => {
      const installations = await (await page.request.get(`${url}/api/installations`)).json()
      return installations.find((item: any) => item.slug === new URL(firstUrl).pathname.split('/')[2]).online
    }).toBe(false)
    const recipient = await page.context().browser()!.newContext()
    try {
      const publicPage = await recipient.newPage()
      const response = await publicPage.goto(publicArtifactUrl)
      expect(response!.status()).toBe(503)
      await expect(publicPage.getByRole('heading', { name: 'Installation offline', exact: true })).toBeVisible()
      await expect(publicPage.getByText('The public file will be available when it reconnects.', { exact: true })).toBeVisible()
      expect(await publicPage.locator('body').textContent()).not.toContain('relay-owner')
    }
    finally { await recipient.close() }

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
    await page.getByRole('button', { name: /^Account(?::|$)/ }).click()
    await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Sign-in methods', exact: true })).toBeVisible()
    await page.getByLabel('Passkey name').fill('Delete confirmation')
    await page.getByRole('button', { name: 'Add passkey', exact: true }).click()
    await expect(page.getByText('Delete confirmation', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: /^Account(?::|$)/ }).click()
    await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
    await expect(page.getByRole('region', { name: 'Account security', exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Delete account', exact: true }).click()
    await expect(page.getByText('Your installations become unclaimed. Their data stays on their machines; all members lose access.')).toBeVisible()
    await expect(page.getByRole('button', { name: 'Confirm account deletion', exact: true })).toBeDisabled()
    await page.getByLabel('Account email to confirm deletion', { exact: true }).fill('wrong@example.test')
    await expect(page.getByRole('button', { name: 'Confirm account deletion', exact: true })).toBeDisabled()
    await page.getByRole('button', { name: 'Cancel deletion', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Where you are signed in' })).toBeVisible()
    await page.getByRole('button', { name: 'Delete account', exact: true }).click()
    await page.getByLabel('Account email to confirm deletion', { exact: true }).fill(email)
    await expect(page.getByRole('button', { name: 'Confirm account deletion', exact: true })).toBeDisabled()
    await page.getByRole('button', { name: 'Confirm with a passkey', exact: true }).click()
    await expect(page.getByText('Identity confirmed for five minutes.', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Confirm account deletion', exact: true }).click()
    await expect(page).toHaveURL(`${url}/`)
    await expect(page.getByLabel('Email address')).toBeVisible()
    await page.reload()
    await expect(page.getByLabel('Email address')).toBeVisible()
  }
  finally {
    await Promise.all(children.map(async (child) => {
      if (child.exitCode !== null || child.signalCode !== null)
        return
      const exited = once(child, 'exit')
      child.kill('SIGTERM')
      await exited
    }))
    await new Promise<void>(resolve => mail.close(() => resolve()))
    await rm(root, { recursive: true, force: true })
  }
})
