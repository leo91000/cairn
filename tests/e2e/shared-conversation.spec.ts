import type { Page } from '@playwright/test'
import type { Deliverable } from '../../packages/contracts/artifacts'
import { randomUUID } from 'node:crypto'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import process from 'node:process'
import { setTimeout as delay } from 'node:timers/promises'
import { expect, test } from '@playwright/test'
import { beaconJourneyFixture } from './beacon-journey-fixture'
import { executeBeaconSql } from './beacon-relay-fixture'
import { NativeFixture } from './native-fixture'

interface SharedJourney {
  owner: Page
  chatId: string
  link: string
  reply: (text: string) => void
  ask: (text: string) => void
  publish: (file: Pick<Deliverable, 'title' | 'name' | 'kind' | 'mediaType'> & Partial<Deliverable>, bytes: Uint8Array) => Promise<Deliverable>
  publicLink: (id: string) => Promise<string>
  share: () => Promise<string>
  revoke: () => Promise<void>
}

/** An owner's conversation behind a real Beacon, with its user content origin and one conversation link. */
async function withSharedConversation(owner: Page, title: string, use: (journey: SharedJourney) => Promise<void>) {
  // Chromium and WebKit projects may run at once locally, and so may the tests of this file.
  const port = (test.info().project.name.includes('webkit') ? 4480 : 4460) + test.info().parallelIndex % 10
  const url = `http://localhost:${port}`
  const database = new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!)
  const schema = `shared_${randomUUID().replaceAll('-', '')}`
  const isolated = new URL(database)
  isolated.searchParams.set('options', `-c search_path=${schema}`)
  executeBeaconSql(database, `CREATE SCHEMA ${schema}`)
  const fixture = await beaconJourneyFixture(url, 'cairn-shared-')
  const { root } = fixture
  try {
    await fixture.startBeacon({
      CAIRN_BEACON_DATABASE_URL: isolated.toString(),
      CAIRN_BEACON_USERCONTENT_ORIGIN: `http://127.0.0.1:${port}`,
    })
    await fixture.signIn(owner, `owner-${Date.now()}@example.test`)
    await owner.getByRole('button', { name: 'Add an installation', exact: true }).click()
    const code = await owner.getByLabel('Installation claim code').inputValue()
    await Promise.all([mkdir(join(root, 'data', 'artifacts'), { recursive: true }), mkdir(join(root, 'home'), { recursive: true })])
    const seed = new NativeFixture({ dataDir: join(root, 'data'), home: join(root, 'home'), workspaceRoots: [root] })
    await fixture.startInstallation(owner, {
      DATA_DIR: join(root, 'data'),
      AGENT_HOME: join(root, 'home'),
      WORKSPACE_ROOTS: root,
      WORKER_ENABLED: 'false',
      CODEX_BIN: resolve('tests/fixtures/codex.mjs'),
      NODE_ENV: 'test',
      PORT: '0',
      CAIRN_BEACON_ORIGIN: url,
      CAIRN_INSTALLATION_CLAIM_CODE: code,
      CAIRN_INSTALLATION_NAME: 'Home',
    }, 1)
    const session = await (await owner.request.get(`${url}/api/account/session`)).json()
    const api = `${url}/api/installations/${session.installations[0].id}/api`
    const headers = { 'origin': url, 'x-csrf-token': session.csrf }
    const created = await owner.request.post(`${api}/chats`, { headers, data: {} })
    expect(created.ok()).toBe(true)
    const chatId: string = (await created.json()).id
    seed.chatRun(chatId, title)
    seed.store.put('chats', { id: chatId, title })

    const share = async () => {
      const response = await owner.request.put(`${api}/chats/${chatId}/share`, { headers, data: { expiresInHours: 24 } })
      expect(response.ok()).toBe(true)
      return (await response.json()).publicUrl as string
    }

    await use({
      owner,
      chatId,
      link: await share(),
      reply: text => seed.store.event(chatId, 'item.completed', text, {
        type: 'item.completed',
        item: { id: randomUUID(), type: 'agent_message', text },
      }),
      ask: text => seed.store.event(chatId, 'chat.user', text),
      publish: async (file, bytes) => {
        const item: Deliverable = {
          id: randomUUID(),
          chatId,
          messageId: null,
          key: file.name,
          version: 1,
          size: bytes.length,
          createdAt: Date.now(),
          url: '',
          group: '',
          previewStatus: 'none',
          visibility: 'private',
          ...file,
        }
        await writeFile(join(root, 'data', 'artifacts', item.id), bytes)
        seed.store.insertArtifact(item)
        return item
      },
      publicLink: async (id) => {
        const response = await owner.request.put(`${api}/chats/${chatId}/artifacts/${id}/visibility`, { headers, data: { visibility: 'public' } })
        expect(response.ok()).toBe(true)
        return (await response.json()).publicUrl as string
      },
      share,
      revoke: async () => {
        expect((await owner.request.delete(`${api}/chats/${chatId}/share`, { headers, data: {} })).ok()).toBe(true)
      },
    })
  }
  finally {
    await fixture.close()
    executeBeaconSql(database, `DROP SCHEMA ${schema} CASCADE`)
  }
}

