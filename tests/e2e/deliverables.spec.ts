import type { Deliverable } from '../../packages/contracts/artifacts'
import type { Workspace } from './fixtures'
import { randomUUID } from 'node:crypto'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { beaconRelayFixture, executeBeaconSql } from './beacon-relay-fixture'
import {
  signIn as authenticateWorkspace,
  expect,
  expectSingleScroll,
  initializeRepository,
  openChatDetails,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'

test.use({
  launchOptions: async ({ browserName, connectOptions, launchOptions }, use) => {
    if (browserName !== 'webkit' || process.platform !== 'linux' || connectOptions)
      return use(launchOptions)

    // Even the silent MP4 probes host audio devices during metadata loading.
    // Keep WebKit's media pipeline running without blocking on PipeWire.
    const env = launchOptions.env ?? process.env
    const rank = [env.GST_PLUGIN_FEATURE_RANK, 'fakeaudiosink:MAX'].filter(Boolean).join(',')
    await use({ ...launchOptions, env: { ...env, GST_PLUGIN_FEATURE_RANK: rank } })
  },
})

/** Completes a conversation turn and seeds deliverables directly into its execution. */
async function deliverableChat(workspace: Workspace) {
  const fixtureStartedAt = performance.now()
  initializeRepository(workspace.projectPath)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Prepare a mobile review with screenshots and a short walkthrough.' })
  let detail: any
  const readExecution = async () => {
    detail = await workspace.api(`/api/chats/${chat.id}`)
    const execution = detail.execution
    if (['failed', 'cancelled', 'interrupted'].includes(execution?.status))
      throw new Error(`Deliverable fixture conversation ${chat.id} ${execution.status}: ${execution.error ?? 'No further details.'}`)
    return execution
  }

  // Preparation belongs to the fixture's existing case budget. Reserve the
  // unchanged completion guard after the provider has opened a real session.
  const completionTimeout = 7000
  const preparationTimeout = test.info().timeout - (performance.now() - fixtureStartedAt) - completionTimeout
  if (preparationTimeout <= 0)
    throw new Error('No case budget remains to prepare the deliverable fixture conversation.')

  await expect.poll(async () => {
    const execution = await readExecution()
    return execution?.status === 'succeeded' || (typeof execution?.sessionId === 'string' && execution.sessionId.length > 0)
  }, { timeout: preparationTimeout, message: 'Prepare the deliverable fixture provider session within the case budget' }).toBe(true)
  await expect.poll(async () => (await readExecution())?.status, { timeout: completionTimeout }).toBe('succeeded')
  const chatId: string = chat.id
  const directory = path.join(workspace.service.config.dataDir, 'artifacts')
  await mkdir(directory, { recursive: true })
  const files: Deliverable[] = []
  const publish = async (title: string, name: string, kind: Deliverable['kind'], bytes: Uint8Array, key = title, version = 1) => {
    const item: Deliverable = {
      id: randomUUID(),
      chatId,
      messageId: null,
      key,
      version,
      title,
      name,
      kind,
      size: bytes.length,
      mediaType: ({
        svg: 'image/svg+xml',
        gif: 'image/gif',
      } as Record<string, string>)[name.split('.').at(-1)!]
      || ({
        image: 'image/png',
        video: 'video/mp4',
        audio: 'audio/wav',
        pdf: 'application/pdf',
      } as Record<string, string>)[kind] || 'text/plain',
      createdAt: Date.now(),
      url: '',
      group: 'Mobile review',
      previewStatus: 'none',
    }
    if (kind === 'markdown' || kind === 'code')
      item.excerpt = new TextDecoder().decode(bytes).slice(0, 400)
    files.push(item)
    await writeFile(path.join(directory, item.id), bytes)
    workspace.service.store.insertArtifact(item)
    workspace.service.store.event(chatId, 'artifact', title, { ...item })
    return item
  }

  return {
    chat,
    chatId,
    files,
    publish,
  }
}

test('persistent deliverables have a gallery, revisions, mobile viewer, and playable media', async ({ page, browser, workspace }) => {
  test.setTimeout(60000)
  const {
    chat,
    chatId,
    files,
    publish,
  } = await deliverableChat(workspace)
  const image = await readFile('docs/screenshots/model-selectors/chat-mobile-dark.png')
  await publish('Mobile · before', 'mobile-before.png', 'image', image, 'mobile', 1)
  const second = await publish('Mobile · refined', 'mobile.png', 'image', await readFile('docs/screenshots/chat-questions/questions-mobile-dark.png'), 'mobile', 2)
  await publish('Review notes', 'review.md', 'markdown', new TextEncoder().encode(`# Mobile review\n\nThe controls stay within reach.\n\n- More room for the conversation\n- A clear place for every deliverable\n\n**Ready for your feedback.**\n\n![Report screenshot](/api/chats/${chatId}/artifacts/${second.id})\n\n![Chat only](artifact:${second.id})`))
  await publish('Component changes', 'chat.ts', 'code', new TextEncoder().encode('export const preview = {\n  fullscreen: true,\n  persistent: true,\n}\n'))
  const video = await publish('A quick walkthrough', 'walkthrough.mp4', 'video', await readFile('tests/fixtures/artifacts/walkthrough.mp4'))
  const audioTitle = 'W'.repeat(160)
  await publish(audioTitle, 'notes.wav', 'audio', await readFile('tests/fixtures/artifacts/notes.wav'))
  await publish('Printable review', 'review.pdf', 'pdf', await readFile('tests/fixtures/artifacts/review.pdf'))
  const notes = files.find(item => item.kind === 'markdown')!
  const answer = `The review is ready. [Read the report](/api/chats/${chatId}/artifacts/${notes.id}) · [View image](${workspace.url}/api/installations/${workspace.installationId}/api/chats/${chatId}/artifacts/${second.id}) · [Documentation](https://example.test/docs) · [Missing file](/api/chats/${chatId}/artifacts/missing)`
  workspace.service.store.event(chatId, 'item.completed', answer, { type: 'item.completed', item: { id: 'deliverable-answer', type: 'agent_message', text: answer } })
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await expect(page.getByRole('heading', { name: 'Fil', exact: true })).toBeVisible()
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect(page.getByRole('button', { name: 'Conversation panel', exact: true })).toHaveAccessibleDescription(/Files: 6$/)
  await expect(page.getByRole('button', { name: 'Open Mobile · refined', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  await page.getByRole('button', { name: 'Files: 6', exact: true }).click()
  const artifacts = page.getByRole('region', { name: 'Artifacts', exact: true })
  // Every file, and the way to the gallery.
  await expect(artifacts.getByRole('button')).toHaveCount(7)
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('conversation-artifacts.png') })
  await artifacts.getByRole('button', { name: /review.pdf/ }).click()
  await expect(page.getByRole('heading', { name: 'Printable review' })).toBeVisible()
  await page.getByRole('button', { name: 'Close viewer', exact: true }).click()
  await page.getByRole('button', { name: 'Close conversation panel' }).click()
  // Message links open the authenticated viewer; external links keep browser behavior.
  await page.getByRole('link', { name: 'Read the report', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Deliverables viewer' })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Mobile review', exact: true })).toBeVisible()
  const embedded = page.getByRole('dialog').getByRole('img', { name: 'Report screenshot' })
  await expect(page.getByRole('dialog').getByText('Chat only · File unavailable')).toBeVisible()
  await embedded.scrollIntoViewIfNeeded()
  await expect.poll(() => embedded.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0)
  await page.getByRole('button', { name: 'Share file', exact: true }).click()
  const sharing = page.getByRole('region', { name: 'File sharing' })
  await sharing.getByRole('button', { name: 'Enable public link', exact: true }).click()
  const link = sharing.getByRole('textbox', { name: 'Public link', exact: true })
  await expect(link).toBeVisible()
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('public-sharing-desktop.png') })
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(sharing.getByRole('button', { name: 'Disable public link', exact: true })).toBeInViewport()
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('public-sharing-mobile.png') })
  await page.setViewportSize({ width: 1440, height: 1000 })
  const publicUrl = await link.inputValue()
  const guest = await browser.newContext()
  try {
    const response = await guest.request.get(publicUrl)
    expect(response.status()).toBe(200)
    expect(await response.text()).toContain('Mobile review')
    expect((await guest.request.get(`${workspace.url}/api/installations/${workspace.installationId}/api/chats/${chatId}/artifacts/${notes.id}`)).status()).toBe(401)
    await sharing.getByRole('button', { name: 'Disable public link', exact: true }).click()
    await expect(sharing.getByText('Private file', { exact: true })).toBeVisible()
    expect((await guest.request.get(publicUrl)).status()).toBe(404)
    await sharing.getByRole('button', { name: 'Enable public link', exact: true }).click()
    await expect(link).toBeVisible()
    expect(await link.inputValue()).not.toBe(publicUrl)
    expect((await guest.request.get(publicUrl)).status()).toBe(404)
    await sharing.getByRole('button', { name: 'Disable public link', exact: true }).click()
    await expect(sharing.getByText('Private file', { exact: true })).toBeVisible()
  }
  finally { await guest.close() }

  await page.getByRole('button', { name: 'Close viewer', exact: true }).click()
  await page.getByRole('link', { name: 'View image', exact: true }).click()
  await expect(page.getByRole('dialog').getByRole('img').first()).toBeVisible()
  await page.getByRole('button', { name: 'Close viewer', exact: true }).click()
  await page.context().route('https://example.test/docs', route => route.fulfill({ contentType: 'text/html', body: '<h1>Documentation</h1>' }))
  const popupPromise = page.waitForEvent('popup')
  await page.getByRole('link', { name: 'Documentation', exact: true }).click()
  const popup = await popupPromise
  await expect(popup.getByRole('heading', { name: 'Documentation' })).toBeVisible()
  await popup.close()
  await page.getByRole('link', { name: 'Missing file', exact: true }).click()
  await expect(page.getByText('This file is no longer available.', { exact: false })).toBeVisible()
  await page.getByRole('link', { name: 'Read the report', exact: true }).click()
  await page.getByRole('button', { name: 'Close viewer', exact: true }).click()
  await expectSingleScroll(page)
  await expect.poll(() => page.locator('img').evaluateAll(images => images.every(image => (image as HTMLImageElement).complete && (image as HTMLImageElement).naturalWidth > 0))).toBe(true)
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-desktop-dark.png') })
  await page.getByRole('button', { name: 'Open Mobile · refined', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Deliverables viewer' })).toBeVisible()
  await page.getByRole('button', { name: 'Compare', exact: true }).click()
  await page.getByRole('slider', { name: 'Comparison position' }).fill('35')
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await expect(page.getByRole('button', { name: 'Resume', exact: true })).toBeVisible()
  await expect(page.getByRole('slider', { name: 'Comparison position' })).toHaveValue('35')
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-comparison.png') })
  await page.getByRole('button', { name: 'All deliverables', exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Open Review notes', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Mobile review', exact: true })).toBeVisible()
  await page.setViewportSize({ width: 390, height: 844 })
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-document-mobile-dark.png') })
  await page.getByRole('button', { name: 'All deliverables', exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Open Printable review', exact: true }).click()
  await expect(page.getByRole('img', { name: 'Printable review, page 1', exact: true })).toHaveAttribute('aria-busy', 'false')
  await expect(page.getByRole('alert')).not.toBeVisible()
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-pdf-mobile.png') })

  await page.getByRole('button', { name: 'All deliverables', exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Open A quick walkthrough', exact: true }).click()
  await expect(page.locator('video')).toBeVisible()
  await expect.poll(() => page.locator('video').evaluate((v: HTMLVideoElement) => v.readyState)).toBeGreaterThan(0)
  await page.locator('video').evaluate(async (v: HTMLVideoElement) => {
    v.muted = true
    await v.play()
    v.currentTime = 1
  })
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-video-mobile.png') })
  await page.setViewportSize({ width: 640, height: 320 })
  await page.getByRole('button', { name: `View ${audioTitle}`, exact: true }).click()
  const audio = page.getByRole('dialog').locator('audio')
  await audio.scrollIntoViewIfNeeded()
  await expect(audio).toBeInViewport({ ratio: 0.99 })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Close viewer', exact: true }).click()
  await page.emulateMedia({ colorScheme: 'light' })
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  await page.getByRole('button', { name: 'Files: 6', exact: true }).click()
  await page.getByRole('button', { name: 'Open the gallery', exact: true }).click()
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-gallery-mobile-light.png') })
  await page.setViewportSize({ width: 320, height: 600 })
  expect(await page.getByRole('dialog').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await page.getByRole('button', { name: 'Close viewer', exact: true }).click()
  await page.reload()
  await expect(page.getByRole('button', { name: 'Conversation panel', exact: true })).toHaveAccessibleDescription(/Files: 6$/)
  const content = await page.request.get(`/api/installations/${workspace.installationId}/api/chats/${chatId}/artifacts/${video.id}`, { headers: { Range: 'bytes=0-31' } })
  expect(content.status()).toBe(206)
  expect((await content.body()).length).toBe(32)
  const download = await page.request.get(`/api/installations/${workspace.installationId}/api/chats/${chatId}/artifacts/${second.id}?download=1`)
  expect(download.headers()['content-disposition']).toContain('attachment;')
})

test('HTML pages run with scripts and forms on the user content origin when Beacon names one', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const { chat, publish } = await deliverableChat(workspace)
  // A second Beacon whose origin is this workspace serves the real loader.
  const port = test.info().project.name.includes('webkit') ? 4472 : 4471
  const usercontent = `http://127.0.0.1:${port}`
  const fixture = await beaconRelayFixture(port)
  const database = new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!)
  const schema = `usercontent_${randomUUID().replaceAll('-', '')}`
  executeBeaconSql(database, `CREATE SCHEMA ${schema}`)
  const isolated = new URL(database)
  isolated.searchParams.set('options', `-c search_path=${schema}`)
  const beacon = fixture.beacon(isolated.toString(), {
    CAIRN_BEACON_ORIGIN: new URL(workspace.url).origin,
    CAIRN_BEACON_USERCONTENT_ORIGIN: usercontent,
  })
  try {
    await fixture.waitForBeacon(beacon)
    await htmlPageJourney()
  }
  finally {
    await fixture.close()
    executeBeaconSql(database, `DROP SCHEMA ${schema} CASCADE`)
  }

  async function htmlPageJourney() {
  // Chromium's local network checks block a loopback frame from this page; fetch the
  // real loader, with its headers, outside the browser instead.
    const loader = (url: URL) => url.origin === usercontent && url.pathname === '/'
    await page.context().route(loader, async route => route.fulfill({ response: await route.fetch() }))
    const pageHtml = (padding: number) => new TextEncoder().encode([
      '<!doctype html><html><head>',
      `<!--${'x'.repeat(padding)}--><style>`,
      '@property --p { syntax: \'<number>\'; inherits: true; initial-value: 0; }',
      'h1 { color: rgb(0, 128, 0) }',
      '</style></head><body><h1>Interactive</h1>',
      '<form onsubmit="event.preventDefault(); document.body.dataset.submitted = \'yes\'"><button>Submit answer</button></form>',
      '<a href="#notes">Notes</a>',
      '<button onclick="location.reload()">Restart</button>',
      '<a href="https://elsewhere.test/">Source site</a>',
      '<script>window.name = String(Number(window.name || 0) + 1); document.body.dataset.runs = window.name</script>',
      '</body></html>',
    ].join(''))
    const demo = await publish('Small demo', 'demo.html', 'code', pageHtml(0))
    const large = await publish('Interactive page', 'interactive.html', 'code', pageHtml(2_800_000))
    const answer = `![Demo](artifact:${demo.id})\n\n![Large demo](artifact:${large.id})`
    workspace.service.store.event(chat.id, 'item.completed', answer, {
      type: 'item.completed',
      item: { id: 'embedded-page', type: 'agent_message', text: answer },
    })
    await page.route(url => url.pathname.endsWith(`/chats/${chat.id}`), async (route) => {
      if (route.request().resourceType() !== 'document')
        return route.fallback()
      const response = await route.fetch()
      const body = (await response.text()).replace('id="app"', `id="app" data-usercontent-origin="${usercontent}"`)
      await route.fulfill({ response, body })
    })

    await page.goto(workspacePath('/'))
    await authenticateWorkspace(page)
    await page.goto(workspacePath(`/chats/${chat.id}`))
    const inline = page.locator('cairn-html-preview')
    const play = inline.getByRole('button', { name: 'Play HTML preview' })
    const stop = inline.getByRole('button', { name: 'Stop' })
    const still = inline.locator('.still')
    const live = inline.frameLocator('.live')
    await expect(still).toHaveAttribute('sandbox', '')
    await expect(still).toHaveAttribute('inert', '')
    await expect(still).toHaveCSS('filter', /blur/)
    await expect(inline.frameLocator('.still').locator('h1')).toHaveText('Interactive')
    await expect(inline.frameLocator('.still').locator('body')).not.toHaveAttribute('data-runs')
    await expect(play).toHaveText('')
    const height = await inline.evaluate(element => element.clientHeight)
    await play.press('Enter')
    await expect(live.locator('body')).toHaveAttribute('data-runs', '1')
    await expect(still).toHaveCount(0)
    await expect(inline.locator('.live')).toHaveCSS('animation-name', 'reveal')
    await expect(stop).toBeFocused()
    await page.keyboard.press('Tab')
    await expect(live.getByRole('button', { name: 'Submit answer' })).toBeFocused()
    await page.keyboard.press('Enter')
    await expect(live.locator('body')).toHaveAttribute('data-submitted', 'yes')
    expect(await inline.evaluate(element => element.clientHeight)).toBe(height)
    await stop.click()
    await expect(inline.locator('.live')).toHaveCount(0)
    await expect(still).toHaveAttribute('sandbox', '')
    await page.emulateMedia({ reducedMotion: 'reduce' })
    await play.click()
    await expect(live.locator('body')).toHaveAttribute('data-runs', '1')
    await expect(inline.locator('.live')).toHaveCSS('animation-name', 'none')
    await stop.click()
    await inline.getByRole('link', { name: 'Demo' }).click()
    const viewer = page.getByRole('dialog', { name: 'Deliverables viewer' })
    await expect(viewer.locator('iframe[title="Small demo"]')).toBeVisible()
    await viewer.getByRole('button', { name: 'Close viewer', exact: true }).click()
    // A large page stays a link in the chat and opens in the full viewer.
    await page.getByRole('link', { name: 'Large demo', exact: true }).click()
    const iframe = viewer.locator('iframe[title="Interactive page"]')
    await expect(iframe).toHaveAttribute('src', new RegExp(`^${usercontent}/\\?frame=[0-9a-f-]{36}$`))
    await expect(iframe).toHaveAttribute('sandbox', 'allow-scripts allow-forms')
    const frame = viewer.frameLocator('iframe[title="Interactive page"]')
    await expect(frame.getByRole('heading', { name: 'Interactive' })).toHaveCSS('color', 'rgb(0, 128, 0)')
    await expect(frame.locator('body')).toHaveAttribute('data-runs', '1')
    await frame.getByRole('button', { name: 'Submit answer' }).click()
    await expect(frame.locator('body')).toHaveAttribute('data-submitted', 'yes')
    // The page's own anchors keep working, and a reload from one still renders it.
    await frame.getByRole('link', { name: 'Notes' }).click()
    await frame.getByRole('button', { name: 'Restart' }).click()
    await expect(frame.locator('body')).toHaveAttribute('data-runs', '2')
    await expect(frame.getByRole('heading', { name: 'Interactive' })).toBeVisible()

    // A site the page links to runs in the same frame but never gets the deliverable.
    await page.context().route('https://elsewhere.test/', route => route.fulfill({
      contentType: 'text/html',
      body: `<!doctype html><h1>Elsewhere</h1><script>
        addEventListener('message', event => { if (event.data?.html) document.body.dataset.leaked = 'yes' })
        for (const frame of ['', 'guess', new URLSearchParams(location.search).get('frame')])
          parent.postMessage({ type: 'cairn:deliverable-ready', frame }, '*')
      </script>`,
    }))
    await frame.getByRole('link', { name: 'Source site' }).click()
    await expect(frame.getByRole('heading', { name: 'Elsewhere' })).toBeVisible()
    await page.waitForTimeout(1000)
    await expect(frame.locator('body')).not.toHaveAttribute('data-leaked')

    // An unreachable user content domain falls back to the script-less preview.
    await page.context().unroute(loader)
    await page.context().route(loader, route => route.abort())
    await viewer.getByRole('button', { name: 'Source', exact: true }).click()
    await expect(viewer.getByText('Showing a source excerpt.', { exact: false })).toBeVisible()
    await expect(viewer.locator('pre code')).not.toContainText('<h1>Interactive</h1>')
    await page.evaluate(() => {
      Object.defineProperty(navigator, 'clipboard', {
        value: { writeText: async () => { throw new DOMException('Denied', 'NotAllowedError') } },
      })
    })
    await viewer.getByRole('button', { name: 'Copy source' }).click()
    await expect(viewer.getByRole('status')).toContainText('Download the original for the full source')
    await viewer.getByRole('button', { name: 'Source', exact: true }).click()
    await expect(iframe).toHaveAttribute('sandbox', '', { timeout: 15000 })
    await expect(frame.getByRole('heading', { name: 'Interactive' })).toHaveCSS('color', 'rgb(0, 128, 0)')
    await expect(frame.locator('body')).not.toHaveAttribute('data-runs')
  }
})

test('structured documents preview as tables, formatted data, inert pages, and vector images', async ({ page, workspace, browserName }) => {
  test.setTimeout(60000)
  const { chat, publish } = await deliverableChat(workspace)
  const encode = (text: string) => new TextEncoder().encode(text)
  await publish('Quarterly figures', 'figures.csv', 'code', encode('Region,Revenue,Notes\nNorth,"1,200","Steady, ""strong"""\nSouth,950,"New\nstores"\n'))
  await publish('Launch draft', 'draft.html', 'code', encode('<p>Draft</p>'), 'launch', 1)
  await publish('Launch page', 'launch.html', 'code', encode([
    '<!doctype html><html><head><style><!-- /* reset */*{box-sizing:border-box} @property --p { syntax: \'<number>\'; inherits: true; initial-value: 0; } h1 { color: rgb(0, 128, 0) } @media (width < 100000px) { h1 { font-style: italic } } @media (width<100000px){h1{font-weight:700}}</style></head><body>',
    '<h1>Launch ready</h1><img alt="Tracker" src="https://example.test/pixel.png">',
    '<a href="https://example.test/escape">External link</a>',
    '<meta http-equiv="refresh" content="0;url=https://example.test/refresh">',
    '<script>parent.document.title = "escaped"; document.body.dataset.ran = "yes"</script>',
    '</body></html>',
  ].join('')), 'launch', 2)
  await publish('Run summary', 'summary.json', 'code', encode('{"status":"ready","checks":[1,2]}'))
  await publish('Architecture', 'architecture.svg', 'image', encode('<svg xmlns="http://www.w3.org/2000/svg" width="4096" height="2048"><rect width="4096" height="2048" fill="#2f855a"/></svg>'))
  await publish('Animated walkthrough', 'animated.gif', 'image', await readFile('tests/fixtures/artifacts/animated.gif'))
  let tracked = false
  await page.context().route('https://example.test/**', (route) => {
    tracked = true
    return route.fulfill({ status: 204 })
  })
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.getByRole('button', { name: 'Open Quarterly figures', exact: true }).click()
  const viewer = page.getByRole('dialog', { name: 'Deliverables viewer' })
  // A wide window shows the file beside the conversation, which stays usable; the button gives it everything.
  await expect(viewer).toHaveCSS('width', '540px')
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('A note while reading')
  await expect(message).toHaveValue('A note while reading')
  await message.fill('')
  const table = viewer.getByRole('table', { name: 'Quarterly figures' })
  await expect(table.getByRole('columnheader')).toHaveText(['Region', 'Revenue', 'Notes'])
  await expect(table.getByRole('row').nth(1).getByRole('cell')).toHaveText(['North', '1,200', 'Steady, "strong"'])
  await expect(table.getByRole('row').nth(2).getByRole('cell').nth(2)).toHaveText('New\nstores')
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-csv-table.png') })
  const tablePane = viewer.getByRole('region', { name: 'Table preview' })
  await table.evaluate(element => element.style.minWidth = '2200px')
  await tablePane.focus()
  await page.keyboard.press('ArrowRight')
  await expect.poll(() => tablePane.evaluate(element => element.scrollLeft)).toBeGreaterThan(0)
  await expect(table).toBeVisible()
  await viewer.getByRole('button', { name: 'Source', exact: true }).click()
  await expect(viewer.locator('pre')).toContainText('North,"1,200"')
  await expect(table).toBeHidden()

  await viewer.getByRole('button', { name: 'All deliverables', exact: true }).click()
  await viewer.getByRole('button', { name: 'Open Launch page', exact: true }).click()
  const frame = viewer.frameLocator('iframe[title="Launch page"]')
  await expect(frame.getByRole('heading', { name: 'Launch ready' })).toHaveCSS('color', 'rgb(0, 128, 0)')
  await expect(frame.getByRole('heading', { name: 'Launch ready' })).toHaveCSS('font-style', 'italic')
  await expect(frame.getByRole('heading', { name: 'Launch ready' })).toHaveCSS('font-weight', '700')
  await expect(viewer.locator('iframe')).toHaveAttribute('sandbox', '')
  expect(await frame.locator('body').evaluate(element => element.ownerDocument.compatMode)).toBe('CSS1Compat')
  await expect(frame.locator('body')).not.toHaveAttribute('data-ran', 'yes')
  expect(await page.title()).not.toBe('escaped')
  await expect(frame.getByText('External link', { exact: true })).not.toHaveAttribute('href')
  await frame.getByText('External link', { exact: true }).click()
  await expect(frame.getByRole('heading', { name: 'Launch ready' })).toBeVisible()
  expect(tracked).toBe(false)
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-html-page.png') })
  await viewer.getByRole('button', { name: 'Source', exact: true }).click()
  await expect(viewer.locator('pre')).toContainText('<h1>Launch ready</h1>')

  await page.setViewportSize({ width: 641, height: 768 })
  await expect(viewer.getByRole('combobox', { name: 'Version' })).toBeVisible()
  const title = viewer.getByRole('heading', { name: 'Launch page', exact: true })
  await expect(title).toBeVisible()
  expect(await title.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
  await expect(viewer.locator('header').getByText('launch.html')).toBeVisible()
  await page.setViewportSize({ width: 1440, height: 1000 })

  await page.evaluate(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: {
        writeText: async (value: string) => {
          if (document.body.dataset.copied)
            throw new DOMException('Denied', 'NotAllowedError')
          document.body.dataset.copied = value
        },
      },
    })
  })
  await viewer.getByRole('button', { name: 'Copy source' }).click()
  await expect(page.locator('body')).toHaveAttribute('data-copied', /<h1>Launch ready<\/h1>/)

  // Beside the conversation the workspace shows its own notice, once.
  await expect(page.locator('.toast')).toHaveText('Source copied.')
  await expect(viewer.getByRole('status')).toHaveCount(0)
  await viewer.getByRole('button', { name: 'Copy source' }).click()
  await expect(page.locator('.toast')).toContainText('Could not copy the source')

  await viewer.getByRole('button', { name: 'All deliverables', exact: true }).click()
  await viewer.getByRole('button', { name: 'Open Run summary', exact: true }).click()
  await expect(viewer.locator('pre')).toContainText('"status": "ready",\n  "checks": [')

  await viewer.getByRole('button', { name: 'All deliverables', exact: true }).click()
  await viewer.getByRole('button', { name: 'Open Architecture', exact: true }).click()
  const vector = viewer.getByRole('img', { name: 'Architecture', exact: true })
  await expect.poll(() => vector.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBe(4096)
  const nativeMenuAllowed = await vector.evaluate(image =>
    image.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 })),
  )
  expect(nativeMenuAllowed).toBe(true)
  await page.screenshot({ animations: 'disabled', path: test.info().outputPath('deliverables-svg.png') })

  // The gallery tile and the fullscreen button lose focus when they disappear.
  const zoom = viewer.getByLabel('Image zoom')
  await page.keyboard.press('+')
  await expect(zoom).toHaveText('150%')
  await viewer.getByRole('button', { name: 'Fullscreen preview' }).click()
  await expect(viewer.getByRole('button', { name: 'Exit fullscreen' })).toBeVisible()
  await page.keyboard.press('0')
  await page.keyboard.press('Escape')
  await expect(zoom).toHaveText('100%')
  await expect(zoom).toBeVisible()

  await page.setViewportSize({ width: 390, height: 844 })
  await viewer.getByRole('button', { name: 'Actual size' }).click()
  await expect.poll(async () => Math.round((await vector.boundingBox())!.width)).toBe(4096)
  await viewer.getByRole('button', { name: 'Fit image' }).click()

  if (browserName === 'chromium') {
    const session = await page.context().newCDPSession(page)
    const points = (distance: number, center = 195) => [
      { x: center - distance, y: 360, id: 1 },
      { x: center + distance, y: 360, id: 2 },
    ]
    // An asymmetric inward pinch must stay at fit even if the right pointer moves first.
    await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: points(50, 150) })
    await session.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: points(35, 105) })
    await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await expect(zoom).toHaveText('100%')
    await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: points(40) })
    await session.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: points(100) })
    await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await expect(zoom).toHaveText('250%')
    await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: 295, y: 360 }] })
    await session.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: 95, y: 360 }] })
    await session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    await expect(vector).toBeVisible()
    await expect.poll(async () => (await vector.boundingBox())?.x).toBeLessThan(-250)
    await viewer.getByRole('button', { name: 'Fit image' }).click()
    await session.detach()
  }

  await vector.dblclick()
  await expect(zoom).toHaveText('250%')
  await viewer.getByRole('button', { name: 'Fit image' }).click()
  await expect(zoom).toHaveText('100%')
  await viewer.getByRole('button', { name: 'Zoom in' }).click()
  await expect(zoom).toHaveText('150%')
  const zoomOut = viewer.getByRole('button', { name: 'Zoom out' })
  await zoomOut.click()
  await expect(zoomOut).toBeDisabled()
  await expect(zoom).toHaveText('100%')
  await page.keyboard.press('+')
  await expect(zoom).toHaveText('150%')
  await viewer.getByRole('button', { name: 'Actual size' }).click()
  await zoomOut.click()
  const zoomIn = viewer.getByRole('button', { name: 'Zoom in' })
  await zoomIn.click()
  await expect(zoomIn).toBeDisabled()
  await page.keyboard.press('0')
  await expect(zoom).toHaveText('100%')
  await viewer.getByRole('button', { name: 'View Animated walkthrough', exact: true }).click()
  await expect(zoom).toHaveText('100%')
  const animation = viewer.getByRole('img', { name: 'Animated walkthrough', exact: true })
  await expect.poll(() => animation.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBe(64)
  const firstFrame = await animation.screenshot()
  await expect.poll(async () => !(await animation.screenshot()).equals(firstFrame)).toBe(true)

  const thumb = viewer.getByRole('button', { name: 'View Animated walkthrough', exact: true })
  await thumb.focus()
  await page.keyboard.press('ArrowRight')
  await expect(thumb).not.toHaveAttribute('aria-current', 'true')
  await expect(viewer.locator('footer [aria-current=true]')).toBeFocused()
  await page.keyboard.press('ArrowLeft')
  await expect(thumb).toBeFocused()
  await expect(animation).toBeVisible()

  await animation.click()
  await expect(zoom).toBeHidden()
  await animation.dispatchEvent('error')
  await expect(viewer.getByRole('alert')).toContainText('Image preview unavailable')
  await expect(viewer.getByRole('link', { name: 'Download original' })).toBeVisible()
  await expect(viewer.getByRole('button', { name: 'Close viewer' })).toBeVisible()
})