test('a conversation link shows the conversation as Cairn does, without the reader\'s session', async ({ page: owner, browser }) => {
  test.setTimeout(120_000)
  await withSharedConversation(owner, 'Plan the spring launch', async ({
    chatId,
    link,
    ask,
    reply,
    publish,
    publicLink,
    revoke,
  }) => {
    const chart = await publish({
      title: 'Mobile preview',
      name: 'mobile.png',
      kind: 'image',
      mediaType: 'image/png',
      width: 390,
      height: 844,
    }, await readFile('docs/screenshots/chat-questions/questions-mobile-dark.png'))
    const report = await publish({
      title: 'Launch report',
      name: 'report.md',
      kind: 'markdown',
      mediaType: 'text/markdown',
      excerpt: '# Launch report',
    }, new TextEncoder().encode('# Launch report\n\nEverything is **ready**.\n'))
    const prototype = await publish({
      title: 'Seat simulator',
      name: 'seats.html',
      kind: 'code',
      mediaType: 'text/html',
    }, new TextEncoder().encode('<!doctype html><style>body{font:16px sans-serif;padding:24px}</style><h1>Seat simulator</h1><p id="out">Static</p><form><button>Book</button></form><script>const out = document.getElementById("out"); out.textContent = "Running " + self.origin; document.querySelector("form").onsubmit = (event) => { event.preventDefault(); out.textContent = "Booked" }</script>'))
    await publish({
      title: 'Printable plan',
      name: 'plan.pdf',
      kind: 'pdf',
      mediaType: 'application/pdf',
    }, await readFile('tests/fixtures/artifacts/review.pdf'))
    ask('Can you prepare the spring launch?\nKeep it short.')
    reply([
      '## Launch plan',
      '',
      'Everything ships on **Tuesday**, in three steps.',
      '',
      '| Step | Owner | Date |',
      '| --- | --- | --- |',
      '| Freeze | Ana | 3 March |',
      '| Release | Tom | 5 March |',
      '',
      '```ts',
      'export const launch = { day: \'Tuesday\' }',
      '```',
      '',
      '```mermaid',
      'graph LR',
      '  Freeze --> Release --> Announce',
      `  click Release "${new URL(link).origin}/api/chats/${chatId}/artifacts/${report.id}"`,
      '```',
      '',
      `![Mobile preview](artifact:${chart.id})`,
      '',
      `![Seat simulator](artifact:${prototype.id})`,
      '',
      `![Public chart](${await publicLink(chart.id)})`,
      '',
      `[Read the draft](/api/chats/${chatId}/artifacts/${randomUUID()})`,
      '',
      `[Read the report](/api/chats/${chatId}/artifacts/${report.id})`,
      '',
      '<img src="x" onerror="window.injected = true"><script>window.injected = true</script>',
    ].join('\n'))

    // The reader is signed in to Cairn: the page must neither use nor reach that session.
    const page = await owner.context().newPage()
    const sent: string[] = []
    page.on('request', request => void request.allHeaders().then((headers) => {
      if (headers.cookie)
        sent.push(request.url())
    }))
    await page.setViewportSize({ width: 1280, height: 900 })
    const response = await page.goto(link)
    expect(response!.headers()['content-security-policy']).toContain('sandbox allow-scripts')
    expect(response!.headers()['x-robots-tag']).toContain('noindex')
    await expect(page.getByRole('heading', { name: 'Plan the spring launch', level: 1 })).toBeVisible()
    await expect(page).toHaveTitle('Plan the spring launch · Cairn')
    await expect(page.getByText('Link expires')).toBeVisible()
    await expect(page.locator('.user-bubble')).toContainText('Keep it short.')
    await expect(page.getByRole('heading', { name: 'Launch plan' })).toBeVisible()
    await expect(page.getByRole('cell', { name: 'Ana' })).toBeVisible()
    await expect(page.locator('.reply-code .hljs-keyword').first()).toHaveText('export')
    await expect(page.locator('figure.diagram svg').first()).toBeVisible()
    await page.screenshot({ path: test.info().outputPath('shared-top.png'), animations: 'disabled' })
    const image = page.getByRole('img', { name: 'Mobile preview' })
    await image.scrollIntoViewIfNeeded()
    await expect.poll(() => image.evaluate((element: HTMLImageElement) => element.naturalWidth)).toBeGreaterThan(0)

    const published = page.getByRole('img', { name: 'Public chart' })
    await expect.poll(() => published.evaluate((element: HTMLImageElement) => element.naturalWidth)).toBeGreaterThan(0)

    // Nothing in the conversation runs, and the page has no origin of its own to reach Cairn from.
    expect(await page.evaluate(() => ({ origin: globalThis.origin, injected: 'injected' in window }))).toEqual({ origin: 'null', injected: false })
    expect(sent.filter(url => url !== link)).toEqual([])

    // An HTML page runs in place, on the user content origin.
    await page.getByRole('button', { name: 'Play HTML preview' }).click()
    const running = page.frameLocator('iframe.live')
    await expect(running.getByText('Running null')).toBeVisible()
    await running.getByRole('button', { name: 'Book' }).click()
    await expect(running.getByText('Booked')).toBeVisible()

    // An expanded diagram leads to the files of the link too.
    await page.getByRole('button', { name: 'Open diagram' }).click()
    const drawing = page.getByRole('dialog').locator('a[href]').first()
    await expect(drawing).toHaveAttribute('href', `${link}/artifacts/${report.id}`)
    await page.keyboard.press('Escape')

    // A file the link does not publish says so in place.
    await page.getByRole('link', { name: 'Read the draft' }).click()
    await expect(page.getByText('This file is no longer available.')).toBeVisible()

    // A file named by its private address opens here, read only.
    await page.getByRole('link', { name: 'Read the report' }).click()
    const viewer = page.getByRole('dialog', { name: 'Deliverables viewer' })
    await expect(viewer.getByText('Everything is ready.')).toBeVisible()
    await expect(viewer.getByRole('link', { name: 'Download original' })).toHaveAttribute('href', `${link}/artifacts/${report.id}?download=1`)
    await expect(viewer.getByRole('button', { name: /Share|Delete/ })).toHaveCount(0)
    // A refused download leaves the page as it is.
    await page.context().route('**/artifacts/*?download=1', route => route.fulfill({ status: 503, body: 'Installation busy' }), { times: 1 })
    const refused = page.context().waitForEvent('page')
    await viewer.getByRole('link', { name: 'Download original' }).click()
    await (await refused).close()
    await expect(viewer).toBeVisible()
    await viewer.getByRole('button', { name: 'Close viewer' }).click()

    // Copying and the PDF reader work without an origin.
    await page.getByRole('button', { name: 'Copy code' }).click()
    await expect(page.getByText('Code copied')).toBeVisible()
    // The clipboard has no permission to be read back: paste it elsewhere.
    await owner.evaluate(() => document.body.append(document.createElement('textarea')))
    const pasted = owner.locator('body > textarea')
    await owner.bringToFront()
    await pasted.press('ControlOrMeta+V')
    await expect(pasted).toHaveValue('export const launch = { day: \'Tuesday\' }')
    await page.bringToFront()
    await page.getByRole('button', { name: 'Copy CSV' }).click()
    await expect(page.getByText('Table copied as CSV')).toBeVisible()
    await page.getByRole('button', { name: 'Open Printable plan' }).first().click()
    await expect(viewer.getByText('Page 1 of 1')).toBeVisible()
    await expect(viewer.getByRole('img', { name: 'Printable plan, page 1' })).toHaveAttribute('aria-busy', 'false')
    await expect(viewer.getByRole('alert')).toHaveCount(0)
    // Parsing stays off the page's own thread.
    expect(page.workers()).toHaveLength(1)
    await page.screenshot({ path: test.info().outputPath('shared-pdf.png'), animations: 'disabled' })
    await viewer.getByRole('button', { name: 'Close viewer' }).click()
    await page.getByRole('button', { name: 'Files 4' }).click()
    await expect(viewer.getByRole('button', { name: 'Open Launch report' })).toBeVisible()
    await expect(viewer.getByRole('button', { name: 'Select files' })).toHaveCount(0)
    await viewer.getByRole('button', { name: 'Close viewer' }).click()
    await page.screenshot({ path: test.info().outputPath('shared-desktop.png'), animations: 'disabled' })

    // A stranger on a phone, without any account.
    const stranger = await browser.newContext({ viewport: { width: 390, height: 844 }, colorScheme: 'dark' })
    const phone = await stranger.newPage()
    await phone.goto(link)
    await expect(phone.getByRole('heading', { name: 'Launch plan' })).toBeVisible()
    await expect(phone.locator('html')).toHaveAttribute('data-theme', 'dark')
    expect(await phone.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true)
    await phone.screenshot({ path: test.info().outputPath('shared-phone.png'), animations: 'disabled' })

    await revoke()
    await phone.reload()
    await expect(phone.getByRole('heading', { name: 'This link no longer works' })).toBeVisible()
    await phone.screenshot({ path: test.info().outputPath('shared-gone.png'), animations: 'disabled' })
    await stranger.close()
  })
})

test('a long shared conversation, a failed read and a reader without scripts', async ({ page: owner, browser }) => {
  test.setTimeout(120_000)
  await withSharedConversation(owner, 'A long conversation', async ({
    chatId,
    link,
    ask,
    reply,
    publish,
  }) => {
    await publish({
      title: 'Early draft',
      name: 'draft.md',
      kind: 'markdown',
      mediaType: 'text/markdown',
      createdAt: Date.now() - 60_000,
    }, new TextEncoder().encode('Draft'))
    ask('The very first question')
    ask('')
    for (let index = 0; index < 101; index++) {
      // The latest page starts with this reply, whose file was published just before it.
      if (index === 4) {
        await delay(5)
        await publish({
          title: 'Fourth sketch',
          name: 'sketch.md',
          kind: 'markdown',
          mediaType: 'text/markdown',
        }, new TextEncoder().encode('Sketch'))
        await delay(5)
      }

      reply(`Answer number ${index}`)
    }

    const notes = await publish({
      title: 'Meeting notes',
      name: 'notes.md',
      kind: 'markdown',
      mediaType: 'text/markdown',
    }, new TextEncoder().encode('Notes'))
    reply(['| City | Day |', '| --- | --- |', ...Array.from({ length: 60 }, (_, index) => `| City ${index} | ${index} |`)].join('\n'))
    reply(`[Read the notes](/api/chats/${chatId}/artifacts/${notes.id})`)
    const long = `Long answer ${'word '.repeat(60_000)}THE_END`
    reply(long)

    const reader = await browser.newContext()
    const page = await reader.newPage()
    let failing = true
    await page.route(`${link}?data=1`, route => failing ? route.fulfill({ status: 503, body: 'Installation busy' }) : route.fallback())
    await page.goto(link)
    await expect(page.getByRole('heading', { name: 'This conversation is out of reach' })).toBeVisible()
    failing = false
    await page.getByRole('button', { name: 'Try again' }).click()
    await expect(page.getByRole('heading', { name: 'A long conversation' })).toBeVisible()

    // The page reads like any other, keyboard and paper included.
    await expect(page.getByRole('heading', { level: 1 })).toBeFocused()
    await page.keyboard.press('PageDown')
    await expect.poll(() => page.evaluate(() => window.scrollY)).toBeGreaterThan(0)

    // The heading of a long table follows the page, below its header.
    await page.getByRole('cell', { name: 'City 40' }).evaluate(element => element.scrollIntoView({ block: 'center' }))
    await expect.poll(async () => Math.round((await page.getByRole('columnheader', { name: 'City' }).boundingBox())!.y)).toBe(60)

    // A viewer that does not load says so, and opens once it does.
    await page.route('**/assets/ArtifactViewer-*.js', route => route.fulfill({ status: 404 }))
    const linked = page.getByRole('link', { name: 'Read the notes' })
    await linked.click()
    await expect(page.getByText('This part of the page did not load.')).toBeVisible()
    await page.unroute('**/assets/ArtifactViewer-*.js')
    await linked.click()
    await expect(page.getByRole('dialog', { name: 'Deliverables viewer' })).toBeVisible()
    await page.getByRole('button', { name: 'Close viewer' }).click()

    // A file sent with earlier messages comes with them.
    await expect(page.getByText('The very first question')).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Open Early draft' })).toHaveCount(0)
    await expect(page.locator('article').first()).toContainText('Answer number 4')
    await expect(page.locator('article:first-of-type + div').getByRole('button')).toHaveAccessibleName('Open Fourth sketch')
    await page.getByRole('button', { name: 'Show earlier messages' }).click()
    await expect(page.getByText('The very first question')).toHaveCount(1)
    await expect(page.getByRole('button', { name: 'Open Early draft' })).toHaveCount(1)
    await expect(page.getByText('Answer number 0', { exact: true })).toHaveCount(1)
    await expect(page.getByRole('button', { name: 'Show earlier messages' })).toHaveCount(0)
    await expect(page.getByText('Sent attachments, which this link does not share')).toHaveCount(1)
    await expect(page.getByText(/^\d+ earlier messages added above$/)).toHaveCount(1)
    await expect(page.locator('article:focus')).toContainText('Answer number')

    await expect(page.getByText('THE_END')).toHaveCount(0)
    const more = page.getByRole('button', { name: 'Show more of this message' })
    await page.route(`${link}?data=1&message=*`, route => route.fulfill({ status: 429 }), { times: 1 })
    await more.click()
    await expect(page.getByRole('alert')).toHaveText('Too many requests')
    await expect(more).toBeFocused()
    await more.click()
    await expect(page.getByRole('alert')).toHaveCount(0)
    await expect(page.getByText('THE_END')).toHaveCount(1)
    await expect(page.getByRole('button', { name: 'Show more of this message' })).toHaveCount(0)

    // An installation that predates this page answers with its own document.
    await page.route(`${link}?data=1`, route => route.fulfill({ contentType: 'text/html', body: '<h1>Older installation</h1>' }))
    await page.reload()
    await expect(page).toHaveURL(`${link}?plain=1`)
    await expect(page.getByRole('heading', { name: 'A long conversation' })).toBeVisible()
    await reader.close()

    const scriptless = await browser.newContext({ javaScriptEnabled: false })
    const plain = await scriptless.newPage()
    await plain.goto(link)
    await expect(plain).toHaveURL(`${link}?plain=1`)
    await expect(plain.getByText('Long answer word word')).toBeVisible()
    await plain.getByRole('link', { name: 'Earlier messages' }).click()
    await expect(plain.getByText('Answer number 100', { exact: true })).toBeVisible()
    await scriptless.close()
  })
})