test('actual size preserves the dimensions of a tall screenshot on a phone', async ({ page, workspace }) => {
  const { chat, publish } = await deliverableChat(workspace)
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="360" height="16000"><rect width="360" height="16000" fill="#2f855a"/></svg>'
  await publish('Tall screenshot', 'tall.svg', 'image', new TextEncoder().encode(svg))
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Open Tall screenshot' }).click()
  const viewer = page.getByRole('dialog', { name: 'Deliverables viewer' })
  const image = viewer.getByRole('img', { name: 'Tall screenshot' })
  await expect(image).toBeVisible()
  await viewer.getByRole('button', { name: 'Actual size' }).click()
  await expect.poll(async () => {
    const bounds = await image.boundingBox()
    return bounds && [Math.round(bounds.width), Math.round(bounds.height)]
  }).toEqual([360, 16000])

  // Pan to the bottom, then reveal more of the image without losing that region.
  for (let step = 0; step < 20; step++) {
    await page.mouse.move(195, 570)
    await page.mouse.down()
    await page.mouse.move(195, 140)
    await page.mouse.up()
  }

  const centerRow = () => image.evaluate((img) => {
    const bounds = img.getBoundingClientRect()
    const stage = img.parentElement!.getBoundingClientRect()
    return (stage.top + stage.height / 2 - bounds.top) / bounds.height * 16000
  })
  await expect.poll(centerRow).toBeGreaterThan(15500)
  for (const hidden of [true, false]) {
    await page.mouse.click(195, 350)
    await expect(viewer.locator('header')).toBeVisible({ visible: !hidden })
    await expect.poll(async () => Math.round((await image.boundingBox())!.height)).toBe(16000)
    await expect.poll(centerRow).toBeGreaterThan(15500)
  }
})