test('a shared conversation prints whole, on light paper', async ({ page: owner, browser, browserName }) => {
  test.setTimeout(120_000)
  await withSharedConversation(owner, 'A conversation to print', async ({
    link,
    ask,
    reply,
    publish,
  }) => {
    const chart = await publish({
      title: 'Far chart',
      name: 'chart.png',
      kind: 'image',
      mediaType: 'image/png',
      width: 390,
      height: 844,
    }, await readFile('docs/screenshots/chat-questions/questions-mobile-dark.png'))
    ask('What should I take to the meeting?')
    const columns = Array.from({ length: 10 }, (_, index) => index)
    reply([
      `| ${columns.map(column => `Column ${column}`).join(' | ')} |`,
      `| ${columns.map(() => '---').join(' | ')} |`,
      ...Array.from({ length: 40 }, (_, row) => `| ${columns.map(column => `Cell ${row}-${column}`).join(' | ')} |`),
      '',
      '```mermaid',
      'graph LR',
      `  ${columns.map(column => `S${column}[Step number ${column}]`).join(' --> ')}`,
      '```',
      '',
      `![Far chart](artifact:${chart.id})`,
    ].join('\n'))

    // A4 between default margins.
    const reader = await browser.newContext({ colorScheme: 'dark', viewport: { width: 720, height: 1000 } })
    const page = await reader.newPage()
    let release = () => {}
    const held = new Promise<void>(resolve => release = resolve)
    await page.route(`${link}/artifacts/**`, async (route) => {
      await held
      await route.fallback()
    })
    // The held image would hold the load event too.
    await page.goto(link, { waitUntil: 'domcontentloaded' })
    await page.getByRole('cell', { name: 'Cell 30-0' }).evaluate(element => element.scrollIntoView({ block: 'center' }))
    const heading = page.locator('.reply-grid thead')
    await expect(heading).not.toHaveCSS('transform', 'none')
    const fade = page.locator('header > span[aria-hidden]')
    await expect(fade).toBeVisible()
    const image = page.getByRole('img', { name: 'Far chart' })
    await expect(image).toHaveCSS('opacity', '0')

    await page.emulateMedia({ media: 'print', colorScheme: 'dark' })
    await expect(heading).toHaveCSS('transform', 'none')
    await expect(fade).toBeHidden()
    await expect(image).toHaveCSS('opacity', '1')
    const last = (await page.getByRole('cell', { name: 'Cell 0-9', exact: true }).boundingBox())!
    expect(last.x + last.width).toBeLessThanOrEqual(720)
    expect(await page.locator('.diagram-canvas').evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
    const steps = (await page.locator('.diagram-svg').boundingBox())!
    expect(steps.x + steps.width).toBeLessThanOrEqual(720)
    await expect(page.locator('html')).toHaveCSS('color-scheme', 'light')
    await expect(page.locator('.cairn-mark-light').first()).toBeVisible()
    release()
    if (browserName === 'chromium') {
      await page.emulateMedia({ media: null, colorScheme: 'dark' })
      await image.scrollIntoViewIfNeeded()
      await expect.poll(() => image.evaluate((element: HTMLImageElement) => element.naturalWidth)).toBeGreaterThan(0)
      await page.pdf({ path: test.info().outputPath('shared-paper.pdf'), format: 'A4' })
    }

    await reader.close()
  })
})