test('the active thumbnail stays visible after rotation and an immersive swipe', async ({ page, workspace }) => {
  const { chat, publish } = await deliverableChat(workspace)
  const svg = new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" width="320" height="160"/>')
  for (let n = 1; n <= 15; n++)
    await publish(`Sheet ${n}`, `sheet-${n}.svg`, 'image', svg)
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await page.getByRole('button', { name: 'Open Sheet 8', exact: true }).click()
  const viewer = page.getByRole('dialog', { name: 'Deliverables viewer' })
  const current = viewer.locator('footer [aria-current=true]')
  await expect(current).toHaveAccessibleName('View Sheet 8')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(current).toBeInViewport({ ratio: 0.99 })
  await viewer.getByRole('img', { name: 'Sheet 8' }).click()
  await expect(viewer.locator('footer')).toBeHidden()

  await page.mouse.move(300, 360)
  await page.mouse.down()
  await page.mouse.move(90, 360, { steps: 6 })
  await page.mouse.up()
  await expect(current).not.toHaveAccessibleName('View Sheet 8')
  await expect(current).toBeInViewport({ ratio: 0.99 })

  await page.mouse.move(190, 310)
  await page.mouse.down()
  await page.mouse.move(190, 520, { steps: 6 })
  await page.mouse.up()
  await expect(viewer).toBeHidden()
})

test('conversation sharing defaults to one day, includes every private revision and revokes anonymous access', async ({ page, browser, workspace }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  const { chat, publish } = await deliverableChat(workspace)
  await publish('Report draft', 'draft.txt', 'file', new TextEncoder().encode('First draft'), 'report', 1)
  await publish('Report final', 'final.txt', 'file', new TextEncoder().encode('Final report'), 'report', 2)
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const details = await openChatDetails(page)
  await page.route('**/share', route => route.fulfill({ status: 500, json: { error: 'The link could not be read.' } }), { times: 1 })
  await details.action('Share conversation').click()
  const dialog = page.getByRole('dialog', { name: 'Share conversation', exact: true })
  // A link that could not be read is not taken for none.
  await expect(dialog.getByRole('alert')).toHaveText('The link could not be read.')
  await expect(dialog.getByRole('button', { name: 'Create link', exact: true })).toHaveCount(0)
  await expect(dialog.getByRole('button', { name: '1 day', exact: true })).toHaveAttribute('aria-pressed', 'true')
  // Wrong hours take the focus that the button cannot keep.
  await dialog.getByRole('button', { name: 'Other', exact: true }).click()
  await dialog.getByRole('spinbutton').fill('721')
  await dialog.getByRole('button', { name: 'Retry', exact: true }).press('Enter')
  await expect(dialog.getByRole('spinbutton')).toBeFocused()
  await expect(dialog.getByRole('button', { name: 'Create link', exact: true })).toBeDisabled()
  await dialog.getByRole('button', { name: '1 day', exact: true }).click()
  await expect(dialog.getByRole('button', { name: '1 day', exact: true })).toHaveAttribute('aria-pressed', 'true')
  const create = dialog.getByRole('button', { name: 'Create link', exact: true })
  await expect(create).toBeEnabled()
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await page.screenshot({ path: test.info().outputPath('share-dialog.png'), animations: 'disabled' })
  await create.press('Enter')
  const link = dialog.getByRole('textbox', { name: 'Conversation public link' })
  await expect(link).toBeVisible()
  const replace = dialog.getByRole('button', { name: 'Replace link', exact: true })
  await expect(replace).toBeFocused()
  await expect(dialog.getByRole('status')).toHaveText('The link is ready.')
  const first = await link.inputValue()

  // Any other whole number of hours, up to 30 days.
  await dialog.getByRole('button', { name: 'Other', exact: true }).click()
  const hours = dialog.getByRole('spinbutton', { name: 'hours, from 1 to 720' })
  await hours.fill('721')
  await expect(replace).toBeDisabled()
  await hours.fill('36')
  for (const width of [320, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expect.poll(() => dialog.locator('.modal-inner').evaluate(element => element.scrollWidth - element.clientWidth)).toBe(0)
    // Every duration stays readable in full.
    await expect.poll(() => dialog.getByRole('group', { name: 'Expires after' }).locator('span').evaluateAll(labels => labels.filter(label => label.scrollWidth > label.clientWidth).length)).toBe(0)
  }

  await page.screenshot({ path: test.info().outputPath('share-dialog-phone.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 1280, height: 720 })
  // Nothing else acts on a link that is being replaced.
  const answer = Promise.withResolvers<void>()
  await page.route('**/share', async (route) => {
    expect(route.request().postDataJSON()).toMatchObject({ expiresInHours: 36 })
    await answer.promise
    await route.continue()
  }, { times: 1 })
  await replace.click()
  await expect(dialog.getByRole('button', { name: 'Replacing…', exact: true })).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Copy link', exact: true })).toBeDisabled()
  await expect(dialog.getByRole('button', { name: 'Revoke link', exact: true })).toBeDisabled()
  answer.resolve()
  await expect(link).not.toHaveValue(first)
  const ends = await page.evaluate(() => [-1, 0].map(minute => new Date(Date.now() + 36 * 3_600_000 + minute * 60_000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })))
  expect(ends.map(end => `Works until ${end}`)).toContain((await dialog.getByText('Works until').textContent())!.trim())
  await page.screenshot({ path: test.info().outputPath('share-dialog-link.png'), animations: 'disabled' })
  const url = await link.inputValue()
  const anonymous = await browser.newContext()
  try {
    const recipient = await anonymous.newPage()
    const response = await recipient.goto(url)
    expect(response!.headers()['x-robots-tag']).toContain('noindex')
    await expect(recipient.getByRole('link', { name: 'Report draft · v1' })).toBeVisible()
    await expect(recipient.getByRole('link', { name: 'Report final · v2' })).toBeVisible()
    const file = recipient.getByRole('link', { name: 'Report final · v2' })
    const fileUrl = (await file.getAttribute('href'))!
    expect(await (await anonymous.request.get(fileUrl)).text()).toBe('Final report')
    await recipient.screenshot({ path: test.info().outputPath('shared-conversation.png') })
    // An answer lost on the way leaves the link as the installation has it.
    await page.route('**/share', async (route) => {
      await route.fetch()
      await route.fulfill({ status: 500, json: { error: 'The answer was lost.' } })
    }, { times: 1 })
    await dialog.getByRole('button', { name: 'Revoke link', exact: true }).click()
    await expect(dialog.getByRole('alert')).toHaveText('The answer was lost.')
    await expect(link).toBeHidden()
    await expect(create).toBeFocused()
    expect((await anonymous.request.get(url)).status()).toBe(404)
    expect((await anonymous.request.get(fileUrl)).status()).toBe(404)
  }
  finally { await anonymous.close() }
})

test('owners can cancel, delete one file with its versions, select files and clear the rest', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const { chatId, publish } = await deliverableChat(workspace)
  const bytes = new TextEncoder().encode('Notes')
  const old = await publish('Notes', 'old.md', 'markdown', bytes)
  await publish('Revised', 'new.md', 'markdown', bytes, 'Notes', 2)
  for (const title of ['One', 'Two', 'Keep'])
    await publish(title, 'notes.md', 'markdown', bytes)
  const answer = `[Original notes](/api/chats/${chatId}/artifacts/${old.id})`
  workspace.service.store.event(chatId, 'item.completed', answer, {
    type: 'item.completed',
    item: { id: 'notes-link', type: 'agent_message', text: answer },
  })
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chatId}`))
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const link = page.getByRole('link', { name: 'Original notes' })
  await link.click()
  // Links can open a different conversation. Only the live Files panel can clear it.
  await button('All deliverables').click()
  await expect(button('Clear artifacts')).toHaveCount(0)
  await expect(button('Select files')).toHaveCount(0)
  await button('Close viewer').click()
  await link.click()
  await button('Delete file').click()
  await expect(page.getByText('All versions will be permanently deleted', { exact: false })).toBeVisible()
  await button('Cancel').click()
  await button('Delete file').click()
  await button('Delete permanently').click()
  await expect(button('Conversation panel')).toHaveAccessibleDescription(/Files: 3$/)
  await link.click()
  await expect(page.getByText('It may have been deleted.', { exact: false })).toBeVisible()
  await page.setViewportSize({ width: 390, height: 844 })
  await button('Conversation panel').click()
  await button('Files: 3').click()
  await button('Open the gallery').click()
  await button('Select files').click()
  for (const title of ['One', 'Two'])
    await page.getByRole('checkbox', { name: `Select ${title}` }).check()
  await button('Delete selected (2)').click()
  await button('Delete permanently').click()
  await button('Conversation panel').click()
  await button('Files: 1').click()
  await button('Open the gallery').click()
  await expect(page.getByRole('dialog', { name: 'Deliverables viewer' }).getByRole('button', { name: 'Open Keep', exact: true })).toBeVisible()
  await button('Clear artifacts').click()
  await button('Delete permanently').click()
  await expect(page.getByRole('dialog', { name: 'Deliverables viewer' })).toBeHidden()
  await page.reload()
  await expect(link).toBeVisible()
  expect(await workspace.api(`/api/chats/${chatId}/artifacts`)).toEqual([])
})

test('inline artifact loads and failures leave the following text in place', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const { chatId, publish } = await deliverableChat(workspace)
  const photo = await publish('Image', 'image.png', 'image', await readFile('tests/fixtures/artifacts/thumbnail.png'))
  const video = await publish('Clip', 'video.mp4', 'video', await readFile('tests/fixtures/artifacts/walkthrough.mp4'))
  const broken = {
    ...photo,
    id: randomUUID(),
    key: 'portrait',
    width: 900,
    height: 1200,
  }
  workspace.service.store.insertArtifact(broken)
  const answer = `![Photo](artifact:${photo.id})\n\n![Movie](artifact:${video.id})\n\n![Portrait](artifact:${broken.id})\n\nNext paragraph`
  workspace.service.store.event(chatId, 'item.completed', answer, {
    type: 'item.completed',
    item: { id: 'preview-layout', type: 'agent_message', text: answer },
  })

  await useRelayForHttpMocks(page)
  const gate = Promise.withResolvers<void>()
  await page.route(`**/chats/${chatId}/artifacts/*`, async (route) => {
    await gate.promise
    await route.continue()
  })

  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  // The held images are part of the page's load, which would never end.
  await page.goto(workspacePath(`/chats/${chatId}`), { waitUntil: 'domcontentloaded' })
  const message = page.locator('.chat-message .markdown').filter({ hasText: 'Next paragraph' })
  const frames = message.locator('.artifact-frame')
  const videoFrame = frames.nth(1)
  const openVideo = videoFrame.getByRole('link', { name: 'Open video · Movie' })
  const layout = () => message.evaluate((root) => {
    const top = root.getBoundingClientRect().top
    return Array.from(root.querySelectorAll('.artifact-frame, p:last-child'), (element) => {
      const box = element.getBoundingClientRect()
      return { top: box.top - top, height: box.height, width: box.width }
    })
  })

  try {
    await expect(frames.locator('[role=status]')).toHaveCount(3)
    // A keyboard play request during buffering must leave the viewer available.
    await videoFrame.locator('video').dispatchEvent('play')
    await expect(openVideo).toBeVisible()
    expect(await openVideo.evaluate(link => link.getAnimations().length)).toBe(0)
    const before = await layout()
    expect(before[0]!.height / before[0]!.width).toBeCloseTo(9 / 16)
    expect(before[2]!.height / before[2]!.width).toBeCloseTo(4 / 3)
    // Lazy loading may defer the load event until the image enters the viewport.
    await frames.first().scrollIntoViewIfNeeded()
    gate.resolve()
    await expect(frames.first()).toHaveAttribute('data-state', 'ready')
    await frames.last().scrollIntoViewIfNeeded()
    await expect(frames.last()).toHaveAttribute('data-state', 'error')
    await expect(frames.locator('[role=status]')).toHaveCount(0)
    await expect(openVideo).toBeVisible()
    expect(await layout()).toEqual(before)
    const player = videoFrame.locator('video')
    await player.dispatchEvent('playing')
    await expect(openVideo).toBeHidden()
    await player.dispatchEvent('pause')
    await expect(openVideo).toBeVisible()
    await player.dispatchEvent('error')
    await expect(videoFrame.getByRole('link', { name: 'Preview unavailable · Open Movie' })).toBeVisible()
    expect(await layout()).toEqual(before)
  }
  finally {
    gate.resolve()
  }
})

test('expanding a reply table during loading keeps artifact previews interactive', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const { chatId, publish } = await deliverableChat(workspace)
  const photo = await publish('Image', 'image.png', 'image', await readFile('tests/fixtures/artifacts/thumbnail.png'))
  const video = await publish('Clip', 'video.mp4', 'video', await readFile('tests/fixtures/artifacts/walkthrough.mp4'))
  const answer = `| Photo | Clip | A | B |\n| --- | --- | --- | --- |\n| ![Photo](artifact:${photo.id}) | ![Movie](artifact:${video.id}) | 1 | 2 |`
  workspace.service.store.event(chatId, 'item.completed', answer, {
    type: 'item.completed',
    item: { id: 'preview-table', type: 'agent_message', text: answer },
  })

  await useRelayForHttpMocks(page)
  let gate = Promise.withResolvers<void>()
  await page.route(`**/chats/${chatId}/artifacts/*`, async (route) => {
    await gate.promise
    await route.continue()
  })

  const dialog = page.getByRole('dialog', { name: 'Expanded table' })
  try {
    await page.goto(workspacePath('/'))
    await authenticateWorkspace(page)
    // The held images are part of the page's load, which would never end.
    await page.goto(workspacePath(`/chats/${chatId}`), { waitUntil: 'domcontentloaded' })
    await page.getByRole('button', { name: 'Expand table' }).click()
    await expect(dialog.locator('.artifact-loader')).toHaveCount(2)
  }
  finally {
    gate.resolve()
  }

  await expect(dialog.locator('.artifact-frame[data-state="ready"]')).toHaveCount(2)
  const player = dialog.locator('video')
  const open = dialog.getByRole('link', { name: 'Open video · Movie' })
  await player.dispatchEvent('playing')
  await expect(open).toBeHidden()
  await player.dispatchEvent('pause')
  await expect(open).toBeVisible()
  await player.dispatchEvent('error')
  await expect(dialog.getByRole('link', { name: 'Preview unavailable · Open Movie' })).toBeVisible()
  await dialog.getByRole('button', { name: 'Close table' }).click()
  await expect(page.locator('dialog.reply-overlay')).toHaveCount(0)
  const grid = page.locator('.chat-message .reply-grid')
  await expect(grid.locator('.artifact-frame[data-state="ready"]')).toHaveCount(2)

  // A new player still needs metadata when the inline player is already ready.
  gate = Promise.withResolvers<void>()
  try {
    await grid.getByRole('button', { name: 'Expand table' }).click()
    await expect(dialog.getByRole('status', { name: 'Loading Movie' })).toBeVisible()
  }
  finally {
    gate.resolve()
  }

  await expect(dialog.locator('.artifact-frame[data-state="ready"]')).toHaveCount(2)
  await dialog.getByRole('button', { name: 'Close table' }).click()
  await expect(page.locator('dialog.reply-overlay')).toHaveCount(0)

  await grid.evaluate(element => element.style.width = '340px')
  await grid.locator('img').dispatchEvent('error')
  await grid.locator('video').dispatchEvent('error')
  await expect(grid.locator('.artifact-preview-error .underline')).toBeVisible()
  await expect(grid.getByRole('link', { name: 'Preview unavailable · Open Movie' }).locator('i')).toBeVisible()
})

test('agent Markdown embeds scoped versions and replaces inaccessible images', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const { chatId, publish } = await deliverableChat(workspace)
  const bytes = await readFile('tests/fixtures/artifacts/thumbnail.png')
  const first = await publish('Original', 'original.png', 'image', bytes)
  await publish('Updated', 'new.png', 'image', bytes, first.key, 2)
  const clip = await publish('Video', 'clip.mp4', 'video', await readFile('tests/fixtures/artifacts/walkthrough.mp4'))
  const report = await publish('Report', 'report.HTM', 'code', new TextEncoder().encode('<p>Initial value</p><script>document.body.innerText="Changed"</script>'))
  const broken = await publish('Unreadable', 'broken.png', 'image', new Uint8Array([0]))
  const otherChat = await workspace.api('/api/chats', 'POST', {})
  const foreign = {
    ...first,
    chatId: otherChat.id,
    id: randomUUID(),
    title: 'Private title',
  }
  workspace.service.store.insertArtifact(foreign)
  const requests: string[] = []
  page.on('request', request => requests.push(request.url()))
  const external = 'https://github.com/user-attachments/assets/private'
  await page.context().route(external, route => route.fulfill({ status: 404 }))
  const answer = [
    `![Before & after](artifact:${first.id})`,
    `![Values](artifact:${report.id})`,
    `![Walkthrough](artifact:${clip.id})`,
    `![Legacy](/api/chats/${chatId}/artifacts/${first.id})`,
    `![Wrong chat](/api/chats/${otherChat.id}/artifacts/${first.id})`,
    `![Corrupt](artifact:${broken.id})`,
    `![Foreign](artifact:${foreign.id})`,
    `![Invalid](artifact:../${first.id})`,
    `![Wrong installation](/api/installations/other/api/chats/${chatId}/artifacts/${first.id})`,
    `![Private screenshot](${external})`,
    `\`![Example](artifact:${first.id})\``,
  ].join('\n\n')
  workspace.service.store.event(chatId, 'item.completed', answer, {
    type: 'item.completed',
    item: { id: 'embedded-files', type: 'agent_message', text: answer },
  })
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chatId}`))
  const message = page.locator('.chat-message .markdown').filter({ hasText: 'Foreign' })
  const image = message.getByRole('img', { name: 'Before & after' })
  await expect(image).toHaveAttribute('src', `/api/installations/${workspace.installationId}/api/chats/${chatId}/artifacts/${first.id}`)
  await expect(message.getByRole('img', { name: 'Legacy' })).toHaveAttribute('src', `/api/installations/${workspace.installationId}/api/chats/${chatId}/artifacts/${first.id}`)
  await image.scrollIntoViewIfNeeded()
  await expect.poll(() => image.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0)
  await expect(message.getByRole('link', { name: 'Private screenshot' })).toHaveAttribute('href', external)
  await expect(message.locator('code')).toHaveText(`![Example](artifact:${first.id})`)
  for (const label of ['Foreign', 'Invalid', 'Wrong chat', 'Wrong installation'])
    await expect(message.getByText(`${label} · File unavailable`, { exact: true })).toBeVisible()
  expect(requests.filter(url => url.includes(foreign.id) || url.includes('/installations/other/'))).toEqual([])
  await expect(message).not.toContainText(foreign.title)

  await expect(message.getByRole('link', { name: 'Preview unavailable · Open Corrupt' })).toBeVisible()
  const inline = message.locator('cairn-html-preview')
  await inline.scrollIntoViewIfNeeded()
  await expect(inline.frameLocator('iframe').locator('body')).toHaveText('Initial value')
  await expect(inline.getByRole('button')).toHaveCount(0)
  await expect(inline.locator('iframe')).toHaveCSS('filter', 'none')
  const video = message.locator('video[controls]')
  await expect(video).toBeVisible()
  // The next render after deleting the image should retry this video even
  // if the discarded element reported a late load error.
  await video.evaluate((element) => {
    element.remove()
    element.dispatchEvent(new Event('error'))
  })

  await image.click()
  await expect(page.getByRole('dialog').getByRole('img', { name: 'Original' })).toBeVisible()
  await page.getByRole('button', { name: 'Delete file', exact: true }).click()
  await page.getByRole('button', { name: 'Delete permanently' }).click()
  await expect(message.getByText('Before & after · File unavailable')).toBeVisible()
  await expect(image).toHaveCount(0)

  await expect(video).toBeVisible()
  await expect.poll(() => video.evaluate((element: HTMLVideoElement) => element.readyState)).toBeGreaterThan(0)
  // A decoder error after loadedmetadata may already have replaced the video
  // with its fallback. Dispatch only if the preview is still mounted.
  await message.evaluate(root => root.querySelector('video[controls]')?.dispatchEvent(new Event('error')))
  await message.getByRole('link', { name: 'Preview unavailable · Open Walkthrough' }).click()
  await expect(page.getByRole('dialog').locator('video')).toBeVisible()
  await page.getByRole('button', { name: 'Close viewer' }).click()
})

test('Live sessions explain an unconfigured Beacon without opening a preview', async ({ page, workspace }) => {
  const { chat } = await deliverableChat(workspace)
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const details = await openChatDetails(page)
  await details.action('Live sessions').click()
  const dialog = page.getByRole('dialog', { name: 'Live sessions', exact: true })
  await expect(dialog).toContainText('Live is unavailable on this Beacon')
  await expect(dialog.getByRole('button', { name: 'Open' })).toHaveCount(0)
})

test('Live owner opens, explicitly shares, revokes and stops a preview', async ({ page, workspace }) => {
  const { chat } = await deliverableChat(workspace)
  const id = 'a'.repeat(32)
  const entry = `https://${id}.live.example/_live/enter`
  const actions: string[] = []
  let shared = false
  let stopped = false

  await useRelayForHttpMocks(page)
  await page.context().route(`${entry}*`, route => route.fulfill({ body: 'Test preview', contentType: 'text/html' }))
  await page.route(`**/api/chats/${chat.id}/live`, (route) => {
    const { action, chatId, id: selected } = route.request().postDataJSON()
    expect(chatId).toBe(chat.id)
    if (action !== 'list')
      expect(selected).toBe(id)
    actions.push(action)
    if (action === 'list') {
      const session = {
        id,
        title: 'Dashboard',
        kind: 'web',
        remaining: 100,
        ready: true,
        controlled: false,
        shared,
      }
      return route.fulfill({ json: { sessions: stopped ? [] : [session] } })
    }

    if (action === 'share' || action === 'open') {
      shared = action === 'share'
      return route.fulfill({ json: { url: `${entry}#${action}` } })
    }

    if (action === 'revoke')
      shared = false
    if (action === 'stop')
      stopped = true
    return route.fulfill({ json: { ok: true } })
  })

  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const details = await openChatDetails(page)
  await details.action('Live sessions').click()
  const dialog = page.getByRole('dialog', { name: 'Live sessions', exact: true })
  const click = (name: string) => dialog.getByRole('button', { name, exact: true }).click()
  const opened = page.context().waitForEvent('page')
  await click('Open')
  const preview = await opened
  await expect(preview).toHaveURL(`${entry}#open`)
  await expect(preview.getByText('Test preview')).toBeVisible()
  await preview.close()
  await click('Share')
  await expect(dialog.getByText(/Anyone with the link/)).toBeVisible()
  expect(actions).toEqual(['list', 'open'])
  await click('Create single-use link')
  await expect(dialog.getByRole('textbox')).toHaveValue(`${entry}#share`)
  await click('Revoke access')
  await expect(dialog.getByRole('textbox')).toHaveCount(0)
  await click('Stop')
  await expect(dialog).toContainText('Ask the agent')
  expect(actions).toEqual(['list', 'open', 'share', 'list', 'revoke', 'list', 'stop', 'list'])
})

test('thumbnails leave large originals unfetched until selected', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const { chat, publish } = await deliverableChat(workspace)
  const encode = (text: string) => new TextEncoder().encode(text)
  await publish('Notes', 'notes.md', 'markdown', encode('# Travel notes'))
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="320"><!--${'x'.repeat(256 * 1024)}--></svg>`
  const large = await publish('Map', 'map.svg', 'image', encode(svg))
  const originals: string[] = []
  page.on('request', (request) => {
    const url = new URL(request.url())
    if (url.pathname.endsWith(`/artifacts/${large.id}`) && !url.searchParams.has('preview'))
      originals.push(url.pathname)
  })

  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await page.getByRole('button', { name: 'Open Notes', exact: true }).click()
  const viewer = page.getByRole('dialog', { name: 'Deliverables viewer' })
  await expect(viewer.getByRole('heading', { name: 'Travel notes' })).toBeVisible()
  await expect(viewer.getByRole('button', { name: 'View Map' })).toHaveText('svg')
  await viewer.getByRole('button', { name: 'All deliverables' }).click()
  const map = viewer.getByRole('button', { name: 'Open Map' })
  await expect(map).toBeVisible()
  await expect(map.locator('img')).toHaveCount(0)
  expect(originals).toHaveLength(0)
  await map.click()
  await expect.poll(() => originals.length).toBeGreaterThan(0)
  await expect(viewer.getByRole('img', { name: 'Map' })).toBeVisible()
})

test('a file beside the conversation leaves its shortcuts, its files and its panel usable', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const { chat, publish } = await deliverableChat(workspace)
  const encode = (text: string) => new TextEncoder().encode(text)
  await publish('First notes', 'first.md', 'markdown', encode('# First'))
  await publish('Second notes', 'second.md', 'markdown', encode('# Second'))
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const first = page.getByRole('main').getByRole('button', { name: 'Open First notes', exact: true })
  await first.click()
  const viewer = page.getByRole('dialog', { name: 'Deliverables viewer' })
  await expect(viewer.getByRole('heading', { name: 'First', exact: true })).toBeVisible()

  // A bar that comes above the workspace, like the command of a new installation, stays readable.
  const top = async () => (await viewer.boundingBox())!.y
  const before = await top()
  await page.evaluate(() => document.querySelector('.shell')!.insertAdjacentHTML('beforebegin', '<div id="bar" style="height: 180px; flex-shrink: 0"></div>'))
  await expect.poll(top).toBe(before + 180)
  await page.evaluate(() => document.querySelector('#bar')!.remove())
  await expect.poll(top).toBe(before)

  // Another file chosen in the viewer does not keep the first from opening again.
  await viewer.getByRole('button', { name: 'All deliverables', exact: true }).click()
  await viewer.getByRole('button', { name: 'Open Second notes', exact: true }).click()
  await expect(viewer.getByRole('heading', { name: 'Second', exact: true })).toBeVisible()
  await first.click()
  await expect(viewer.getByRole('heading', { name: 'First', exact: true })).toBeVisible()

  await page.keyboard.press('?')
  const shortcuts = page.getByRole('dialog', { name: 'Keyboard shortcuts' })
  await expect(shortcuts).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(shortcuts).toHaveCount(0)
  await viewer.press('Escape')
  await expect(viewer).toHaveCount(0)

  // Opened from the panel, whose place it takes: closing gives both back.
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  const panel = page.getByRole('complementary', { name: 'Conversation panel' })
  await panel.getByRole('button', { name: 'Files: 2', exact: true }).click()
  const row = panel.getByRole('button', { name: /^first.md/ })
  await row.press('Enter')
  await expect(viewer).toBeVisible()
  await expect(panel).toBeHidden()
  await viewer.getByRole('button', { name: 'Close', exact: false }).first().press('Enter')
  await expect(viewer).toHaveCount(0)
  await expect(panel).toBeVisible()
  await expect(row).toBeFocused()

  // Pausing disables the action while it is saved, then gives the keyboard its place back.
  await panel.getByRole('button', { name: 'Overview', exact: true }).click()
  await panel.getByRole('button', { name: 'Pause the queue', exact: true }).press('Enter')
  const resume = panel.getByRole('button', { name: 'Resume the queue', exact: true })
  await expect(resume).toBeFocused()
  await resume.press('Enter')
  await expect(panel.getByRole('button', { name: 'Pause the queue', exact: true })).toBeFocused()

  workspace.service.store.event(chat.id, 'item.completed', '', {
    type: 'item.completed',
    item: {
      id: 'reviewer',
      type: 'subagent',
      name: 'Accessibility reviewer',
      status: 'completed',
    },
  })
  await first.click()
  await expect(viewer).toBeVisible()
  const team = page.getByTestId('subagent-team')
  await team.getByRole('button', { name: /^1 subagent/ }).click()
  await team.getByRole('button', { name: /Accessibility reviewer/ }).click()
  await team.getByRole('button', { name: 'Open full activity', exact: true }).click()
  await expect(viewer).toHaveCount(0)
  const activity = page.getByRole('complementary', { name: 'Subagent activity' })
  await expect(activity).toBeVisible()

  // Nothing stays reachable under a file, and the panel button brings back what it covered.
  await first.click()
  await expect(viewer).toBeVisible()
  await expect(activity).toBeHidden()
  await page.getByRole('button', { name: 'Conversation panel', exact: true }).click()
  await expect(viewer).toHaveCount(0)
  await expect(activity).toBeVisible()

  // A passage asked about while a file covers the side questions brings them forward.
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'Review it again. fixture:chat-hang' })
  try {
    // The first reply, on screen: the new one arrives below it, where the feed keeps no row.
    const passage = page.locator('.activity-message .markdown p').filter({ hasText: 'I’ll trace the component boundaries' }).first()
    const ask = page.getByRole('button', { name: 'Ask about selection' })
    await expect.poll(async () => (await workspace.api(`/api/chats/${chat.id}`)).canAskSideQuestion).toBe(true)
    await passage.scrollIntoViewIfNeeded()
    await passage.evaluate(paragraph => document.getSelection()!.selectAllChildren(paragraph))
    await ask.click()
    const questions = page.getByRole('dialog', { name: 'Side questions' })
    await expect(questions).toBeVisible()

    await first.click()
    await expect(viewer).toBeVisible()
    await expect(questions).toBeHidden()

    // Too narrow for both, the window shows the file alone.
    await page.setViewportSize({ width: 1100, height: 1000 })
    await expect(viewer).toBeVisible()
    await expect(questions).toHaveCount(0)
    await expect(viewer.getByRole('heading', { name: 'First', exact: true })).toBeVisible()
    await page.setViewportSize({ width: 1440, height: 1000 })
    await expect(viewer).toBeVisible()
    await passage.scrollIntoViewIfNeeded()
    await passage.evaluate(paragraph => document.getSelection()!.selectAllChildren(paragraph))
    await ask.click()
    await expect(viewer).toHaveCount(0)
    await expect(questions).toBeVisible()
    await expect(questions.getByRole('textbox')).toBeFocused()
  }
  finally {
    await workspace.api(`/api/chats/${chat.id}/stop`, 'POST', {})
  }
})

test('a file deleted elsewhere leaves its place without disturbing the message being written', async ({ page, workspace }) => {
  test.setTimeout(60000)
  const { chat, publish } = await deliverableChat(workspace)
  const notes = await publish('First notes', 'first.md', 'markdown', new TextEncoder().encode('# First'))
  await publish('Second notes', 'second.md', 'markdown', new TextEncoder().encode('# Second'))
  await page.goto(workspacePath('/'))
  await authenticateWorkspace(page)
  await page.setViewportSize({ width: 1440, height: 1000 })
  await page.goto(workspacePath(`/chats/${chat.id}`))
  await page.getByRole('main').getByRole('button', { name: 'Open First notes', exact: true }).click()
  const viewer = page.getByRole('dialog', { name: 'Deliverables viewer' })
  await expect(viewer.getByRole('heading', { name: 'First', exact: true })).toBeVisible()

  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.click()
  await page.keyboard.type('Before')
  await workspace.api(`/api/chats/${chat.id}/delete-artifacts`, 'POST', { chatId: chat.id, latestArtifactIds: [notes.id] })
  await expect(viewer).toHaveCount(0)
  await expect(message).toBeFocused()
  await page.keyboard.type(' and after')
  await expect(message).toHaveValue('Before and after')
})
