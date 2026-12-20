import type { Locator } from '@playwright/test'
import type {} from '../../scripts/fixtures/chat-rendering'
import { Buffer } from 'node:buffer'
import { readFile } from 'node:fs/promises'
import process from 'node:process'
import { expect, test } from '@playwright/test'
import tailwindcss from '@tailwindcss/vite'
import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'
import interactive from '../../packages/interactive/reply.js'

let server: Awaited<ReturnType<typeof createServer>>
let address: string

// First navigation compiles the real Markdown, syntax grammars and stylesheet graph.
test.setTimeout(60_000)

test.beforeAll(async () => {
  server = await createServer({
    configFile: false,
    root: process.cwd(),
    plugins: [vue(), tailwindcss()],
    server: { host: '127.0.0.1', port: 0 },
    logLevel: 'error',
  })
  await server.listen()
  address = server.resolvedUrls!.local[0]!
})
test.afterAll(async () => server?.close())

async function diagramLabelCenter(viewer: Locator) {
  await expect(viewer.locator('svg a text')).toBeVisible()
  // Fonts replace the SVG, but keep the dialog. Query and measure inside one browser callback.
  return viewer.evaluate((dialog) => {
    const label = dialog.querySelector('svg a text')!
    const box = label.getBoundingClientRect()
    return { x: box.x + box.width / 2, y: box.y + box.height / 2 }
  })
}

const largeSubgraphSource = `flowchart TB\nsubgraph S\n${Array.from({ length: 20 }, (_, index) => `A${index}-->A${index + 1}\n`).join('')}end\nsubgraph T\n${Array.from({ length: 21 }, (_, index) => `B${index}\n`).join('')}end\nS-->|group edge|T`

function subgraphFramesOrdered(root: SVGElement | HTMLElement) {
  // Resolve #app first: fonts can replace an SVG before Locator.evaluate runs.
  // Query both current frames inside the same synchronous browser callback.
  const svg = root.querySelector('figure.diagram svg')!
  const frames = [...svg.querySelectorAll('path')].filter(path => path.style.fill === 'var(--dg-cluster)' && path.style.stroke === 'var(--dg-cluster-line)')
  return frames.length === 2 && frames[0]!.getBoundingClientRect().bottom < frames[1]!.getBoundingClientRect().top
}

test.beforeEach(async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/chat-rendering.html`)
  await page.waitForFunction(() => window.chatRendering)
})

test('rendering measurement accepts streamed timeline updates', async ({ page }) => {
  const result = await page.evaluate(() => window.chatRendering.algorithms(10))
  expect(result.events).toBe(10)
  expect(result.accumulator.samples).toBe(100)
  expect(result.timeline.samples).toBe(100)
})

test('a failed external image becomes a safe link on browsers without URL.parse', async ({ page }) => {
  const url = 'https://example.test/unavailable.png'
  let requests = 0
  await page.route(url, (route) => {
    requests++
    return route.fulfill({ status: 403 })
  })
  const source = `Before ![Screenshot](${url}) after`
  await page.evaluate((text) => {
    Object.defineProperty(URL, 'parse', { value: undefined })
    window.chatRendering.markdown(text)
  }, source)
  const message = page.locator('#app .markdown')
  const fallback = message.getByRole('link', { name: 'Screenshot' })
  await expect(fallback).toHaveAttribute('href', url)
  await expect(fallback).toHaveAttribute('rel', 'noopener noreferrer')
  await expect(message).toHaveText('Before Screenshot after')
  await fallback.focus()
  await page.evaluate(text => window.chatRendering.markdown(text), `${source}\n\nMore text`)
  await expect(message).toContainText('More text')
  await expect(fallback).toBeFocused()
  await expect(message.locator('img')).toHaveCount(0)
  expect(requests).toBe(1)
})

test('a fragment fades in using the actual ink colour in dark mode', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'no-preference' })
  const colour = await page.evaluate(async () => {
    window.chatRendering.startConversation('Question')
    await window.chatRendering.streamReply('Début')
    await window.chatRendering.streamReply('Début de réponse')
    const paragraph = document.querySelector('.activity-message .markdown p')!
    // Chromium can resolve currentColor in ::highlight() to black even on a dark canvas.
    const paint = document.createElement('canvas').getContext('2d')!
    paint.fillStyle = getComputedStyle(paragraph, '::highlight(cairn-arrival-0-2)').color
    paint.fillRect(0, 0, 1, 1)
    return Array.from(paint.getImageData(0, 0, 1, 1).data)
  })
  expect(Math.min(...colour.slice(0, 3))).toBeGreaterThan(200)
  expect(colour[3]).toBeGreaterThan(100)
  expect(colour[3]).toBeLessThan(200)
})

test('a quoted fragment fades from its own colour rather than the body ink', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  const [quote, fading, ink] = await page.evaluate(async () => {
    window.chatRendering.startConversation('Question')
    await window.chatRendering.streamReply('Intro\n\n> Début')
    await window.chatRendering.streamReply('Intro\n\n> Début de citation')
    const quoted = document.querySelector('.activity-message .markdown blockquote p')!
    const body = document.querySelector('.activity-message .markdown > p')!
    const paint = document.createElement('canvas').getContext('2d', { willReadFrequently: true })!
    const rgb = (color: string) => {
      paint.clearRect(0, 0, 1, 1)
      paint.fillStyle = color
      paint.fillRect(0, 0, 1, 1)
      return Array.from(paint.getImageData(0, 0, 1, 1).data.slice(0, 3))
    }

    return [
      rgb(getComputedStyle(quoted).color),
      rgb(getComputedStyle(quoted, '::highlight(cairn-arrival-0-5)').color),
      rgb(getComputedStyle(body).color),
    ]
  })
  expect(quote).not.toEqual(ink)
  fading.forEach((channel, index) => expect(Math.abs(channel - quote[index]!)).toBeLessThanOrEqual(3))
})

test('a selection in the last line survives streaming a plain code fence', async ({ page }) => {
  const selected = await page.evaluate(async () => {
    window.chatRendering.startConversation('Code')
    await window.chatRendering.streamReply('```text\nfirst line\nlast')
    const text = document.querySelector('.markdown pre code')!.firstChild!
    const range = new Range()
    range.setStart(text, 11)
    range.setEnd(text, 15)
    getSelection()!.removeAllRanges()
    getSelection()!.addRange(range)
    await window.chatRendering.streamReply('```text\nfirst line\nlast line\n```', true)
    return getSelection()!.toString()
  })
  expect(selected).toBe('last')
})

test('reply sources and code actions keep their targets through a streamed edit', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 760 })
  await page.evaluate(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: async (value: string) => { document.body.dataset.clip = value } },
    })
    window.chatRendering.startConversation('Montre-moi le code.')
  })
  // The streaming tail stays an inline link: its next words would turn a pill back.
  await page.evaluate(() => window.chatRendering.streamReply('[Documentation](https://example.test/docs)'))
  await expect(page.locator('.activity-message .markdown a')).toHaveCount(1)
  await expect(page.locator('.activity-message .markdown a.reply-source')).toHaveCount(0)
  const prefix = '[Documentation](https://example.test/docs)\n\nVoir [le guide](https://example.test/guide).\n\n```javascript\nconst a = "<test>"'
  await page.evaluate(text => window.chatRendering.streamReply(text), prefix)
  const reply = page.locator('.activity-message .markdown')
  await expect(reply.locator('a.reply-source')).toHaveCount(1)
  await expect(reply.getByRole('link', { name: 'Documentation' })).toHaveAttribute('href', 'https://example.test/docs')
  await expect(reply.getByRole('link', { name: 'le guide' })).toHaveAttribute('href', 'https://example.test/guide')
  await expect(reply.locator('pre')).toHaveAttribute('data-language', 'javascript')
  const copy = reply.getByRole('button', { name: 'Copy code' })
  await copy.click()
  await expect(page.locator('body')).toHaveAttribute('data-clip', 'const a = "<test>"')
  await copy.focus()
  await page.evaluate(text => window.chatRendering.streamReply(text, true), `${prefix}\n  + "!"\n\`\`\`\n\nFin`)
  await expect(copy).toBeFocused()
  await copy.click()
  await expect(page.locator('body')).toHaveAttribute('data-clip', 'const a = "<test>"\n  + "!"')
  expect(await reply.evaluate(root => root.scrollWidth - root.clientWidth)).toBeLessThanOrEqual(1)
  await page.evaluate(() => window.chatRendering.streamReply('<pre><code>Raw HTML</code></pre>', true))
  await expect(copy).toHaveCount(0)
})

for (const reducedMotion of ['reduce', 'no-preference'] as const) {
  test(`live reply keeps existing lines and columns stable with motion set to ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion })
    await page.setViewportSize({ width: 390, height: 844 })
    const result = await page.evaluate(async () => {
      const { startConversation, streamReply } = window.chatRendering
      startConversation('Compare les trajets.')
      let text = 'Le train'
      await streamReply(text)
      await document.fonts.ready
      const root = document.querySelector('.activity-message .markdown')!
      const paragraph = root.querySelector('p')!
      const first = paragraph.firstChild!
      const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
      await frame()
      const top = paragraph.getBoundingClientRect().top
      let stable = true
      for (const fragment of [' reste', ' le', ' plus', ' rapide.']) {
        text += fragment
        await streamReply(text)
        await frame()
        stable &&= first.isConnected && paragraph.getBoundingClientRect().top === top && paragraph.textContent === text
      }

      text += '\n\n| Trajet | Durée |\n| --- | --- |\n| Train | 2 h |\n'
      await streamReply(text)
      const table = root.querySelector('table')!
      const animated = root.getAnimations({ subtree: true }).length > 0
      const header = table.querySelector('th')!
      const width = header.getBoundingClientRect().width
      for (const part of ['| Bus | 3 h', ' avec une correspondance à la gare routière |\n', '\n## Bilan']) {
        text += part
        await streamReply(text)
        await frame()
        stable &&= header.isConnected && header.getBoundingClientRect().width === width && first.isConnected
      }

      await streamReply(text, true)
      return { stable, animated, completed: header.isConnected && !root.hasAttribute('data-streaming') }
    })
    expect(result).toEqual({ stable: true, animated: reducedMotion === 'no-preference', completed: true })
  })
}

for (const reducedMotion of ['reduce', 'no-preference'] as const) {
  test(`a reply joining an open conversation rises into place with motion set to ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion })
    await page.setViewportSize({ width: 390, height: 844 })
    const result = await page.evaluate(async () => {
      const { startConversation, streamReply } = window.chatRendering
      const arrivals = () => document.getAnimations()
        .map(animation => animation.effect)
        .filter((effect): effect is KeyframeEffect => effect instanceof KeyframeEffect && effect.getTiming().duration === 420)
      startConversation('Compare les trajets.')
      await new Promise(resolve => requestAnimationFrame(resolve))
      // The rows the conversation opens with stay still.
      const opening = arrivals().length
      // Past the opening window, a reply joining the end arrives.
      await new Promise(resolve => setTimeout(resolve, 800))
      await streamReply('Le train reste le plus rapide.')
      await new Promise(resolve => requestAnimationFrame(resolve))
      const arrived = arrivals()
      const target = arrived[0]?.target
      return {
        opening,
        arrived: arrived.length,
        easing: arrived[0]?.getTiming().easing ?? null,
        settled: arrived[0]?.getKeyframes().at(-1)?.transform ?? null,
        reply: target instanceof HTMLElement && !!target.textContent?.includes('Le train reste') && !target.textContent.includes('Compare'),
      }
    })
    expect(result).toEqual(reducedMotion === 'reduce'
      ? {
          opening: 0,
          arrived: 0,
          easing: null,
          settled: null,
          reply: false,
        }
      : {
          opening: 0,
          arrived: 1,
          easing: 'cubic-bezier(0.16, 1, 0.3, 1)',
          settled: 'none',
          reply: true,
        })
  })
}

for (const reducedMotion of ['reduce', 'no-preference'] as const) {
  test(`a message sent in an open conversation flies from the composer with motion set to ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion })
    await page.setViewportSize({ width: 390, height: 844 })
    const result = await page.evaluate(async () => {
      const { startConversation, streamReply, sendMessage } = window.chatRendering
      startConversation('Compare les trajets.')
      await streamReply('Le train reste le plus rapide.', true)
      // Past the opening window, as a person writing their next message would be.
      await new Promise(resolve => setTimeout(resolve, 800))
      await sendMessage('later', 'Et le bus ?', innerHeight - 40)
      await new Promise(resolve => requestAnimationFrame(resolve))
      const bubble = document.querySelector<HTMLElement>('[data-message-id="later"]')!
      const motions = bubble.getAnimations().map(animation => animation.effect as KeyframeEffect)
      const departure = motions[0]?.getKeyframes()[0]
      const distance = typeof departure?.transform === 'string' ? Number(/translateY\(([\d.]+)px\)/.exec(departure.transform)?.[1]) : null
      const flying = motions.length
      bubble.getAnimations().forEach(animation => animation.finish())
      return {
        motions: flying,
        departure: typeof departure?.transform === 'string' ? departure.transform.replace(/translateY\([\d.]+px\)/, 'translateY(distance)') : null,
        // It leaves from the composer's top and lands in its own place.
        fromComposer: distance !== null && Math.abs(bubble.getBoundingClientRect().top + distance - (innerHeight - 40)) < 2,
        timing: motions[0] ? { duration: motions[0].getTiming().duration, easing: motions[0].getTiming().easing } : null,
        // The generic arrival (which blurs) leaves the flying bubble alone.
        arrivals: motions.filter(motion => motion.getKeyframes().some(frame => frame.filter)).length,
      }
    })
    await expect(page.locator('[data-message-id="later"]').getByTestId('message-delivered')).toHaveCount(0)
    await expect(page.getByTestId('message-delivered')).toHaveCount(1)
    expect(result).toEqual(reducedMotion === 'reduce'
      ? {
          motions: 0,
          departure: null,
          fromComposer: false,
          timing: null,
          arrivals: 0,
        }
      : {
          motions: 1,
          departure: 'translateY(distance) scale(0.96)',
          fromComposer: true,
          timing: { duration: 420, easing: 'cubic-bezier(0.16, 1, 0.3, 1)' },
          arrivals: 0,
        })
  })

  test(`a streaming reply ends on a caret that leaves once it is complete with motion set to ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion })
    const result = await page.evaluate(async () => {
      const { startConversation, streamReply } = window.chatRendering
      startConversation('Compare les trajets.')
      const caret = (element: Element | null | undefined) => element ? getComputedStyle(element, '::after').content : null
      await streamReply('Le train\n\n- reste\n- le plus')
      const root = document.querySelector('.activity-message .markdown')!
      const items = root.querySelectorAll('li')
      const streaming = { paragraph: caret(root.querySelector('p')), first: caret(items[0]), last: caret(items[1]) }
      const range = new Range()
      range.selectNodeContents(root)
      const copied = range.toString()
      await streamReply('Le train\n\n- reste\n- le plus rapide.', true)
      const completing = root.getAttribute('data-caret')
      await new Promise(resolve => setTimeout(resolve, 300))
      return {
        streaming,
        copied,
        completing,
        completed: caret(root.querySelectorAll('li')[1]),
        attribute: root.getAttribute('data-caret'),
      }
    })
    expect(result).toEqual({
      streaming: { paragraph: 'none', first: 'none', last: '""' },
      copied: expect.stringMatching(/le plus\s*$/),
      completing: reducedMotion === 'reduce' ? null : 'ending',
      completed: 'none',
      attribute: null,
    })
  })
}

test('unfolding the last group does not animate it as a new row', async ({ page }) => {
  await page.evaluate(() => window.chatRendering.foldedTail())
  const group = page.getByTestId('agent-actions')
  await expect(group).toContainText('3 commands')
  expect(await group.evaluate(element => element.getAnimations().length)).toBe(0)
})

test('unfolding calls in a retained group leaves its updated summary still', async ({ page }) => {
  await page.evaluate(() => window.chatRendering.foldedTail(true))
  const group = page.getByTestId('agent-actions')
  await expect(group).toContainText('4 commands')
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
  expect(await group.evaluate(element => element.getAnimations({ subtree: true }).length)).toBe(0)
})

test('fullscreen activity keeps its gutters clear of display cutouts', async ({ page, browserName }) => {
  await page.evaluate(() => window.chatRendering.startConversation('Report', true))
  await page.getByRole('button', { name: 'Open activity fullscreen' }).click()
  await page.setViewportSize({ width: 600, height: 390 })
  const feed = page.locator('.activity-fullscreen-host .activity-conversation')
  await expect(feed).toHaveCSS('padding-left', '7px')
  if (browserName === 'chromium') {
    const session = await page.context().newCDPSession(page)
    await session.send('Emulation.setSafeAreaInsetsOverride', { insets: { left: 44, right: 20 } })
    await expect(feed).toHaveCSS('padding-left', '44px')
    await expect(feed).toHaveCSS('padding-right', '20px')
  }

  await page.setViewportSize({ width: 850, height: 390 })
  await expect(feed).toHaveCSS('padding-right', '34px')
  await expect(feed).toHaveCSS('padding-left', browserName === 'chromium' ? '44px' : '34px')
})

test('an outcome stays settled through fullscreen and a late publication', async ({ page }) => {
  await page.evaluate(() => window.chatRendering.startConversation('Report', true))
  await page.waitForTimeout(800)

  // The mark can disappear at animation end before Playwright's next round trip.
  const initialMarkCount = await page.evaluate(async () => {
    await window.chatRendering.streamReply('Report ready.', true)
    return document.querySelectorAll('.chat-outcome .outcome-mark').length
  })
  expect(initialMarkCount).toBe(1)

  const outcome = page.locator('.chat-outcome')
  const animations = () => outcome.evaluate(element => element.getAnimations({ subtree: true }).length)
  await expect.poll(animations).toBe(0)
  await page.getByRole('button', { name: 'Open activity fullscreen' }).click()
  expect(await animations()).toBe(0)
  await page.evaluate(() => window.chatRendering.publishReport())
  await expect(page.locator('.artifact-rail')).toBeVisible()
  expect(await animations()).toBe(0)
})

for (const [kind, destination] of [['reference', 'artifact:report'], ['legacy URL', '/api/chats/measurement/artifacts/report']]) {
  test(`a second streamed ${kind} loads independently without replacing the first video`, async ({ page }) => {
    const gate = Promise.withResolvers<void>()
    let hold = false
    await page.route('**/artifacts/report', async (route) => {
      if (hold)
        await gate.promise
      await route.fulfill({ path: 'tests/fixtures/artifacts/walkthrough.mp4', contentType: 'video/mp4' })
    })

    const first = '![First](artifact:report)'
    await page.evaluate(async (first) => {
      window.chatRendering.startConversation('Video')
      await window.chatRendering.publishReport('video')
      await window.chatRendering.streamReply(first)
    }, first)
    const players = page.locator('.artifact-frame video')
    await expect(page.locator('.artifact-frame[data-state="ready"]')).toHaveCount(1)
    const original = await players.first().elementHandle()
    hold = true
    try {
      await page.evaluate(text => window.chatRendering.streamReply(text), `${first}\n\n![Second](${destination})`)
      await expect(page.getByRole('status', { name: 'Loading Second' })).toBeVisible()
      expect(await original.evaluate(element => element.isConnected)).toBe(true)
    }
    finally {
      gate.resolve()
    }

    await expect(page.locator('.artifact-frame[data-state="ready"]')).toHaveCount(2)
  })
}

test('a report arrives once even when the answer later moves its rail', async ({ page }) => {
  await page.evaluate(() => window.chatRendering.startConversation('Report'))
  await page.waitForTimeout(800)

  // A Playwright round trip can outlast the arrival. Sample both updates in the page.
  const counts = await page.evaluate(async () => {
    function railAnimations() {
      const rails = document.querySelectorAll('.artifact-rail')
      if (rails.length !== 1)
        throw new Error(`Expected one report rail, found ${rails.length}`)

      return rails[0]!.parentElement!.getAnimations({ subtree: true })
    }

    await window.chatRendering.publishReport()
    const arriving = railAnimations()
    await Promise.all(arriving.map(animation => animation.finished))
    const settled = railAnimations().length

    await window.chatRendering.streamReply('Here is the report.', true)
    return { arriving: arriving.length, settled, moved: railAnimations().length }
  })
  expect(counts).toEqual({ arriving: 1, settled: 0, moved: 0 })
})

test('one caret follows the final words at any list depth', async ({ page }) => {
  const marks = await page.evaluate(async () => {
    const { startConversation, streamReply } = window.chatRendering
    startConversation('Lists')
    const result = []
    for (const text of ['- # Heading', '- one\n  - two\n    - three', '> - outer\n>   - inner', 'Example\n\n    code']) {
      await streamReply(text)
      result.push([...document.querySelectorAll('.markdown :is(p, li, h1)')]
        .filter(element => getComputedStyle(element, '::after').content === '""')
        .map(element => element.textContent?.trim()))
    }

    return result
  })
  expect(marks).toEqual([['Heading'], ['three'], ['inner'], []])
})

test('a row added to a streaming table fades in as it rises into place', async ({ page }) => {
  const result = await page.evaluate(async () => {
    const { startConversation, streamReply } = window.chatRendering
    startConversation('Trains')
    let text = '| Train | Durée |\n| --- | --- |\n| TGV | 2 h |\n'
    await streamReply(text)
    const root = document.querySelector('.activity-message .markdown')!
    const first = root.querySelector('tbody tr')!
    text += '| TER | 3 h |\n'
    await streamReply(text)
    const rows = root.querySelectorAll('tbody tr')
    const added = rows[1]!.getAnimations().map(animation => animation.effect as KeyframeEffect)
    return {
      kept: rows[0] === first,
      rows: rows.length,
      steady: first.getAnimations().length,
      added: added.map(effect => ({
        from: { opacity: effect.getKeyframes()[0]!.opacity, transform: effect.getKeyframes()[0]!.transform },
        duration: effect.getTiming().duration,
      })),
    }
  })
  expect(result).toEqual({
    kept: true,
    rows: 2,
    steady: 0,
    added: [{ from: { opacity: '0', transform: 'translateY(4px)' }, duration: 160 }],
  })
})

test('streaming keeps selection within a growing paragraph and the scroll offset within a growing table', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 844 })
  const result = await page.evaluate(async () => {
    const { markdown } = window.chatRendering
    await markdown('Une réponse')
    const paragraph = document.querySelector('.markdown p')!
    const range = document.createRange()
    range.selectNodeContents(paragraph.firstChild!)
    getSelection()!.removeAllRanges()
    getSelection()!.addRange(range)
    await markdown('Une réponse en **dir')
    await markdown('Une réponse en **direct**.')
    const selected = getSelection()!.toString()

    const table = '| A | B | C | D |\n| --- | --- | --- | --- |\n| a | b | c | d |'
    await markdown(table)
    const scroller = document.querySelector('.markdown-table')!
    scroller.scrollLeft = 32
    await markdown(`${table}\n| e | f | g | h |`)
    return { selected, offset: document.querySelector('.markdown-table')!.scrollLeft }
  })
  expect(result).toEqual({ selected: 'Une réponse', offset: 32 })
})

test('streaming retains unchanged paragraphs, code, table position and text selection', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 844 })
  const prefix = '# Heading\n\nA **stable paragraph** with a [link](https://example.test/docs).\n\n```typescript\nconst value = 1\n```\n\n| A | B | C | D |\n| --- | --- | --- | --- |\n| one | two | three | four |\n\n'
  await page.evaluate(text => window.chatRendering.markdown(text), `${prefix}Tail`)
  const paragraph = await page.locator('#app .markdown p').first().elementHandle()
  const code = await page.locator('#app .markdown pre').elementHandle()
  const table = await page.locator('#app .markdown table').elementHandle()
  const scrollLeft = await table!.evaluate((element) => {
    element.parentElement!.scrollLeft = 80
    return element.parentElement!.scrollLeft
  })
  expect(scrollLeft).toBeGreaterThan(0)
  await paragraph!.evaluate((element) => {
    const range = document.createRange()
    range.selectNodeContents(element)
    getSelection()!.removeAllRanges()
    getSelection()!.addRange(range)
  })
  const selection = await page.evaluate(() => getSelection()!.toString())
  await page.evaluate(text => window.chatRendering.markdown(text), `${prefix}Tail completed`)
  expect(await paragraph!.evaluate(element => element.isConnected)).toBe(true)
  expect(await code!.evaluate(element => element.isConnected)).toBe(true)
  expect(await table!.evaluate(element => element.isConnected)).toBe(true)
  expect(await table!.evaluate(element => element.parentElement!.scrollLeft)).toBe(scrollLeft)
  expect(await page.evaluate(() => getSelection()!.toString())).toBe(selection)
  await expect(page.locator('#app .markdown')).toContainText('Tail completed')
  await expect(page.locator('#app .markdown a')).toHaveAttribute('target', '_blank')
  await expect(page.locator('#app .markdown a')).toHaveAttribute('rel', 'noopener noreferrer')
  await page.locator('#app .markdown a').focus()
  await page.evaluate(text => window.chatRendering.markdown(text), `${prefix}Another fragment`)
  await expect(page.locator('#app .markdown a')).toBeFocused()
})

test('streamed corrections match a fresh full render including references, nested HTML and incomplete syntax', async ({ page }) => {
  const cases = [
    '[Documentation][ref]\n\nA paragraph.',
    '[Documentation][ref]\n\nA paragraph.\n\n[ref]: https://example.test/first',
    '[Documentation][ref]\n\nA paragraph.\n\n[ref]: https://example.test/second',
    '<div>\n\n**Nested** content\n\n</div>\n\nLast paragraph',
    '3. Three\n4. Four\n   - Child\n\n> Quote\n> continued',
    '```typescript\nconst value = "<script>"',
    '```typescript\nconst value = "changed"\n```\n\n| A | B |\n| --- | --- |\n| **one** | ~~two~~ |',
    '<script>alert("unsafe")</script><img src=x onerror="alert(1)">\n\n[unsafe](javascript:alert(1))',
    'A complete replacement.',
    '',
  ]
  for (const source of cases) {
    await page.evaluate(text => window.chatRendering.markdown(text), source)
    const actual = await page.locator('#app .markdown').innerHTML()
    const fresh = await page.evaluate(text => window.chatRendering.freshMarkdownHtml(text), source)
    expect(actual).toBe(fresh)
    await expect(page.locator('#app .markdown script, #app .markdown [onerror], #app .markdown [href^="javascript:"]')).toHaveCount(0)
  }
})

test('compact links and code language updates invalidate only their affected output', async ({ page }) => {
  const source = 'https://github.com/owner/repo/commit/abc\n\n```plaintext\nconst value = 1\n```'
  for (const compact of [false, true, false]) {
    for (const text of [source, source.replace('plaintext', 'typescript')]) {
      await page.evaluate(({ text, compact }) => window.chatRendering.markdown(text, compact), { text, compact })
      const fresh = await page.evaluate(({ text, compact }) => window.chatRendering.freshMarkdownHtml(text, compact), { text, compact })
      expect(await page.locator('#app .markdown').innerHTML()).toBe(fresh)
    }
  }
})

test('raw HTML retains parser normalization for SVG, MathML and raw text containers', async ({ page }) => {
  const content = '<svg width="600" height="100"><text x="0" y="30">/api/chats/c/artifacts/a</text></svg>\n\n<math><mtext>/api/chats/c/artifacts/a</mtext></math>\n\n<textarea>/api/chats/c/artifacts/a</textarea>\n\n<div><style>/api/chats/c/artifacts/a</style></div>'
  for (const text of [content, `${content}\n\nAnother fragment`]) {
    await page.evaluate(source => window.chatRendering.markdown(source, true), text)
    const svg = page.locator('#app .markdown svg a')
    expect(await svg.evaluate(element => element.namespaceURI)).toBe('http://www.w3.org/2000/svg')
    expect((await svg.boundingBox())!.width).toBeGreaterThan(0)
    expect(await page.locator('#app .markdown math a').evaluate(element => element.namespaceURI)).toBe('http://www.w3.org/1999/xhtml')
    expect(await page.locator('#app .markdown textarea').inputValue()).toContain('>View file</a>')
    expect(await page.locator('#app .markdown style').textContent()).toContain('<a ')
  }
})

test('raw SVG links retain Markdown link handling and diagram labels retain their text', async ({ page }) => {
  const apiPath = '/apps/web/src/api.ts'
  await page.evaluate(async (path) => {
    const { state } = await import(path)
    state.installationId = 'fixture'
  }, apiPath)
  const source = '<figure class="diagram"><svg width="400" height="100"><a href="https://example.test/docs"><text y="30">Docs</text></a></svg></figure>\n\n<svg width="400" height="100"><a href="/api/chats/c/artifacts/a"><text y="30">/api/chats/c/artifacts/a</text></a></svg>'
  await page.evaluate(text => window.chatRendering.markdown(text, true), source)
  const links = page.locator('#app .markdown svg a')
  await expect(links).toHaveCount(2)
  for (const link of await links.all()) {
    await expect(link).toHaveAttribute('target', '_blank')
    await expect(link).toHaveAttribute('rel', 'noopener noreferrer')
  }

  await expect(links.nth(1)).toHaveAttribute('href', '/api/installations/fixture/api/chats/c/artifacts/a')
  await expect(links.nth(1)).toHaveText('View file')
  await page.evaluate(text => window.chatRendering.markdown(text, true), '\`\`\`mermaid\nflowchart TD\nA[https://example.test/docs]\nclick A "https://example.test/docs"\n\`\`\`')
  await expect(page.locator('#app figure.diagram svg a text')).toHaveText('https://example.test/docs')
})

test('Mermaid fences draw once closed, keep their source view while streaming and open a zoomable viewer', async ({ page, browserName }) => {
  const fence = '```mermaid\nflowchart LR\n  A[Start] -->|go| B{Ready?}\n  B --> C((Done))'
  await page.evaluate(text => window.chatRendering.markdown(text), `Plan:\n\n${fence}`)
  await expect(page.locator('#app .markdown pre code')).toContainText('flowchart LR')
  await expect(page.locator('#app figure.diagram')).toHaveCount(0)

  await page.evaluate(text => window.chatRendering.markdown(text), `Plan:\n\n${fence}\n\`\`\`\n\nAfter`)
  const figure = page.locator('#app figure.diagram')
  await expect(figure.locator('svg[role="img"]')).toHaveAttribute('aria-label', 'Flowchart with 3 nodes')
  await expect(figure.locator('svg text')).toContainText(['go', 'Start', 'Ready?', 'Done'])
  await expect(figure.locator('.diagram-source')).toBeHidden()

  await figure.getByRole('button', { name: 'Show source' }).click()
  await expect(figure.getByRole('button', { name: 'Show source' })).toHaveAttribute('aria-pressed', 'true')
  await expect(figure.locator('.diagram-source')).toContainText('A[Start] -->|go| B{Ready?}')
  const drawing = await figure.locator('svg').elementHandle()
  await page.evaluate(text => window.chatRendering.markdown(text), `Plan:\n\n${fence}\n\`\`\`\n\nAfter, continued`)
  expect(await drawing!.evaluate(element => element.isConnected)).toBe(true)
  await expect(figure.locator('.diagram-source')).toBeVisible()

  if (browserName === 'chromium') {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
    await figure.getByRole('button', { name: 'Copy source' }).click()
    await expect(figure.getByRole('button', { name: 'Copy source' })).toHaveAttribute('title', 'Copied')
    expect(await page.evaluate(() => navigator.clipboard.readText())).toContain('flowchart LR')
  }

  await figure.getByRole('button', { name: 'Open diagram' }).click()
  const viewer = page.getByRole('dialog', { name: 'Flowchart' })
  await expect(viewer.locator('svg[role="img"]')).toBeVisible()
  const fitted = await viewer.getByRole('button', { name: 'Fit to view' }).first().textContent()
  await viewer.getByRole('button', { name: 'Zoom in' }).click()
  await expect(viewer.getByRole('button', { name: 'Fit to view' }).first()).not.toHaveText(fitted!)
  await page.keyboard.press('Escape')
  await expect(viewer).toBeHidden()
})

test('unsupported and invalid Mermaid sources stay readable as code', async ({ page }) => {
  await page.evaluate(text => window.chatRendering.markdown(text), '```mermaid\ngantt\n  title Plan\n```\n\n```mermaid\nflowchart TD\n  A[Start --> B\n```')
  await expect(page.locator('#app .markdown > pre code')).toContainText('gantt')
  const failed = page.locator('#app figure.diagram-failed')
  await expect(failed.locator('.diagram-error')).toContainText('Couldn’t draw this diagram.')
  await expect(failed.locator('.diagram-source')).toContainText('A[Start --> B')
  await expect(failed.getByRole('button', { name: 'Open diagram' })).toHaveCount(0)
})

test('semicolon-separated sequence steps preserve every message and encoded entity', async ({ page }) => {
  await page.evaluate(text => window.chatRendering.markdown(text), '```mermaid\nsequenceDiagram;A->>B: first #59; &#59; &amp;; B->>A: response\n```')
  const svg = page.locator('#app figure.diagram svg')
  await expect(svg).toContainText('first ; ; &')
  await expect(svg).toContainText('response')
})

test('group-to-descendant links retain readable source instead of disappearing', async ({ page }) => {
  const source = 'flowchart TD\nsubgraph S\nA\nend\nS-->|start|A'
  await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
  const failed = page.locator('#app figure.diagram-failed')
  await expect(failed.locator('.diagram-error')).toContainText('Links between a group and its own descendants')
  await expect(failed.locator('.diagram-source')).toHaveText(source)
})

test('identical closed and streaming fences keep their own completion state', async ({ page }) => {
  const source = 'flowchart TD\nA-->B'
  const closed = `\`\`\`mermaid\n${source}\n\`\`\``
  const open = `\`\`\`mermaid\n${source}`
  await page.evaluate(text => window.chatRendering.markdown(text), `${closed}\n\n${open}`)
  await expect(page.locator('#app figure.diagram')).toHaveCount(1)
  await expect(page.locator('#app .markdown > pre code')).toHaveText(`${source}\n`)
  await page.evaluate(text => window.chatRendering.markdown(text), `${closed}\n\n${closed}`)
  await expect(page.locator('#app figure.diagram')).toHaveCount(2)
})

test('node label clicks open their safe link', async ({ page }) => {
  await page.evaluate(text => window.chatRendering.markdown(text), '\`\`\`mermaid\nflowchart TD\nA[Documentation]\nclick A "https://example.test/docs"\n\`\`\`')
  await page.evaluate(() => {
    document.addEventListener('click', (event) => {
      const anchor = event.target instanceof Element ? event.target.closest('a') : null
      document.body.dataset.diagramLink = anchor?.getAttribute('href') ?? ''
      event.preventDefault()
    }, { once: true })
  })
  // WebKit's protocol bounding box omits SVG text positioning; use its actual DOM geometry.
  const label = await page.locator('#app figure.diagram svg text').evaluate((element) => {
    const {
      x,
      y,
      width,
      height,
    } = element.getBoundingClientRect()
    return {
      x,
      y,
      width,
      height,
    }
  })
  await page.mouse.click(label.x + label.width / 2, label.y + label.height / 2)
  await expect(page.locator('body')).toHaveAttribute('data-diagram-link', 'https://example.test/docs')
})

test('cyclic and unsupported composite semantics preserve readable source', async ({ page }) => {
  const cases = [
    ['flowchart TD\nsubgraph S\nsubgraph S\nA\nend\nend', 'Subgraphs cannot contain themselves.'],
    ['stateDiagram-v2\nstate Active {\nIdle-->Running\n}\nActive --> Active : retry', 'Self-transitions on composite states or subgraphs are not supported.'],
    ['flowchart TD\nsubgraph Active\nIdle-->Running\nend\nActive-->|retry|Active', 'Self-transitions on composite states or subgraphs are not supported.'],
    ['stateDiagram-v2\nstate Active {\n[*]-->A\nA-->[*]\n--\n[*]-->B\nB-->[*]\n}', 'Concurrent state regions are not supported.'],
    ['sequenceDiagram\nparticipant A\ncreate participant B\nA->>B: work', 'Participant creation and destruction are not supported.'],
    ['sequenceDiagram\nparticipant A\ncreate actor B\nA->>B: work', 'Participant creation and destruction are not supported.'],
    ['sequenceDiagram\nparticipant A\ndestroy A\nA->>B: work', 'Participant creation and destruction are not supported.'],
    ['sequenceDiagram\nbox Internal APIs\nparticipant A\nparticipant B\nend\nA->>B: work', 'Sequence participant groups are not supported.'],
  ]
  for (const [source, explanation] of cases) {
    await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
    await expect(page.locator('#app .diagram-error')).toContainText(explanation!)
    await expect(page.locator('#app .diagram-source')).toHaveText(source!)
    await expect(page.getByRole('button', { name: 'Open diagram' })).toHaveCount(0)
  }
})

test('full-screen artifact nodes retain installation routing and the file viewer', async ({ page, context }) => {
  await page.evaluate(async (path) => {
    const { state } = await import(path)
    state.installationId = 'fixture'
  }, '/apps/web/src/api.ts')
  const path = '/api/installations/fixture/api/chats/chat-1/artifacts'
  const first = Promise.withResolvers<void>()
  let lists = 0
  const file = {
    id: 'file-1',
    chatId: 'chat-1',
    messageId: null,
    key: 'report',
    version: 1,
    title: 'Report',
    name: 'report.txt',
    group: '',
    kind: 'code',
    mediaType: 'text/plain',
    size: 20,
    createdAt: 1,
    url: '/api/chats/chat-1/artifacts/file-1',
    previewStatus: 'none',
  }
  await page.route(`**${path}`, async (route) => {
    lists++
    if (lists === 1) {
      await first.promise
      await route.fulfill({ json: [] })
    }
    else {
      await route.fulfill({ json: [file] })
    }
  })
  await page.route(`**${path}/file-1`, route => route.fulfill({ contentType: 'text/plain', body: 'Scoped file contents' }))
  const beforeUrl = page.url()
  const target = `${new URL(beforeUrl).origin}/api/chats/chat-1/artifacts/file-1`
  await page.evaluate(source => window.chatRendering.markdown(source), `\`\`\`mermaid\nflowchart TD\nA[Report]\nclick A "${target}"\n\`\`\``)
  await expect(page.locator('#app figure.diagram svg a')).toHaveAttribute('href', `${path}/file-1`)
  await page.getByRole('button', { name: 'Open diagram' }).click()
  const viewer = page.getByRole('dialog', { name: 'Flowchart', exact: true })
  const link = viewer.locator('svg a')
  await expect(link).toHaveAttribute('href', `${path}/file-1`)
  const center = () => diagramLabelCenter(viewer)
  let point = await center()
  await page.mouse.move(point.x, point.y)
  await page.mouse.down()
  await page.mouse.move(point.x + 40, point.y + 25, { steps: 5 })
  await page.mouse.up()
  expect(lists).toBe(0)
  const transform = await viewer.locator('.diagram-stage > div').getAttribute('style')
  point = await center()
  await page.mouse.click(point.x, point.y)
  await expect(viewer.getByRole('status')).toHaveText('Opening file…')
  first.resolve()
  await expect(viewer.getByRole('alert')).toHaveText('This file is no longer available.')
  expect(lists).toBe(1)
  point = await center()
  await page.mouse.click(point.x, point.y)
  const artifact = page.getByRole('dialog', { name: 'Deliverables viewer', exact: true })
  await expect(artifact).toBeVisible()
  await expect(artifact).toContainText('Scoped file contents')
  expect(lists).toBe(2)
  expect(context.pages()).toHaveLength(1)
  expect(page.url()).toBe(beforeUrl)
  await artifact.getByRole('button', { name: 'Close viewer', exact: true }).click()
  await expect(viewer).toBeVisible()
  await expect(viewer.locator('.diagram-stage > div')).toHaveAttribute('style', transform!)
})

test('two-pointer gestures preserve the drawing under a moving pinch centroid', async ({ page }) => {
  await page.evaluate(text => window.chatRendering.markdown(text), '\`\`\`mermaid\nflowchart LR\nA-->B\n\`\`\`')
  await page.getByRole('button', { name: 'Open diagram' }).click()
  const result = await page.locator('.diagram-stage').evaluate(async (element) => {
    const stage = element as HTMLElement
    const drawing = stage.querySelector('div')!
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
    await frame()
    const bounds = stage.getBoundingClientRect()
    const cx = bounds.width / 2
    const cy = bounds.height / 2
    const read = () => {
      const matrix = new DOMMatrix(drawing.style.transform)
      return { x: matrix.m41, y: matrix.m42, scale: matrix.m11 }
    }

    const send = (type: string, pointerId: number, x: number, y: number) => stage.dispatchEvent(new PointerEvent(type, {
      pointerId,
      pointerType: 'touch',
      button: 0,
      buttons: type === 'pointerup' ? 0 : 1,
      bubbles: true,
      cancelable: true,
      clientX: bounds.left + x,
      clientY: bounds.top + y,
    }))
    // Synthetic pointer events exercise both engines' handlers; native capture requires a real device pointer.
    const capture = stage.setPointerCapture
    stage.setPointerCapture = () => {}
    try {
      const before = read()
      send('pointerdown', 11, cx - 80, cy)
      send('pointerdown', 12, cx + 80, cy)
      send('pointermove', 11, cx - 80 + 100, cy + 50)
      send('pointermove', 12, cx + 80 + 100, cy + 50)
      await frame()
      const translated = read()
      send('pointermove', 11, cx - 120 + 140, cy + 70)
      send('pointermove', 12, cx + 120 + 140, cy + 70)
      await frame()
      const zoomed = read()
      send('pointerup', 11, cx - 120 + 140, cy + 70)
      send('pointerup', 12, cx + 120 + 140, cy + 70)
      return {
        dx: translated.x - before.x,
        dy: translated.y - before.y,
        translationScale: translated.scale / before.scale,
        zoomScale: zoomed.scale / before.scale,
        beforePoint: { x: (cx - before.x) / before.scale, y: (cy - before.y) / before.scale },
        afterPoint: { x: (cx + 140 - zoomed.x) / zoomed.scale, y: (cy + 70 - zoomed.y) / zoomed.scale },
      }
    }
    finally {
      stage.setPointerCapture = capture
    }
  })
  expect(result.dx).toBeCloseTo(100, 2)
  expect(result.dy).toBeCloseTo(50, 2)
  expect(result.translationScale).toBeCloseTo(1, 3)
  expect(result.zoomScale).toBeCloseTo(1.5, 3)
  expect(result.afterPoint.x).toBeCloseTo(result.beforePoint.x, 2)
  expect(result.afterPoint.y).toBeCloseTo(result.beforePoint.y, 2)
})

test('full-screen node links remain clickable after zoom and pan without navigating on a drag', async ({ page }) => {
  await page.evaluate(text => window.chatRendering.markdown(text), '\`\`\`mermaid\nflowchart TD\nA[Documentation]\nclick A "https://example.test/docs"\n\`\`\`')
  await page.getByRole('button', { name: 'Open diagram' }).click()
  const viewer = page.getByRole('dialog', { name: 'Flowchart' })
  const label = viewer.locator('svg a text')
  await expect(label).toBeVisible()
  await page.evaluate(() => {
    document.addEventListener('click', (event) => {
      const anchor = event.target instanceof Element ? event.target.closest('a[href]') : null
      if (anchor) {
        document.body.dataset.viewerLink = anchor.getAttribute('href')!
        event.preventDefault()
      }
    })
  })
  const center = () => diagramLabelCenter(viewer)
  let point = await center()
  await page.mouse.click(point.x, point.y)
  await expect(page.locator('body')).toHaveAttribute('data-viewer-link', 'https://example.test/docs')
  await page.evaluate(() => delete document.body.dataset.viewerLink)
  await viewer.getByRole('button', { name: 'Zoom in' }).click()
  point = await center()
  await page.mouse.move(point.x, point.y)
  await page.mouse.down()
  await page.mouse.move(point.x + 80, point.y + 50, { steps: 5 })
  await page.mouse.up()
  await expect(page.locator('body')).not.toHaveAttribute('data-viewer-link')
  const moved = await center()
  expect(moved.x - point.x).toBeGreaterThan(60)
  await page.mouse.click(moved.x, moved.y)
  await expect(page.locator('body')).toHaveAttribute('data-viewer-link', 'https://example.test/docs')
})

test('RGBA and HSLA author styles retain valid SVG colors', async ({ page }) => {
  await page.evaluate(text => window.chatRendering.markdown(text), '\`\`\`mermaid\nflowchart LR\nA[Red] --> B[Blue]\nstyle A fill:rgba(255,0,0,0.5),stroke:navy\nstyle B fill:hsla(240,100%,50%,0.5),stroke:red\n\`\`\`')
  const nodes = page.locator('#app figure.diagram svg path.diagram-raised')
  await expect(nodes.nth(0)).toHaveCSS('fill', 'rgba(255, 0, 0, 0.5)')
  await expect(nodes.nth(1)).toHaveCSS('fill', 'rgba(0, 0, 255, 0.5)')
})

test('large diagrams export a bounded readable PNG', async ({ page }) => {
  const source = `flowchart LR\n${Array.from({ length: 100 }, (_, index) => `A${index}[Step ${index}] --> A${index + 1}`).join('\n')}`
  await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
  await page.getByRole('button', { name: 'Open diagram' }).click()
  const viewer = page.getByRole('dialog', { name: 'Flowchart' })
  const fits = () => viewer.locator('.diagram-stage').evaluate((element) => {
    const svg = element.querySelector('svg')
    if (!svg)
      return false
    const stage = element.getBoundingClientRect()
    const image = svg.getBoundingClientRect()
    return image.left >= stage.left - 1 && image.right <= stage.right + 1 && image.top >= stage.top - 1 && image.bottom <= stage.bottom + 1
  })
  await expect.poll(fits).toBe(true)
  await viewer.getByRole('button', { name: 'Zoom in' }).click()
  await viewer.getByRole('button', { name: 'Fit to view' }).first().click()
  await expect.poll(fits).toBe(true)
  const downloaded = page.waitForEvent('download')
  await viewer.getByRole('button', { name: 'PNG', exact: true }).click()
  const stream = await (await downloaded).createReadStream()
  const chunks: Buffer[] = []
  for await (const chunk of stream!)
    chunks.push(Buffer.from(chunk))
  const png = Buffer.concat(chunks)
  expect(png.subarray(0, 8)).toEqual(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]))
  const width = png.readUInt32BE(16)
  const height = png.readUInt32BE(20)
  expect(width).toBeGreaterThan(0)
  expect(height).toBeGreaterThan(0)
  expect(Math.max(width, height)).toBeLessThanOrEqual(8192)
  expect(width * height).toBeLessThanOrEqual(16_010_000)
  const hasDrawing = await page.evaluate(async (data) => {
    const image = new Image()
    image.src = `data:image/png;base64,${data}`
    await image.decode()
    const canvas = document.createElement('canvas')
    canvas.width = image.width
    canvas.height = image.height
    const context = canvas.getContext('2d')!
    context.drawImage(image, 0, 0)
    const pixels = context.getImageData(0, 0, canvas.width, canvas.height).data
    for (let index = 4; index < pixels.length; index += 4) {
      if (pixels[index] !== pixels[0] || pixels[index + 1] !== pixels[1] || pixels[index + 2] !== pixels[2] || pixels[index + 3] !== pixels[3])
        return true
    }

    return false
  }, png.toString('base64'))
  expect(hasDrawing).toBe(true)
})

test('inline styling keeps later transitions and compact heads keep their node names', async ({ page }) => {
  const source = 'flowchart LR\nclassDef default fill:red;stroke:navy; A---oB\nstyle A fill:blue; B---xC'
  await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
  await expect(page.locator('#app .diagram-error')).toHaveCount(0)
  await expect(page.locator('#app figure.diagram svg text')).toContainText(['A', 'B', 'C'])
})

test('centering subgraphs preserves separation from unrelated nodes', async ({ page }) => {
  const graph = 'subgraph S0\nN2\nN6\nend\nsubgraph S2\nN0\nN8\nend\nN1-->N8\nN8-->N6\nN8-->N7\nN7-->N0'
  for (const direction of ['LR', 'RL']) {
    await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\nflowchart ${direction}\n${graph}\n\`\`\``)
    const separated = await page.locator('#app figure.diagram svg').evaluate((svg) => {
      const labels = [...svg.querySelectorAll('text')]
      const a = labels.find(text => text.textContent === 'N6')!.getBoundingClientRect()
      const b = labels.find(text => text.textContent === 'N7')!.getBoundingClientRect()
      return a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top
    })
    expect(separated).toBe(true)
  }
})

test('links between larger subgraphs preserve their whole-group ordering', async ({ page }) => {
  await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${largeSubgraphSource}\n\`\`\``)
  const ordered = await page.locator('#app').evaluate(subgraphFramesOrdered)
  expect(ordered).toBe(true)
})

test('subgraph ordering measurements survive a font redraw after target acquisition', async ({ browser, browserName }) => {
  // Long labels force different fallback/loaded metrics even on the CI image.
  const label = 'l'.repeat(100)
  const simple = `flowchart TB\nsubgraph S\nA0["${label}"]\nend\nsubgraph T\nB0["${label}"]\nend\nS-->T`
  for (const source of [simple, largeSubgraphSource]) {
    const page = await browser.newPage()
    const held: Array<import('@playwright/test').Route> = []
    let released = false
    const requested = Promise.withResolvers<void>()
    await page.route('**/*dm-sans*.woff2*', (route) => {
      if (released)
        return route.continue()
      held.push(route)
      requested.resolve()
    })
    try {
      await page.goto(`${address}scripts/fixtures/chat-rendering.html`, { waitUntil: 'domcontentloaded' })
      await page.waitForFunction(() => window.chatRendering)
      await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
      await requested.promise
      expect(await page.evaluate(() => document.fonts.status)).toBe('loading')

      // Explicitly acquire the measurement target before permitting production
      // font invalidation. No private Playwright scheduler hooks are needed.
      const app = await page.locator('#app').elementHandle()
      const original = await page.locator('#app figure.diagram svg').elementHandle()
      expect(await app!.evaluate(subgraphFramesOrdered)).toBe(true)
      released = true
      await Promise.all(held.map(route => route.continue()))
      await page.evaluate(async () => {
        await document.fonts.ready
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      })
      expect(await page.evaluate(() => [...document.fonts].some(face => face.family.includes('DM Sans') && face.status === 'loaded'))).toBe(true)
      if (browserName === 'chromium')
        expect(await original!.evaluate(element => element.isConnected)).toBe(false)

      expect(await app!.evaluate(element => element.isConnected)).toBe(true)
      expect(await app!.evaluate(subgraphFramesOrdered)).toBe(true)
    }
    finally {
      if (!released) {
        released = true
        await Promise.allSettled(held.map(route => route.continue()))
      }

      await page.close()
    }
  }
})

test('state notes retain their sides and unsupported local directions retain source', async ({ page }) => {
  for (const direction of ['TB', 'BT', 'LR', 'RL']) {
    await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\nstateDiagram-v2\ndirection ${direction}\nA-->B\nnote left of A : Left\nnote right of A : Right\n\`\`\``)
    const positioned = await page.locator('#app figure.diagram svg').evaluate((svg) => {
      const labels = [...svg.querySelectorAll('text')]
      const center = (label: string) => {
        const box = labels.find(text => text.textContent === label)!.getBoundingClientRect()
        return { x: box.x + box.width / 2, y: box.y + box.height / 2 }
      }

      const state = center('A')
      const left = center('Left')
      const right = center('Right')
      return left.x < state.x && right.x > state.x && Math.abs(left.y - state.y) < 1 && Math.abs(right.y - state.y) < 1
    })
    expect(positioned).toBe(true)
  }

  await page.evaluate(text => window.chatRendering.markdown(text), '```mermaid\nflowchart TB\nsubgraph S\ndirection LR\nA-->B\nend\n```')
  await expect(page.locator('#app .diagram-error')).toContainText('local direction')
  await expect(page.locator('#app .diagram-source')).toContainText('direction LR')
  await expect(page.locator('#app figure.diagram svg')).toHaveCount(0)
})

test('Unicode wrapping, sequence increments and large totals remain readable', async ({ page }) => {
  await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\nflowchart TD\nA["aa${'😀'.repeat(20)}"]\n\`\`\``)
  const unicode = await page.locator('#app figure.diagram svg text').allTextContents()
  expect(unicode.every(line => !/[\uD800-\uDFFF]/u.test(line))).toBe(true)
  await page.evaluate(text => window.chatRendering.markdown(text), '```mermaid\nsequenceDiagram\nautonumber 0.5 0.25\nA->>B: one\nA->>B: two\n```')
  await expect(page.locator('#app figure.diagram svg text')).toContainText(['0.5', '0.75'])
  await page.evaluate(text => window.chatRendering.markdown(text), '```mermaid\npie\n"A":1000000000000000000\n```')
  await expect(page.locator('#app figure.diagram svg text')).toContainText(['Σ', 'Total: 1,000,000,000,000,000,000'])
  expect(await page.locator('#app figure.diagram svg text').filter({ hasText: /^Σ$/ }).evaluate(el => (el as SVGTextElement).getComputedTextLength())).toBeLessThan(88)
  const quoted = '> ```mermaid\n> flowchart TD\n> A-->B\n> ```'
  await page.evaluate(text => window.chatRendering.markdown(text), quoted)
  await expect(page.locator('#app figure.diagram svg')).toHaveCount(1)
  await page.evaluate(text => window.chatRendering.markdown(text), `${quoted}\n>`)
  await expect(page.locator('#app figure.diagram svg')).toHaveCount(1)
})

test('fence closure follows parsed literals in quotes and lists', async ({ page }) => {
  const root = '```mermaid\nflowchart TD\nA-->B'
  const cases = [
    ...['    ```', '\t```', '> ```'].map(line => ({ open: `${root}\n${line}`, close: '\n```' })),
    { open: '> ```mermaid\n> flowchart TD\n> A-->B\n>     ```', close: '\n> ```\n>' },
    { open: '- Item\n\n  ```mermaid\n  flowchart TD\n  A-->B\n      ```', close: '\n  ```' },
  ]
  for (const { open, close } of cases) {
    await page.evaluate(text => window.chatRendering.markdown(text), open)
    await expect(page.locator('#app figure.diagram')).toHaveCount(0)
    await expect(page.locator('#app pre code')).toContainText('A-->B')
    await page.evaluate(text => window.chatRendering.markdown(text), open + close)
    await expect(page.locator('#app figure.diagram')).toHaveCount(1)
  }
})

test('nested activations stay inside the SVG and clear the next lifeline', async ({ page }) => {
  for (const depth of [20, 80]) {
    const source = `sequenceDiagram\nparticipant A\n${depth === 80 ? 'participant B\n' : ''}${'activate A\n'.repeat(depth)}`
    await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
    const result = await page.locator('#app figure.diagram svg').evaluate((element) => {
      const svg = element as SVGSVGElement
      const bars = [...svg.querySelectorAll('path')].filter(path => path.style.fill === 'var(--dg-data)')
      const right = Math.max(...bars.map(path => path.getBBox().x + path.getBBox().width + 0.5))
      const peer = [...svg.querySelectorAll('text')].find(text => text.textContent === 'B')
      const next = peer ? peer.getBBox().x + peer.getBBox().width / 2 : Infinity
      return { bars: bars.length, contained: right < svg.viewBox.baseVal.width, separated: right < next }
    })
    expect(result).toEqual({ bars: depth, contained: true, separated: true })
  }
})

test('sequence message labels clear wide badges and nested activations', async ({ page }) => {
  for (const number of [1000.25, 1234567890123]) {
    for (const target of ['A', 'B']) {
      const source = `sequenceDiagram\nautonumber ${number}\nA->>${target}: work`
      await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
      const separated = await page.locator('#app figure.diagram svg').evaluate((svg) => {
        const text = [...svg.querySelectorAll('text')].find(item => item.textContent === 'work')!.getBBox()
        const badge = [...svg.querySelectorAll('path')].find(item => item.style.fill === 'var(--dg-edge)' && item.style.stroke === 'none')!.getBBox()
        return text.x > badge.x + badge.width || text.y + text.height < badge.y
      })
      expect(separated).toBe(true)
    }
  }

  for (const depth of [20, 80]) {
    for (const target of ['A', 'B']) {
      const label = 'abcdefghijabcdefghijabcdefghij'
      const source = `sequenceDiagram\nparticipant A\nparticipant B\n${'activate A\n'.repeat(depth)}A->>${target}: ${label}`
      await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
      const separated = await page.locator('#app figure.diagram svg').evaluate((svg) => {
        const texts = [...svg.querySelectorAll('text')]
        const label = texts.find(item => item.textContent === 'abcdefghijabcdefghijabcdefghij')!.getBBox()
        const peer = texts.find(item => item.textContent === 'B')!.getBBox()
        return label.x + label.width < peer.x + peer.width / 2
      })
      expect(separated).toBe(true)
    }
  }
})

test('PNG export preserves invisible fills and labels while drawing their outline', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'light' })
  await page.evaluate(text => window.chatRendering.markdown(text), '\`\`\`mermaid\nflowchart TD\nA[Hidden]\nstyle A fill:none,stroke:red,color:none,stroke-width:2\n\`\`\`')
  await page.getByRole('button', { name: 'Open diagram' }).click()
  const download = page.waitForEvent('download')
  await page.getByRole('dialog', { name: 'Flowchart', exact: true }).getByRole('button', { name: 'PNG', exact: true }).click()
  const file = await download
  const parts = []
  for await (const part of (await file.createReadStream())!)
    parts.push(part)
  const pixels = await page.evaluate(async (data) => {
    const image = new Image()
    image.src = data
    await image.decode()
    const canvas = document.createElement('canvas')
    canvas.width = image.width
    canvas.height = image.height
    const ctx = canvas.getContext('2d')!
    ctx.drawImage(image, 0, 0)
    const rgba = ctx.getImageData(0, 0, image.width, image.height).data
    let red = 0
    let black = 0
    for (let offset = 0; offset < rgba.length; offset += 4) {
      if (rgba[offset + 3]! > 200 && rgba[offset]! > 200 && rgba[offset + 1]! < 30 && rgba[offset + 2]! < 30)
        red++
      if (rgba[offset + 3]! > 200 && rgba[offset]! < 30 && rgba[offset + 1]! < 30 && rgba[offset + 2]! < 30)
        black++
    }

    return { red, black }
  }, `data:image/png;base64,${Buffer.concat(parts).toString('base64')}`)
  expect(pixels.red).toBeGreaterThan(0)
  expect(pixels.black).toBe(0)
})

test('standalone SVG and PNG exports preserve measured text without app fonts', async ({ page, context }) => {
  const label = `${'l'.repeat(100)} Łódź`
  await page.evaluate(async (text) => {
    await document.fonts.load('500 13px "DM Sans Variable"', text)
    await document.fonts.ready
    await window.chatRendering.markdown(`\`\`\`mermaid\npie\n"${text}":1\n\`\`\``)
  }, label)
  await page.getByRole('button', { name: 'Open diagram' }).click()
  const viewer = page.getByRole('dialog', { name: 'Pie chart', exact: true })
  let failFonts = true
  await page.route(/\.woff2(?:\?|$)/, route => failFonts && route.request().resourceType() === 'fetch'
    ? route.fulfill({ status: 503, body: 'Temporary font failure' })
    : route.continue())
  await viewer.getByRole('button', { name: 'SVG', exact: true }).click()
  await expect(viewer.getByRole('alert')).toHaveText('Couldn’t export this diagram. Please try again.')
  await expect(viewer.getByRole('button', { name: 'SVG', exact: true })).toBeEnabled()
  failFonts = false
  const svgDownload = page.waitForEvent('download')
  await viewer.getByRole('button', { name: 'SVG', exact: true }).click()
  const svgFile = await svgDownload
  const svgParts = []
  for await (const part of (await svgFile.createReadStream())!)
    svgParts.push(part)
  const xml = Buffer.concat(svgParts).toString()
  const standalone = await context.newPage()
  let metrics: {
    x: number
    y: number
    width: number
    height: number
    detail: number
    sceneWidth: number
    ink: number[]
  }
  try {
    await standalone.route(/^https?:\/\//, route => route.abort())
    await standalone.setContent(xml)
    metrics = await standalone.evaluate(async (label) => {
      await document.fonts.ready
      const svg = document.querySelector('svg')!
      const texts = [...svg.querySelectorAll('text')]
      const text = texts.find(item => item.textContent === label)!
      const box = text.getBBox()
      const detail = texts.find(item => item.textContent === '100%' && item.getBBox().x > box.x)!.getBBox()
      return {
        x: box.x,
        y: box.y,
        width: box.width,
        height: box.height,
        detail: detail.x,
        sceneWidth: svg.viewBox.baseVal.width,
        ink: getComputedStyle(text).fill.match(/\d+/g)!.slice(0, 3).map(Number),
      }
    }, label)
    expect(metrics.x + metrics.width).toBeLessThan(metrics.detail)
    expect(metrics.x + metrics.width).toBeLessThan(metrics.sceneWidth)
    expect(xml).toContain('data:font/woff2;base64,')
    expect(await standalone.evaluate(() => [...document.fonts].filter(face => face.family.includes('DM Sans') && face.status === 'loaded').length)).toBeGreaterThan(0)
  }
  finally {
    await standalone.close()
  }

  const pngDownload = page.waitForEvent('download')
  await viewer.getByRole('button', { name: 'PNG', exact: true }).click()
  const pngFile = await pngDownload
  const pngParts = []
  for await (const part of (await pngFile.createReadStream())!)
    pngParts.push(part)
  const pixels = await page.evaluate(async ({ data, metrics }) => {
    const image = new Image()
    image.src = data
    await image.decode()
    const canvas = document.createElement('canvas')
    canvas.width = image.width
    canvas.height = image.height
    const ctx = canvas.getContext('2d')!
    ctx.drawImage(image, 0, 0)
    const ratio = image.width / metrics.sceneWidth
    const rgba = ctx.getImageData(0, 0, image.width, image.height).data
    let right = -1
    for (let y = Math.max(0, Math.floor(metrics.y * ratio) - 2); y < Math.min(image.height, Math.ceil((metrics.y + metrics.height) * ratio) + 2); y++) {
      for (let x = Math.max(0, Math.floor(metrics.x * ratio)); x < image.width; x++) {
        const offset = (y * image.width + x) * 4
        if (rgba[offset + 3]! > 200 && metrics.ink.every((value, channel) => Math.abs(rgba[offset + channel]! - value) < 12))
          right = Math.max(right, x)
      }
    }

    return { right: right / ratio, detail: metrics.detail, expectedRight: metrics.x + metrics.width }
  }, { data: `data:image/png;base64,${Buffer.concat(pngParts).toString('base64')}`, metrics })
  expect(pixels.right).toBeGreaterThan(pixels.expectedRight - 6)
  expect(pixels.right).toBeLessThan(pixels.detail)
})

test('large two-dimensional scenes remain visible in a card and the full-screen viewer', async ({ page }) => {
  const source = `flowchart LR\n${
    Array.from({ length: 90 }, (_, index) => `N${index}[${'W'.repeat(28)}]-->N${index + 1}`).join('\n')
  }\nN50["${Array.from({ length: 230 }).fill('A descriptive step').join('<br>')}"]`
  await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
  await expect(page.locator('#app figure.diagram svg')).toBeVisible()
  await page.getByRole('button', { name: 'Open diagram' }).click()
  await expect(page.locator('.diagram-stage svg')).toBeVisible()
  await page.getByRole('button', { name: 'Close' }).click()
})

test('pie legends retain zero categories with colors matching their positive arcs', async ({ page }) => {
  for (const showData of [false, true]) {
    const source = `pie${showData ? ' showData' : ''}\n"No jobs":0\n"Completed":1\n"Failed":0\n"Waiting":1`
    await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
    const result = await page.locator('#app figure.diagram svg').evaluate((svg) => {
      const paths = [...svg.querySelectorAll('path')].filter(item => item.style.fill.startsWith('var(--dg-series-'))
      const wedges = paths.filter(item => item.getBBox().width > 20)
      return {
        texts: [...svg.querySelectorAll('text')].map(item => item.textContent),
        wedges: wedges.map(item => item.style.fill),
        swatches: paths.filter(item => !wedges.includes(item)).map(item => item.style.fill),
      }
    })
    for (const label of ['No jobs', 'Completed', 'Failed', 'Waiting'])
      expect(result.texts).toContain(label)
    expect(result.texts.filter(text => text === (showData ? '0% · 0' : '0%'))).toHaveLength(2)
    expect(result.wedges).toEqual(['var(--dg-series-1)', 'var(--dg-series-3)'])
    expect(result.swatches).toEqual([0, 1, 2, 3].map(index => `var(--dg-series-${index})`))
  }
})

test('state class suffixes style their target without entering transition labels', async ({ page }) => {
  for (const label of ['', ' : proceed']) {
    const source = `stateDiagram-v2\nclassDef critical fill:red\nA --> B:::critical${label}`
    await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
    const result = await page.locator('#app figure.diagram svg').evaluate((svg) => {
      const texts = [...svg.querySelectorAll('text')].map(item => item.textContent)
      const red = [...svg.querySelectorAll('path')].filter(item => item.style.fill === 'red').length
      return { texts, red }
    })
    expect(result.red).toBe(1)
    expect(result.texts).toContain('B')
    expect(result.texts.some(text => text?.includes('critical'))).toBe(false)
    if (label)
      expect(result.texts).toContain('proceed')
  }
})

test('horizontal cluster titles fit their boxes without hiding neighboring titles', async ({ page }) => {
  for (const direction of ['LR', 'RL']) {
    for (const empty of [false, true]) {
      const source = `flowchart ${direction}\nsubgraph S[Long descriptive group title]\n${empty ? '' : 'A[Go]\n'}end\nsubgraph T[Another group]\n${empty ? '' : 'B[Done]\n'}end\nS --> T`
      await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
      const contained = await page.locator('#app figure.diagram svg').evaluate((svg) => {
        const boxes = [...svg.querySelectorAll('path')].filter(path => path.style.fill === 'var(--dg-cluster)' && path.style.stroke !== 'none')
        return ['Long descriptive group title', 'Another group'].every((label, index) => {
          const text = [...svg.querySelectorAll('text')].find(item => item.textContent === label)!.getBBox()
          const box = boxes[index]!.getBBox()
          return text.x >= box.x && text.x + text.width <= box.x + box.width
        })
      })
      expect(contained).toBe(true)
    }
  }
})

for (const manual of [false, true]) {
  test(`an open viewer updates its geometry after delayed app fonts load (manual=${manual})`, async ({ browser, browserName }) => {
    const page = await browser.newPage({ viewport: { width: 1000, height: 800 } })
    const held: Array<import('@playwright/test').Route> = []
    let released = false
    await page.route('**/*dm-sans*.woff2*', (route) => {
      if (released)
        return route.continue()
      held.push(route)
    })
    try {
      await page.goto(`${address}scripts/fixtures/chat-rendering.html`, { waitUntil: 'domcontentloaded' })
      await page.waitForFunction(() => window.chatRendering)
      await page.evaluate(source => window.chatRendering.markdown(source), `\`\`\`mermaid\npie\n"${'l'.repeat(100)} Łódź":1\n"Other":1\n\`\`\``)
      await page.getByRole('button', { name: 'Open diagram' }).click()
      const viewer = page.locator('.diagram-stage svg')
      await expect(viewer).toBeVisible()
      const before = await viewer.getAttribute('viewBox')
      const stage = page.locator('.diagram-stage')
      const drawing = page.locator('.diagram-stage > div')
      if (manual) {
        await page.getByRole('button', { name: 'Zoom in' }).click()
        const area = await stage.boundingBox()
        await page.mouse.move(area!.x + area!.width / 2, area!.y + area!.height / 2)
        await page.mouse.down()
        await page.mouse.move(area!.x + area!.width / 2 + 50, area!.y + area!.height / 2 + 20)
        await page.mouse.up()
      }

      const transform = await drawing.evaluate(element => element.style.transform)
      expect(held.length).toBeGreaterThan(0)
      released = true
      await Promise.all(held.map(route => route.continue()))
      await page.evaluate(async () => {
        await document.fonts.load('500 14px "DM Sans Variable"', 'l'.repeat(100))
        await document.fonts.ready
        await new Promise(resolve => requestAnimationFrame(resolve))
      })
      const card = page.locator('#app figure.diagram svg')
      if (browserName === 'chromium')
        await expect(card).not.toHaveAttribute('viewBox', before!)
      await expect(viewer).toHaveAttribute('viewBox', (await card.getAttribute('viewBox'))!)
      if (manual) {
        expect(await drawing.evaluate(element => element.style.transform)).toBe(transform)
      }
      else {
        const centered = await stage.evaluate((stage) => {
          const area = stage.getBoundingClientRect()
          const drawing = stage.querySelector('svg')!.getBoundingClientRect()
          return Math.abs(drawing.left + drawing.right - area.left - area.right) < 1 && Math.abs(drawing.top + drawing.bottom - area.top - area.bottom) < 1
        })
        expect(centered).toBe(true)
      }
    }
    finally {
      if (!released) {
        released = true
        await Promise.allSettled(held.map(route => route.continue()))
      }

      await page.close()
    }
  })
}

test('nested sequence backgrounds paint the inner highlight above the outer one after delayed fonts load', async ({ browser, browserName }) => {
  const page = await browser.newPage()
  const held: Array<import('@playwright/test').Route> = []
  let released = false
  await page.route('**/*.woff2*', (route) => {
    if (released)
      return route.continue()
    held.push(route)
  })
  try {
    await page.goto(`${address}scripts/fixtures/chat-rendering.html`, { waitUntil: 'domcontentloaded' })
    await page.waitForFunction(() => window.chatRendering)
    // A short label can keep identical geometry with the CI image's fallback font.
    const label = `${'l'.repeat(100)} Łódź`
    await page.evaluate(source => window.chatRendering.markdown(source), `\`\`\`mermaid\nsequenceDiagram\nparticipant A\nrect rgb(255,0,0)\nrect rgb(0,255,0)\nA->>A: ${label}\nend\nend\n\`\`\``)
    const svg = page.locator('#app figure.diagram svg')
    await expect(svg).toBeVisible()
    const original = await svg.elementHandle()
    await expect.poll(() => held.length).toBeGreaterThan(0)
    expect(await page.evaluate(() => document.fonts.status)).toBe('loading')
    released = true
    await Promise.all(held.map(route => route.continue()))
    await page.evaluate(async () => {
      await document.fonts.ready
      // Font loading replaces the SVG; let its reactive render finish before measuring.
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    })
    expect(await page.evaluate(() => [...document.fonts].some(face => face.family.includes('DM Sans') && face.status === 'loaded'))).toBe(true)
    // Chromium's changed font metrics replace this SVG; WebKit can retain identical HTML.
    if (browserName === 'chromium')
      await expect.poll(() => original!.evaluate(element => element.isConnected)).toBe(false)

    const point = await svg.evaluate((svg) => {
      const area = svg.getBoundingClientRect()
      const frames = [...svg.querySelectorAll('path')].filter(path => !!path.style.opacity && path.style.fill !== 'none').map(path => path.getBoundingClientRect()).sort((a, b) => a.top - b.top)
      return { x: Math.round(frames[1]!.left - area.left + 12), y: Math.round(frames[1]!.bottom - area.top - 12) }
    })
    const png = await svg.screenshot({ animations: 'disabled' })
    const color = await page.evaluate(async ({ data, point }) => {
      const image = new Image()
      image.src = `data:image/png;base64,${data}`
      await image.decode()
      const canvas = document.createElement('canvas')
      canvas.width = image.width
      canvas.height = image.height
      const context = canvas.getContext('2d')!
      context.drawImage(image, 0, 0)
      return [...context.getImageData(point.x, point.y, 1, 1).data]
    }, { data: png.toString('base64'), point })
    expect(color[1]).toBeGreaterThan(color[0]!)
  }
  finally {
    if (!released) {
      released = true
      await Promise.allSettled(held.map(route => route.continue()))
    }

    await page.close()
  }
})

test('nested sequence frames enclose short and empty children including unused participants', async ({ page }) => {
  const cases = [
    { source: 'sequenceDiagram\nparticipant A\nloop Outer\nloop Inner\nA->>A: Hi\nend\nend', texts: 7 },
    { source: 'sequenceDiagram\nparticipant A\nloop Outer\nloop Inner\nend\nend', texts: 6 },
    { source: 'sequenceDiagram\nparticipant A\nparticipant B\nparticipant C\nloop Outer\nA->>A: Before\nrect rgb(255,0,0)\nend\nend', texts: 9 },
  ]
  for (const { source, texts } of cases) {
    await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${source}\n\`\`\``)
    const svg = page.locator('#app figure.diagram svg')
    await expect(svg.locator('text')).toHaveCount(texts)
    const frames = await svg.evaluate(svg => [...svg.querySelectorAll('path')].filter(path =>
      path.getAttribute('d')?.trim().endsWith('Z')
      && ((path.style.stroke === 'var(--dg-cluster-line)' && Number.parseFloat(path.style.strokeWidth) === 1.25) || (!!path.style.opacity && path.style.fill !== 'none'))).map((path) => {
      const box = path.getBoundingClientRect()
      return {
        left: box.left,
        right: box.right,
        top: box.top,
        bottom: box.bottom,
      }
    }).sort((a, b) => a.top - b.top))
    expect(frames).toHaveLength(2)
    expect(frames[1]!.left).toBeGreaterThan(frames[0]!.left)
    expect(frames[1]!.right).toBeLessThan(frames[0]!.right)
    expect(frames[1]!.top).toBeGreaterThan(frames[0]!.top)
    expect(frames[1]!.bottom).toBeLessThan(frames[0]!.bottom)
  }
})

test('group frames preserve membership across ranks in every direction', async ({ page }) => {
  const cases = [
    { body: 'subgraph S1\nN2\nN8\nend\nsubgraph S2\nN0\nN9\nend\nN3-->N8\nN3-->N7\nN10-->N0', members: [['N2', 'N8'], ['N0', 'N9']], outside: ['N3', 'N7', 'N10'] },
    { body: 'subgraph S0\nN0\nN8\nend\nsubgraph S1\nN1\nN6\nend\nsubgraph S2\nN3\nend\nS2-->S0\nS0-->N6\nN0-->N3', members: [['N0', 'N8'], ['N1', 'N6'], ['N3']], outside: [] },
  ]
  for (const direction of ['TB', 'BT', 'LR', 'RL']) {
    for (const { body, members, outside } of cases) {
      await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\nflowchart ${direction}\n${body}\n\`\`\``)
      const svg = page.locator('#app figure.diagram svg')
      await expect(svg.locator('text')).toHaveCount(members.flat().length + outside.length + members.length)
      const errors = await svg.evaluate((svg, { members, outside }) => {
        const paths = [...svg.querySelectorAll('path')]
        const groups = paths.filter(path => path.style.fill === 'var(--dg-cluster)' && path.style.stroke === 'var(--dg-cluster-line)').map(path => path.getBoundingClientRect())
        const nodes = paths.filter(path => path.classList.contains('diagram-raised')).map(path => path.getBoundingClientRect())
        const disjoint = (a: DOMRect, b: DOMRect) => a.right <= b.left + 0.01 || b.right <= a.left + 0.01 || a.bottom <= b.top + 0.01 || b.bottom <= a.top + 0.01
        const errors: string[] = []
        if (groups.length !== members.length)
          errors.push('Missing group frames')
        for (const title of [...svg.querySelectorAll('text')].filter(text => /^S\d$/.test(text.textContent ?? ''))) {
          if (nodes.some(node => !disjoint(title.getBoundingClientRect(), node)))
            errors.push('Group title overlaps a node')
        }

        for (const [index, group] of groups.entries()) {
          for (const peer of groups.slice(index + 1)) {
            if (!disjoint(group, peer))
              errors.push('Overlapping peer groups')
          }

          for (const name of [...members.flat(), ...outside]) {
            const label = [...svg.querySelectorAll('text')].find(text => text.textContent === name)!.getBoundingClientRect()
            const x = (label.left + label.right) / 2
            const y = (label.top + label.bottom) / 2
            const node = nodes.find(node => node.left <= x && x <= node.right && node.top <= y && y <= node.bottom)!
            const own = members[index]!.includes(name)
            const correct = own
              ? node.left >= group.left - 0.01 && node.right <= group.right + 0.01 && node.top >= group.top - 0.01 && node.bottom <= group.bottom + 0.01
              : disjoint(node, group)
            if (!correct)
              errors.push(`Wrong membership for ${name}`)
          }
        }

        return errors
      }, { members, outside })
      expect(errors, `${direction}: ${body}`).toEqual([])
    }
  }
})

test('multiline flag labels stay inside their outline in every direction', async ({ page }) => {
  for (const direction of ['TD', 'BT', 'LR', 'RL']) {
    for (const lines of [1, 5, 11]) {
      const label = Array.from({ length: lines }).fill('Hello').join('<br>')
      await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\nflowchart ${direction}\nA>"${label}"]\n\`\`\``)
      await expect(page.locator('#app figure.diagram svg tspan')).toHaveCount(lines)
      const contained = await page.locator('#app figure.diagram svg').evaluate((svg) => {
        const path = svg.querySelector<SVGPathElement>('path.diagram-raised')!
        const outline = path.getBBox()
        const notch = outline.x + outline.height / 3
        const inverse = (svg as SVGSVGElement).getScreenCTM()!.inverse()
        return [...svg.querySelectorAll('tspan')].every((span) => {
          const box = span.getBoundingClientRect()
          const left = new DOMPoint(box.left, box.top).matrixTransform(inverse).x
          return left >= notch + 2
        })
      })
      expect(contained, `${direction} ${lines} lines`).toBe(true)
    }
  }
})

test('graph links and loops meet every supported shape outline in all directions', async ({ page }) => {
  const shapes = ['rect', 'rounded', 'stadium', 'subroutine', 'cylinder', 'circle', 'double-circle', 'diamond', 'hexagon', 'lean-r', 'lean-l', 'trap-b', 'trap-t', 'flag', 'doc', 'start', 'stop', 'fork', 'choice']
  for (const direction of ['TB', 'BT', 'LR', 'RL']) {
    for (const shape of shapes) {
      const node = `A@{shape: ${shape}, label: "Ready?"}`
      const header = shape === 'choice' ? `stateDiagram-v2\ndirection ${direction}\nstate A <<choice>>` : `flowchart ${direction}`
      const graphs = shape === 'choice' ? ['A --> A : retry', 'A --> B', 'B --> A'] : [`${node} -->|retry| A`, `${node} --> B[Peer]`, `B[Peer] --> ${node}`]
      for (const graph of graphs) {
        await page.evaluate(text => window.chatRendering.markdown(text), `\`\`\`mermaid\n${header}\n${graph}\n\`\`\``)
        const attached = await page.locator('#app figure.diagram svg').evaluate((svg) => {
          const paths = [...svg.querySelectorAll('path')]
          const curve = paths.find(path => path.style.stroke === 'var(--dg-edge)' && path.style.fill === 'none')!
          const head = paths.find(path => path.style.fill === 'var(--dg-edge)')!
          const outlines = paths.filter(path => !path.closest('defs') && path.style.stroke && path.style.stroke !== 'none' && path.style.stroke !== 'var(--dg-edge)')
          return [curve.getPointAtLength(0), head.getPointAtLength(0)].every(point => outlines.some(path => path.isPointInStroke(new DOMPoint(point.x, point.y))))
        })
        expect(attached, `${direction} ${shape}: ${graph}`).toBe(true)
      }
    }
  }
})
test('a live wide table pins both axes, retains a selection and exports the latest rows', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 740 })
  const source = `| Train | Departure | Arrival | Via | Seats | Price |\n|---|---|---|---|---|---|\n${Array.from({ length: 28 }, (_, i) => `| T${i} | 10:00 | 12:00 | Paris | 36 | 21 € |`).join('\n')}`
  await page.evaluate(async (source) => {
    Object.defineProperty(navigator, 'clipboard', {
      value: {
        write: async ([item]: ClipboardItem[]) => {
          document.body.dataset.clip = await (await item!.getType('text/plain')).text()
          document.body.dataset.html = await (await item!.getType('text/html')).text()
        },
      },
    })
    window.chatRendering.startConversation('Trains')
    await window.chatRendering.streamReply(source)
  }, source)
  const grid = page.locator('.reply-grid').first()
  const pane = grid.locator('.markdown-table')
  // The first view ends on a column boundary, never on a sliver of the next column.
  const edges = await pane.evaluate((el) => {
    const right = el.getBoundingClientRect().right
    return [...el.querySelectorAll('thead th')].map(cell => Math.abs(cell.getBoundingClientRect().right - right))
  })
  expect(Math.min(...edges)).toBeLessThan(1.5)
  await page.locator('.activity-scroll').evaluate(el => el.scrollTop = 320)
  await pane.evaluate(el => el.scrollLeft = el.scrollWidth)
  await expect(grid).toHaveClass(/more-left/)
  await expect(grid).toHaveClass(/pin-first/)
  const corner = grid.locator('th').first()
  await expect.poll(() => corner.evaluate(el => Math.round(el.getBoundingClientRect().top))).toBeLessThan(3)
  await expect.poll(() => corner.evaluate(el => Math.round(el.getBoundingClientRect().left))).toBeLessThan(25)
  await grid.getByText('T10', { exact: true }).click()
  await expect(grid.locator('tr.row-picked')).toContainText('T10')
  await page.locator('.activity-scroll').evaluate(el => el.scrollTop = 0)
  await grid.getByRole('button', { name: 'Expand table' }).click()
  const modal = page.getByRole('dialog', { name: 'Expanded table' })
  await expect(modal).toBeVisible()
  await modal.locator('.markdown-table').evaluate(el => el.scrollLeft = 120)
  await modal.locator('tbody td').first().evaluate((el) => {
    const range = new Range()
    range.selectNodeContents(el)
    getSelection()!.removeAllRanges()
    getSelection()!.addRange(range)
  })
  await page.evaluate(text => window.chatRendering.streamReply(text), `${source}\n| T28 | 12:00 | 13:30 | Lyon | 12 | =1 |\n`)
  await expect(modal.locator('tbody tr')).toHaveCount(29)
  expect(await page.evaluate(() => getSelection()?.toString())).toBe('T0')
  expect(await modal.locator('.markdown-table').evaluate(el => el.scrollLeft)).toBe(120)
  await modal.getByRole('button', { name: 'Copy CSV' }).click()
  await expect.poll(() => page.locator('body').getAttribute('data-clip')).toContain('"T28","12:00","13:30","Lyon","12","\'=1"')
  expect(await page.locator('body').getAttribute('data-html')).toContain('<td>T28</td><td>12:00</td><td>13:30</td><td>Lyon</td><td>12</td><td>\'=1</td>')
  await modal.getByRole('button', { name: 'Close table' }).click()
  await expect(modal).toHaveCount(0)
  await expect(grid.locator('.row-picked')).toContainText('T10')
  expect(await pane.evaluate(el => el.scrollLeft)).toBeGreaterThan(0)
})

test('incomplete markup is provisional, without changing code or the final source', async ({ page }) => {
  await page.evaluate(() => window.chatRendering.startConversation('Question'))
  const reply = page.locator('.activity-message .markdown')
  await page.evaluate(() => window.chatRendering.streamReply('See **bold'))
  await expect(reply.locator('strong')).toHaveText('bold')
  await page.evaluate(() => window.chatRendering.streamReply('See [the docs](https://exam'))
  await expect(reply).toHaveText('See the docs')
  await page.evaluate(() => window.chatRendering.streamReply('```js\nconst ids = [42'))
  await expect(reply.locator('code')).toHaveText('const ids = [42')
  for (const prefix of ['> ```js\n> ', '1. ```js\n   ']) {
    await page.evaluate(text => window.chatRendering.streamReply(text), `${prefix}let a = [123`)
    await expect(reply.locator('code')).toHaveText('let a = [123')
  }

  await page.evaluate(() => window.chatRendering.streamReply('See `docs` and [link](https://exam'))
  await expect(reply).toHaveText('See docs and link')
  for (const partial of ['Intro\n\n| Trajet | Du', 'Intro\n\n| Trajet | Durée |\n', 'Intro\n\n| Trajet | Durée |\n| --- | -', 'Intro\n\n| Trajet | Durée |\n| --- | --- |\n| A | 1']) {
    await page.evaluate(text => window.chatRendering.streamReply(text), partial)
    await expect(reply).toHaveText('Intro')
  }

  await page.evaluate(() => window.chatRendering.streamReply('Intro\n\n| Trajet | Durée |\n| --- | --- |\n| A | 1 h |\n| B'))
  await expect(reply.locator('tbody tr')).toHaveCount(1)
  await page.evaluate(() => window.chatRendering.streamReply('Intro\n\n| Trajet | Durée |\n| --- | --- |\n| A | 1 h |\n| B | 2 h |\n'))
  await expect(reply.locator('tbody tr')).toHaveCount(2)

  await page.evaluate(() => window.chatRendering.streamReply('See **bold', true))
  await expect(reply).toHaveText('See **bold')
})

test('a completed link keeps the label the reader already saw at full opacity', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  const reply = page.locator('.activity-message .markdown')
  await page.evaluate(async () => {
    window.chatRendering.startConversation('Question')
    const animate = Element.prototype.animate
    Element.prototype.animate = function (this: Element, ...args: Parameters<Element['animate']>) {
      if (this.matches('a'))
        document.body.dataset.faded = this.textContent ?? ''
      return animate.apply(this, args)
    }

    await window.chatRendering.streamReply('See **[the docs](https://exam')
  })
  await expect(reply.locator('strong')).toHaveText('the docs')
  await page.evaluate(() => window.chatRendering.streamReply('See **[the docs](https://example.com)** and more'))
  await expect(reply.locator('strong a')).toHaveText('the docs')
  expect(await page.locator('body').getAttribute('data-faded')).toBeNull()
})

test('closing emphasis fades only the words that were not on screen yet', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  const fading = await page.evaluate(async () => {
    window.chatRendering.startConversation('Question')
    await window.chatRendering.streamReply('Say the')
    await window.chatRendering.streamReply('Say *the docs*')
    const em = document.querySelector('.activity-message .markdown em')!
    const starts = [...CSS.highlights.values()].flatMap(highlight => [...highlight]).filter(range => range.startContainer.parentElement === em).map(range => range.startOffset)
    return { starts, animated: em.getAnimations().length }
  })
  expect(fading).toEqual({ starts: [3], animated: 0 })
})

test('a wide first column scrolls away instead of covering the table', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 740 })
  const label = 'A very long first column label'
  await page.evaluate(async (label) => {
    window.chatRendering.startConversation('Wide')
    await window.chatRendering.streamReply(`| ${label} | B | C | D |\n|---|---|---|---|\n| ${label} | 1 | 2 | 3 |\n`, true)
  }, label)
  const grid = page.locator('.reply-grid').first()
  const pane = grid.locator('.markdown-table')
  await expect(grid).not.toHaveClass(/pin-first/)
  await pane.evaluate(el => el.scrollLeft = el.scrollWidth)
  await expect(grid).toHaveClass(/more-left/)
  const [cell, edge] = await pane.evaluate(el => [el.querySelector('th')!.getBoundingClientRect().left, el.getBoundingClientRect().left])
  expect(cell).toBeLessThan(edge! - 40)
})

test('a link in the expanded table goes through the reply link handler', async ({ page }) => {
  await page.evaluate(async () => {
    window.chatRendering.startConversation('Links')
    await window.chatRendering.streamReply('| Doc | Note |\n|---|---|\n| [Guide](https://example.com/guide) | ok |', true)
  })
  const grid = page.locator('.reply-grid').first()
  await grid.getByRole('link', { name: 'Guide' }).evaluate((link) => {
    link.addEventListener('click', (event) => {
      event.preventDefault()
      document.body.dataset.followed = link.getAttribute('href')!
    })
  })
  await grid.getByRole('button', { name: 'Expand table' }).click()
  const modal = page.getByRole('dialog', { name: 'Expanded table' })
  await modal.getByRole('link', { name: 'Guide' }).click()
  await expect(page.locator('body')).toHaveAttribute('data-followed', 'https://example.com/guide')
  await expect(modal).toBeVisible()
})

test('interactive replies preserve focused edits while streaming, with local draft and text fallback', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 750 })
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply != null)
  const open = 'Before\n\n```cairn-ui\n'
  const source = JSON.stringify({
    version: 1,
    id: 'pricing',
    summary: 'Monthly estimates',
    nodes: [
      {
        id: 'servers',
        kind: 'slider',
        label: 'Servers',
        min: 1,
        max: 10,
        step: 0.5,
        value: 3,
      },
      {
        id: 'price',
        kind: 'metric',
        label: 'Monthly cost',
        unit: 'EUR',
        value: ['*', ['get', 'servers'], 42],
      },
      {
        id: 'note',
        kind: 'text',
        label: '<img src="https://example.test/">',
        visible: ['gt', ['get', 'servers'], 3],
      },
    ],
  })
  const completed = `${open}${source}\n\`\`\``
  await page.evaluate(text => window.setReply(text), open + source)
  const reply = page.getByRole('region', { name: 'Interactive reply' })
  await expect(reply).toContainText('Receiving interactive reply')
  const field = reply.getByRole('textbox', { name: 'Servers' })
  await expect(field).toHaveCount(0)
  await page.evaluate(text => window.setReply(text), completed)
  await field.fill('4,5')
  await expect(reply.getByText('189 EUR', { exact: true })).toBeVisible()
  await expect(reply.locator('img')).toHaveCount(0)
  await page.evaluate(text => window.setReply(text), `${completed}\n\nAfter`)
  await expect(page.getByText('After')).toBeVisible()
  await expect(field).toBeFocused()
  await expect(field).toHaveValue('4,5')
  await page.evaluate(text => window.setReply(text), completed + '\n\nAfter'.repeat(70))
  await expect(page.getByText('After', { exact: true })).toHaveCount(70)
  await expect(field).toBeInViewport()
  await expect(page.locator('output')).toHaveText('')
  const add = reply.getByRole('button', { name: 'Add results to draft' })
  await add.click()
  await expect(page.locator('output')).toContainText('Monthly cost: 189 EUR')
  await field.fill('-')
  await expect(add).toBeDisabled()
  await reply.getByRole('button', { name: 'Reset' }).click()
  await expect(field).toHaveValue('3')
  await expect(reply.getByText('126 EUR', { exact: true })).toBeVisible()
  await reply.getByRole('button', { name: 'Text only' }).click()
  await expect(field).toHaveCount(0)
  await expect(reply.getByText('Monthly estimates', { exact: true })).toBeVisible()
  await expect(page.locator('body')).toHaveJSProperty('scrollWidth', 320)
})

test('interactive replies link table state to metrics, navigate tabs and isolate incompatible blocks', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply != null)
  const source = JSON.stringify({
    version: 1,
    id: 'preview',
    summary: 'CI explorer',
    nodes: [
      {
        kind: 'jump',
        id: 'shortcut',
        label: 'Go to jobs',
        target: 'jobs',
      },
      {
        kind: 'tabs',
        id: 'pages',
        label: 'Views',
        children: [
          {
            kind: 'stack',
            id: 'intro',
            label: 'About',
            children: [{ kind: 'text', id: 'lead', label: 'View CI data.' }],
          },
          {
            kind: 'stack',
            id: 'results',
            label: 'Results',
            children: [
              {
                kind: 'chart',
                plot: 'line',
                id: 'jobs',
                label: 'Job times',
                source: 'Simulated',
                columns: [
                  { id: 'job', label: 'Name', type: 'string' },
                  {
                    id: 'duration',
                    label: 'Duration',
                    type: 'number',
                    unit: 'min',
                  },
                ],
                rows: [{ id: 'tests', cells: ['Tests', 7] }, { id: 'build', cells: ['Build', 2] }],
              },
              {
                kind: 'metric',
                id: 'shown',
                label: 'Visible',
                value: ['field', ['get', 'jobs'], 'count'],
              },
            ],
          },
        ],
      },
    ],
  })
  const blocks = [source, '{"version":42,"id":"new","summary":"Unknown widget"}']
  await page.evaluate(text => window.setReply(text), blocks.map(body => `\`\`\`cairn-ui\n${body}\n\`\`\``).join('\n\n'))
  await expect(page.getByText('Unknown widget', { exact: true })).toBeVisible()
  await expect(page.getByText(/unsupported version/)).toBeVisible()
  expect(await page.evaluate(() => window.replyEventCounts().unsupported)).toBe(1)
  await page.getByRole('button', { name: 'Go to jobs' }).click()
  await expect(page.getByRole('tab', { name: 'Results' })).toHaveAttribute('aria-selected', 'true')
  await expect(page.locator('figure polyline')).toBeVisible()
  const table = page.getByRole('table', { name: 'Job times' })
  await table.getByRole('button', { name: /Duration/ }).click()
  await expect(table.getByRole('row').nth(1)).toContainText('Build')
  await table.getByLabel('Select tests').check()
  await page.getByLabel('Search rows').fill('bui')
  await expect(page.locator('[data-reply-node="shown"]')).toContainText('1')
  await expect(table.getByRole('row')).toHaveCount(2)
  await table.getByRole('button', { name: /Build/ }).click()
  await expect(table.getByRole('button', { name: 'Copy row' })).toBeVisible()
  await table.getByRole('button', { name: /Filter by Duration/ }).click()
  await expect(page.getByLabel('Exact value')).toHaveValue('2')
  await page.getByRole('button', { name: 'Add results to draft' }).click()
  await expect(page.locator('output')).toContainText('Job times: tests')
  await expect(page.locator('body')).toHaveJSProperty('scrollWidth', 390)
})

test('interactive replies mobile rendering measurements', async ({ page }, testInfo) => {
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply != null)
  const metrics = []
  for (const width of [320, 390]) {
    await page.setViewportSize({ width, height: 844 })
    const timings = await page.evaluate(async () => {
      const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
      const ready = async (selector: string) => {
        for (let i = 0; i < 60; i++) {
          await frame()
          const target = document.querySelector<HTMLElement>(selector)
          if (target && target.getBoundingClientRect().height > 0)
            return target
        }

        throw new Error(`Missing render target ${selector}`)
      }

      window.setReply('')
      await frame()
      await document.fonts.ready
      const summary = 'Parallel jobs can shorten the test run.'
      const block = JSON.stringify({
        version: 1,
        id: 'run',
        summary: 'Estimated CI time',
        nodes: [
          { id: 'parallel', kind: 'toggle', label: 'Run suites together' },
          {
            id: 'time',
            kind: 'bar',
            label: 'Duration',
            unit: 'min',
            value: ['if', ['get', 'parallel'], 10, 18],
            max: 18,
          },
          {
            id: 'saved',
            kind: 'metric',
            label: 'Time saved',
            unit: 'min',
            value: ['-', 18, ['get', 'time']],
          },
        ],
      })
      const start = performance.now()
      window.setReply(summary)
      const paragraph = await ready('.activity-message .markdown p')
      const firstProseMs = performance.now() - start
      const top = paragraph.getBoundingClientRect().top
      window.setReply(`${summary}\n\n\`\`\`cairn-ui\n${block}\n`)
      await ready('[data-interactive-reply]')
      const close = performance.now()
      window.setReply(`${summary}\n\n\`\`\`cairn-ui\n${block}\n\`\`\``)
      const toggle = await ready('[role=switch]')
      const firstControlMs = performance.now() - start
      const closeToControlMs = performance.now() - close
      const paragraphShiftPx = Math.abs(document.querySelector('.activity-message .markdown p')!.getBoundingClientRect().top - top)
      const latencies = []
      for (let i = 0; i < 15; i++) {
        const input = performance.now()
        toggle.click()
        const amount = await ready('[data-reply-node=time] strong')
        if (amount.textContent?.trim() !== (i % 2 ? '18 min' : '10 min'))
          throw new Error('Expected the new value by the next frame')
        latencies.push(performance.now() - input)
      }

      latencies.sort((a, b) => a - b)
      return {
        firstProseMs,
        firstControlMs,
        closeToControlMs,
        paragraphShiftPx,
        inputToFrameMedianMs: latencies[7],
        inputToFrameMaxMs: latencies.at(-1),
        documentLength: block.length,
        usedJSHeapBytes: (performance as Performance & { memory?: { usedJSHeapSize: number } }).memory?.usedJSHeapSize ?? null,
      }
    })
    metrics.push({ width, ...timings })
    await page.screenshot({ path: testInfo.outputPath(`interactive-${width}.png`), animations: 'disabled' })
  }

  await testInfo.attach('interactive-rendering', { contentType: 'application/json', body: JSON.stringify(metrics) })
})

test('interactive replies preserve compatible corrections, validate choices and discard stale inputs', async ({ page }) => {
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply != null)
  const source = JSON.stringify({
    version: 1,
    id: 'preferences',
    summary: 'Test preferences',
    nodes: [
      {
        id: 'modes',
        kind: 'multi',
        label: 'Target',
        min: 1,
        max: 1,
        options: [{ id: 'phone', label: 'Phone', recommended: true }, { id: 'desktop', label: 'Desktop' }],
      },
      {
        id: 'note',
        kind: 'input',
        label: 'Note',
        required: true,
      },
      {
        id: 'comment',
        kind: 'input',
        label: 'Comment',
        disabled: true,
        help: 'Comments closed',
      },
    ],
  })
  const block = `\`\`\`cairn-ui\n${source}\n\`\`\``
  await page.evaluate(text => window.setReply(text), block)
  const phone = page.getByRole('checkbox', { name: /Phone/ })
  const desktop = page.getByRole('checkbox', { name: 'Desktop' })
  await expect(page.getByRole('textbox', { name: 'Comment' })).toBeDisabled()
  await expect(page.getByText('Unavailable · Comments closed', { exact: true })).toBeVisible()
  const note = page.getByRole('textbox', { name: 'Note' })
  const add = page.getByRole('button', { name: 'Add results to draft' })
  await expect(phone).not.toBeChecked()
  await expect(add).toBeDisabled()
  await phone.check()
  await note.fill('Keep this comment')
  await expect(add).toBeEnabled()
  await page.evaluate(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: async (value: string) => { document.body.dataset.copied = value } },
    })
  })
  await page.getByRole('button', { name: 'Copy message' }).click()
  await expect(page.locator('body')).toHaveAttribute('data-copied', /Test preferences/)
  await expect(page.locator('body')).not.toHaveAttribute('data-copied', /cairn-ui|Keep this comment/)
  await note.focus()
  await page.evaluate(text => window.setReply(text), block.replace('Test preferences', 'Updated preferences'))
  await expect(note).toBeFocused()
  await expect(note).toHaveValue('Keep this comment')
  await expect(phone).toBeChecked()
  await desktop.check()
  await expect(add).toBeDisabled()
  await desktop.uncheck()
  await expect(add).toBeEnabled()
  await page.evaluate(text => window.setReply(text), block.replace('"phone"', '"tablet"'))
  await expect(page.getByText('This reply changed.', { exact: false })).toBeVisible()
  await expect(phone).not.toBeChecked()
  await expect(note).toHaveValue('Keep this comment')
  await expect(add).toBeDisabled()
  await expect(page.locator('output')).toHaveText('')
})

test('interactive replies never turn an earlier text entry into a choice on revision', async ({ page }) => {
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply != null)
  const block = (field: object) => [
    '```cairn-ui',
    JSON.stringify({
      version: 1,
      id: 'preferences',
      summary: 'Test preferences',
      nodes: [{ id: 'mode', ...field }],
    }),
    '```',
  ].join('\n')
  for (const textOnly of [false, true]) {
    const input = block({ kind: 'input', label: 'Notes' })
    await page.evaluate(text => window.setReply(text), input)
    await page.getByRole('textbox', { name: 'Notes' }).fill('phone')
    if (textOnly)
      await page.getByRole('button', { name: 'Text only' }).click()
    const choice = block({
      kind: 'radio',
      label: 'Choose a device',
      options: [{ id: 'phone', label: 'Phone' }, { id: 'desktop', label: 'Desktop' }],
      required: true,
    })
    await page.evaluate(text => window.setReply(text), choice)
    if (textOnly)
      await page.getByRole('button', { name: 'Enable interactive replies' }).click()
    const phone = page.getByRole('radio', { name: 'Phone' })
    await expect(phone).toBeVisible()
    await expect(phone).not.toBeChecked()
    await expect(page.getByText('This reply changed.', { exact: false })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Add results to draft' })).toBeDisabled()
    await phone.check()
    await page.getByRole('button', { name: 'Clear selection' }).click()
    await expect(phone).not.toBeChecked()
    await expect(page.getByRole('button', { name: 'Add results to draft' })).toBeDisabled()
  }
})

test('interactive inspection keeps source and test evidence inert and decisions local until review', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 812 })
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply !== undefined)
  const source = JSON.stringify({
    version: 1,
    id: 'check',
    summary: 'Test failure',
    nodes: [
      {
        id: 'code',
        kind: 'sourceTree',
        label: 'Source',
        files: [{
          path: 'src/f.ts',
          start: 5,
          text: 'function f() {\nreturn 1\n}',
          symbols: [{ name: 'f', line: 5, end: 7 }],
        }],
      },
      {
        id: 'logs',
        kind: 'logs',
        label: 'Events',
        events: [{
          time: '10:00',
          severity: 'error',
          text: '<img src="https://invalid.test">',
          evidence: 'Mismatch',
        }],
      },
      {
        id: 'patch',
        kind: 'diff',
        label: 'Changes',
        hunks: [{
          id: 'fix',
          path: 'src/f.ts',
          line: 6,
          severity: 'major',
          before: 'return 1',
          after: 'return 2',
        }],
      },
      {
        id: 'json',
        kind: 'json',
        label: 'Payload',
        payload: { count: 2 },
        compare: { count: 1 },
      },
    ],
  })
  await page.evaluate(text => window.setReply(text), `\`\`\`cairn-ui\n${source}\n\`\`\``)
  const code = page.locator('[data-reply-node="code"]')
  const reply = page.getByRole('region', { name: 'Interactive reply' })
  await expect(code.locator('fieldset')).toHaveCSS('border-radius', await reply.evaluate(el => getComputedStyle(el).borderRadius))
  await code.getByRole('button', { name: 'Toggle 5' }).click()
  await expect(code.getByText('return 1')).toHaveCount(0)
  await code.getByRole('button', { name: '5 · f' }).click()
  await code.getByLabel('Through line').fill('6')
  await code.getByLabel('Through line').press('Tab')
  await code.getByRole('button', { name: 'Ask about selection' }).click()
  await expect(page.locator('[data-selection-review]')).toContainText('src/f.ts#L5-L6')
  const logs = page.locator('[data-reply-node="logs"]')
  await expect(logs.locator('img')).toHaveCount(0)
  await logs.getByText('Evidence', { exact: true }).click()
  await expect(logs).toContainText('Mismatch')
  const patch = page.locator('[data-reply-node="patch"]')
  await patch.getByRole('button', { name: /src\/f.ts#L6/ }).click()
  await patch.getByRole('button', { name: 'reject' }).click()
  await patch.getByLabel('Annotation').fill('regression')
  await patch.getByRole('button', { name: 'Review patch for draft' }).click()
  await expect(patch).toContainText('reject regression')
  await expect(page.locator('output')).toBeEmpty()
  await expect(page.locator('[data-reply-node="json"] del')).toHaveText('1')
})

test('interactive replies explore scenarios, restart streams and export a fixture', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/reply-playground.html`)
  await page.getByLabel('Example', { exact: true }).selectOption({ label: 'Estimate monthly spend' })
  const view = page.getByRole('region', { name: 'Interactive reply' })
  await expect(view).toContainText('110 EUR')
  await view.getByRole('button', { name: 'Save scenario' }).click()
  const number = view.getByRole('textbox', { name: 'Worker nodes' })
  await number.fill('4')
  await expect(view).toContainText('194 EUR')
  await view.getByRole('button', { name: 'Undo' }).click()
  await expect(number).toHaveValue('2')
  await view.getByRole('button', { name: 'Redo' }).click()
  await view.getByRole('button', { name: 'Expand reply' }).click()
  const dialog = page.getByRole('dialog', { name: 'Expanded reply' })
  await expect(dialog.getByRole('textbox', { name: 'Worker nodes' })).toHaveValue('4')
  await dialog.getByRole('button', { name: 'Use as copy' }).click()
  await dialog.getByRole('button', { name: 'Return to chat' }).click()
  await expect(number).toHaveValue('2')
  await page.getByRole('button', { name: 'Replay stream' }).click()
  await expect(view.getByRole('status')).toContainText('Receiving')
  await expect(view.getByRole('button', { name: 'Add results to draft' })).toBeEnabled()
  await page.getByLabel('Simulated edits', { exact: true }).fill('{"estimate_0_units":7}')
  await expect(page.getByText('Total: 320 EUR', { exact: false }).first()).toBeVisible()
  const download = page.waitForEvent('download')
  await page.getByRole('button', { name: 'Export fixture' }).click()
  const saved = await download
  expect(saved.suggestedFilename()).toBe('interactive-case.json')
  const item = JSON.parse(await readFile(await saved.path(), 'utf8'))
  expect(item.name).toBe('Estimate monthly spend')
  expect(item.expect.draft).toContain('320 EUR')
  expect(JSON.parse(interactive(JSON.stringify(item)))).toMatchObject(item.expect)
})

test('interactive replies navigate a guided form and review ordered answers', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/reply-playground.html`)
  const view = page.getByRole('region', { name: 'Interactive reply' })
  await view.getByLabel('Release date', { exact: true }).fill('2028-02-29')
  await view.getByRole('button', { name: 'Next', exact: true }).click()
  await view.getByRole('button', { name: 'Documentation', exact: true }).click()
  await view.getByRole('button', { name: 'API', exact: true }).click()
  await view.getByRole('button', { name: 'Move up' }).last().click()
  await view.getByRole('button', { name: 'Add row' }).click()
  await view.getByLabel('Name 1', { exact: false }).fill('Check release')
  await view.getByRole('button', { name: 'Duplicate' }).click()
  await view.getByRole('button', { name: 'Review', exact: true }).click()
  await expect(view).toContainText('API, Documentation')
  await view.getByText('Review and export', { exact: true }).click()
  await view.getByRole('button', { name: 'Add structured reply to draft' }).click()
  await expect(page.locator('output')).toContainText('"blockId":"delivery"')
})

test('interactive replies regression gallery with theme, large text and phone layouts', async ({ page }, testInfo) => {
  await page.goto(`${address}scripts/fixtures/reply-playground.html`)
  for (const [i, title] of ['Plan a release', 'Estimate monthly spend', 'Compare test runs'].entries()) {
    await page.getByLabel('Example', { exact: true }).selectOption({ label: title })
    await page.getByLabel('Phone', { exact: true }).setChecked(i !== 2)
    await page.getByLabel('Dark', { exact: true }).setChecked(i === 1)
    await page.getByLabel('Large text', { exact: true }).setChecked(i === 0)
    const preview = page.getByRole('region', { name: 'Interactive reply' })
    await expect(preview).toContainText(title)
    await expect(preview).not.toContainText('unavailable')
    await page.evaluate(() => document.fonts.ready)
    expect(await preview.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThan(3)
    await testInfo.attach(`gallery-${i}`, { body: await preview.screenshot(), contentType: 'image/png' })
  }
})

test('interactive replies brush a linked chart and review local grid edits', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply != null)
  const source = JSON.stringify({
    version: 1,
    id: 'scenario',
    summary: 'Run times',
    nodes: [
      {
        kind: 'table',
        id: 'jobs',
        label: 'Job times',
        source: 'Simulated',
        columns: [
          { id: 'job', label: 'Name', type: 'string' },
          {
            id: 'minutes',
            label: 'Duration',
            type: 'number',
            editable: true,
            min: 0,
          },
        ],
        rows: [{ id: 'tests', cells: ['Tests', 7] }, { id: 'build', cells: ['Build', 2] }, { id: 'deploy', cells: ['Deploy', 5] }],
      },
      {
        kind: 'chart',
        id: 'trend',
        label: 'Trend',
        plot: 'line',
        from: 'jobs',
        link: 'jobs',
      },
      {
        kind: 'table',
        id: 'detail',
        label: 'Detail',
        from: 'jobs',
        link: 'jobs',
        linkedFilter: true,
        aggregate: { op: 'sum', column: 'minutes' },
      },
    ],
  })
  await page.evaluate(text => window.setReply(text), `\`\`\`cairn-ui\n${source}\n\`\`\``)
  const grid = page.locator('[data-reply-node="jobs"]')
  const plot = page.locator('[data-reply-node="trend"]')
  const detail = page.locator('[data-reply-node="detail"]')
  const total = detail.getByRole('region', { name: 'Aggregation' })
  await expect(total).toContainText('14')
  await plot.locator('figure circle').nth(1).click()
  await expect(grid.getByLabel('Select build')).toBeChecked()
  await expect(total).toContainText('2')
  await plot.getByRole('button', { name: 'Start range' }).click()
  await plot.getByRole('slider').press('ArrowRight')
  await expect(detail.getByRole('row')).toHaveCount(3)
  await expect(total).toContainText('7')
  await plot.getByRole('button', { name: /Zoom/ }).click()
  await expect(plot.getByRole('button', { name: /Zoom/ })).toContainText('2×')
  const input = grid.getByLabel('build · Duration')
  await input.fill('-1')
  const save = grid.getByRole('button', { name: 'Commit locally' })
  await expect(save).toBeDisabled()
  await input.fill('17')
  await expect(total).toContainText('7')
  await save.click()
  await expect(total).toContainText('22')
  await grid.getByText('Paste or fill editable cells').click()
  await grid.getByLabel(/Tab-separated/).fill('4')
  await grid.getByRole('button', { name: 'Fill down' }).click()
  await save.click()
  await expect(total).toContainText('8')
  await plot.getByRole('button', { name: 'Ask about selection' }).click()
  await expect(page.locator('[data-selection-review]')).toContainText('build, deploy')
  await expect(page.locator('output')).toBeEmpty()
  await expect(page.locator('body')).toHaveJSProperty('scrollWidth', 390)
})

test('interactive inspection loads only chosen chat images and stages attachments locally', async ({ page }) => {
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply !== undefined)
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=', 'base64')
  const requests: string[] = []
  await page.route('**/artifacts/**', (route) => {
    requests.push(route.request().url())
    return route.fulfill({ contentType: 'image/png', body: png })
  })
  // Larger images have no automatic thumbnail in the surrounding artifact rail.
  await page.evaluate(() => {
    const source = JSON.stringify({
      version: 1,
      id: 'assets',
      summary: 'Media',
      nodes: [
        {
          id: 'image',
          kind: 'visual',
          label: 'Screenshots',
          artifact: 'current',
          before: 'old',
        },
        {
          id: 'cross',
          kind: 'visual',
          label: 'Another chat',
          artifact: 'unavailable',
        },
        { id: 'pick', kind: 'upload', label: 'Photo' },
      ],
    })
    window.setReply(`\`\`\`cairn-ui\n${source}\n\`\`\``, ['current', 'old', 'unavailable'].map(id => ({
      id,
      key: id,
      title: id,
      chatId: id === 'unavailable' ? 'other' : 'thread',
      messageId: null,
      name: `${id}.png`,
      group: '',
      kind: 'image',
      mediaType: 'image/png',
      size: 256 * 1024,
      url: 'https://invalid.test',
      version: 1,
      createdAt: 1,
      previewStatus: 'none',
    })))
  })
  const image = page.locator('[data-reply-node="image"]')
  await expect(page.locator('[data-reply-node="cross"]')).toContainText('Unavailable file')
  await expect(image.locator('img')).toHaveCount(0)
  expect(requests).toHaveLength(0)
  await image.getByRole('button', { name: 'Load preview' }).click()
  await expect(image.locator('img')).toHaveCount(2)
  await expect.poll(() => requests.length).toBe(2)
  expect(requests.every(url => url.includes('/chats/thread/artifacts/'))).toBe(true)
  await image.getByRole('combobox', { name: 'Display' }).selectOption('overlay')
  await image.getByRole('slider', { name: 'Left %' }).fill('15')
  await expect(image).toContainText('x 15%')
  const upload = page.locator('[data-reply-node="pick"]')
  const picked = { name: 'local.png', mimeType: 'image/png', buffer: png }
  await upload.locator('input[type=file]').setInputFiles(picked)
  await expect(upload.locator('img')).toHaveAttribute('src', /^blob:/)
  await upload.getByRole('button', { name: 'Remove' }).click()
  await expect(upload.locator('img')).toHaveCount(0)
  await expect(page.locator('[data-draft-files]')).toBeEmpty()
  await upload.locator('input[type=file]').setInputFiles(picked)
  await page.evaluate(() => window.setReplyWritable(false))
  await expect(upload.locator('input[type=file]')).toHaveCount(0)
  await expect(upload).toContainText('Attachments require a writable conversation')
  await expect(upload.getByRole('button', { name: 'Attach original to draft' })).toHaveCount(0)
  await expect(upload.getByRole('button', { name: 'Add region note' })).toHaveCount(0)
  await expect(upload.getByRole('button', { name: 'Remove' })).toBeVisible()
  await page.evaluate(() => window.setReplyWritable(true))
  await upload.getByRole('button', { name: 'Attach original to draft' }).click()
  await expect(page.locator('[data-draft-files]')).toHaveText('local.png')
  await expect(page.locator('output')).toBeEmpty()
  await upload.locator('input[type=file]').setInputFiles(picked)
  await expect(upload.locator('img')).toHaveAttribute('src', /^blob:/)
  await page.evaluate(() => {
    const next = {
      version: 1,
      id: 'assets',
      summary: 'Media',
      nodes: [{
        id: 'pick',
        kind: 'visual',
        label: 'Photo',
        artifact: 'current',
      }],
    }
    window.setReply(`\`\`\`cairn-ui\n${JSON.stringify(next)}\n\`\`\``)
  })
  await expect(upload.locator('input[type=file]')).toHaveCount(0)
  await expect(upload.locator('img')).toHaveCount(0)
  await expect(upload.getByRole('button', { name: 'Attach original to draft' })).toHaveCount(0)
})

test('interactive replies preserve owner selections and distinguish missing cells', async ({ page }) => {
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply !== undefined)
  const table = {
    id: 'owner',
    kind: 'table',
    label: 'Items',
    source: 'Example',
    columns: [{ id: 'title', type: 'string', label: 'Title' }],
    rows: [{ id: 'a', cells: [null] }, { id: 'b', cells: ['null'] }],
  }
  const doc = {
    version: 1,
    id: 'filter',
    summary: 'Check linked data',
    nodes: [table, {
      ...table,
      id: 'subset',
      label: 'Subset',
      rows: table.rows.slice(1),
      link: 'owner',
    }],
  }
  await page.evaluate(source => window.setReply(`\`\`\`cairn-ui\n${source}\n\`\`\``), JSON.stringify(doc))
  const owner = page.locator('[data-reply-node="owner"]')
  await owner.getByLabel('Select a').check()
  await page.locator('[data-reply-node="subset"]').getByLabel('Select b').check()
  await expect(owner.getByLabel('Select a')).toBeChecked()
  await expect(owner.getByLabel('Select b')).toBeChecked()
  await owner.getByRole('button', { name: /^—/ }).click()
  await owner.getByRole('button', { name: 'Filter by Title' }).click()
  await expect(owner.getByLabel('Select b')).toHaveCount(0)
  await expect(owner.getByLabel('Select a')).toBeChecked()
})

test('interactive replies regression gallery with Arabic and French keyboard navigation', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply !== undefined)
  const source = JSON.stringify({
    version: 1,
    id: 'travel',
    summary: 'مقارنة الرحلات',
    nodes: [{
      kind: 'tabs',
      id: 'cities',
      label: 'الوجهة',
      children: [
        {
          kind: 'stack',
          id: 'first',
          label: 'الرباط',
          children: [{ kind: 'text', id: 'time', label: 'الوصول عند الساعة التاسعة' }],
        },
        {
          kind: 'stack',
          id: 'second',
          label: 'Paris',
          children: [{ kind: 'input', id: 'notes', label: 'Détails du voyage' }],
        },
      ],
    }],
  })
  await page.evaluate((source) => {
    document.documentElement.lang = 'ar'
    document.documentElement.dir = 'rtl'
    window.setReply(`\`\`\`cairn-ui\n${source}\n\`\`\``)
  }, source)
  const preview = page.getByRole('region', { name: 'Interactive reply' })
  await expect(preview).toContainText('مقارنة الرحلات')
  const first = preview.getByRole('tab', { name: 'الرباط' })
  await first.focus()
  await page.keyboard.press('ArrowLeft')
  await expect(preview.getByRole('tab', { name: 'Paris' })).toBeFocused()
  await preview.getByRole('textbox', { name: 'Détails du voyage' }).fill('Départ من الرباط')
  await page.evaluate(() => document.fonts.ready)
  expect(await preview.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThan(3)
  await testInfo.attach('gallery-rtl', { body: await preview.screenshot(), contentType: 'image/png' })
})

test('interactive analysis keeps draft settings through recalculation and restores corrected specifications', async ({ page }) => {
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply !== undefined)
  const show = (op: string, column: string) => page.evaluate(doc => window.setReply(`\`\`\`cairn-ui\n${JSON.stringify(doc)}\n\`\`\``), {
    version: 1,
    id: 'cost',
    summary: 'Cost',
    nodes: [{
      kind: 'table',
      id: 'jobs',
      label: 'Jobs',
      source: 'Example',
      columns: [{ id: column, label: 'Value', type: 'number' }],
      rows: [{ id: 'one', cells: [4] }, { id: 'two', cells: [12] }],
      aggregate: { op, column },
    }],
  })
  await show('sum', 'amount')
  const analysis = page.getByRole('region', { name: 'Aggregation' })
  await expect(analysis).toContainText('16')
  await page.getByText('Group, pivot and total').click()
  const statistic = page.getByLabel('Statistic')
  await statistic.selectOption('min')
  await page.getByLabel('Search rows').fill('4')
  await expect(statistic).toHaveValue('min')
  await page.getByLabel('Search rows').clear()
  await show('mean', 'amount')
  await expect(statistic).toHaveValue('mean')
  await show('mean', 'duration')
  await expect(page.getByRole('combobox', { name: 'Values' })).toHaveValue('duration')
  await statistic.selectOption('max')
  await page.getByRole('button', { name: 'Calculate' }).click()
  await expect(analysis).toContainText('12')
  await page.getByRole('button', { name: 'Restore', exact: true }).click()
  await expect(statistic).toHaveValue('mean')
  await expect(analysis).toContainText('8')
})

test('interactive replies label disclosures around required fields', async ({ page }) => {
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply != null)
  const doc = {
    version: 1,
    id: 'feedback',
    summary: 'First impressions',
    nodes: [{
      id: 'more',
      kind: 'details',
      children: [{
        id: 'note',
        kind: 'input',
        label: 'Comment',
        required: true,
      }],
    }],
  }
  await page.evaluate(text => window.setReply(text), `\`\`\`cairn-ui\n${JSON.stringify(doc)}\n\`\`\``)
  const disclosure = page.locator('[data-reply-node="more"] summary')
  await expect(disclosure).toHaveText('Details')
  await disclosure.press('Enter')
  await expect(page.getByRole('textbox', { name: /Comment/ })).toBeVisible()
})

test('a long command keeps step checkmarks and the collapse button in view after expansion', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.chatRendering.showSteps([
    { id: `test ${'src/example.spec.ts '.repeat(12)}`, status: 'done' },
    { id: 'build', status: 'done' },
  ]))

  const group = page.getByTestId('agent-actions')
  await group.getByRole('button').first().click()
  const steps = group.getByTestId('agent-step')
  await expect(steps).toHaveCount(2)
  // The reveal temporarily clips overflow, which can hide the bug during the transition.
  await expect(group.locator('.steps-reveal-enter-active')).toHaveCount(0)

  for (const step of await steps.all())
    await expect(step.locator('.i-lucide-check')).toBeInViewport({ ratio: 1 })
  await expect(group.getByRole('button', { name: 'Collapse steps' })).toBeInViewport({ ratio: 1 })
})

test('a later turn leaves an interrupted command and its open sheet in place', async ({ page }) => {
  await page.evaluate(() => window.chatRendering.interruptedCall())
  await page.getByTestId('agent-actions').getByRole('button').first().click()
  await page.getByTestId('agent-step').filter({ hasText: 'stopped' }).click()
  const sheet = page.getByTestId('agent-step-sheet')
  await expect(sheet).toContainText('Stopped · step 2 of 2')
  await page.evaluate(() => window.chatRendering.interruptedCall(true))
  await expect(sheet).toContainText('Stopped · step 2 of 2')
  await expect(page.getByTestId('agent-step')).toHaveCount(2)
  await expect(page.getByTestId('agent-actions-success')).toHaveCount(0)
})

test('an inactive agent’s last unfinished call is stopped in the page and the detail sheet', async ({ page }) => {
  await page.evaluate(() => window.chatRendering.showSteps([{ id: 'check', status: 'running' }], false))
  await page.getByTestId('agent-actions').getByRole('button').first().click()
  const step = page.getByTestId('agent-step')
  await expect(step).toHaveAccessibleName(/Run check, stopped/)
  await step.click()
  await expect(page.getByTestId('agent-step-sheet')).toContainText('Stopped · step 1 of 1')
})

/** The CSS animations and transitions running two frames later, by name and the step they move. */
async function runningMotion() {
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
  return document.getAnimations().map((animation) => {
    const target = animation.effect instanceof KeyframeEffect ? animation.effect.target : null
    const name = animation instanceof CSSAnimation ? animation.animationName.replace(/-\w+$/, '') : animation instanceof CSSTransition ? animation.transitionProperty : ''
    const near = target?.closest('li')?.querySelector('[data-testid="agent-step"]')?.getAttribute('aria-label')?.split(',')[0] ?? ''
    return `${name}${near ? `@${near}` : ''}`
  }).sort()
}

for (const reducedMotion of ['reduce', 'no-preference'] as const) {
  test(`a pinned page does not replay hidden completions on reveal with motion set to ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion })
    await page.evaluate(() => window.chatRendering.showSteps([
      { id: 'a', status: 'done' },
      { id: 'b', status: 'running' },
      { id: 'c', status: 'running' },
    ], true))
    await page.getByTestId('agent-actions').getByRole('button').first().click()
    await expect(page.getByTestId('agent-step')).toHaveCount(1)
    await page.waitForTimeout(600)
    await page.evaluate(() => window.chatRendering.showSteps([
      { id: 'a', status: 'done' },
      { id: 'b', status: 'error' },
      { id: 'c', status: 'done' },
    ], true))
    await expect(page.getByTestId('agent-step')).toHaveCount(1)
    await page.getByText('Newer steps (2)').click()
    await expect(page.getByTestId('agent-step')).toHaveCount(3)
    const marks = (await page.evaluate(runningMotion)).filter(name => /^step-(?:shake|pop)/.test(name))
    expect(marks).toEqual([])
  })

  test(`agent steps move only for changes observed live with motion set to ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion })
    const moving = reducedMotion === 'no-preference'
    const settle = () => page.waitForTimeout(600)

    await page.evaluate(() => window.chatRendering.showSteps([
      { id: 'a', status: 'done' },
      { id: 'b', status: 'running' },
    ]))
    await page.getByTestId('agent-actions').getByRole('button').first().click()
    // The timeline opens its height; the steps it opens on stay still.
    expect(await page.evaluate(runningMotion)).toEqual(moving ? ['grid-template-rows', 'opacity', 'rotate'] : [])
    await settle()

    await page.evaluate(() => window.chatRendering.showSteps([
      { id: 'a', status: 'done' },
      { id: 'b', status: 'error' },
      { id: 'c', status: 'running' },
    ]))
    // The failure is visible immediately. New calls wait behind the paging control.
    expect(await page.evaluate(runningMotion)).toEqual(moving ? ['opacity', 'opacity', 'step-shake@Run b'] : [])
    await expect(page.getByTestId('agent-step')).toHaveCount(2)
    await settle()
    await page.getByText('Newer steps (1)').click()
    expect(await page.evaluate(runningMotion)).toEqual(moving ? ['step-arrive@Run c', 'step-connector-draw@Run b'] : [])
    await settle()

    await page.evaluate(() => window.chatRendering.showSteps([
      { id: 'a', status: 'done' },
      { id: 'b', status: 'error' },
      { id: 'c', status: 'done' },
    ]))
    expect(await page.evaluate(runningMotion)).toEqual(moving ? ['step-pop@Run c'] : [])
    await settle()

    // Folded, the summary crossfades in place when it changes.
    await page.getByTestId('agent-actions').getByRole('button').first().click()
    await expect(page.getByTestId('agent-actions').getByRole('button')).toHaveCount(1)
    await settle()
    const crossfade = await page.evaluate(async () => {
      const box = () => document.querySelector('[data-testid="agent-actions"]')!.getBoundingClientRect().toJSON()
      const before = box()
      await window.chatRendering.showSteps([
        { id: 'a', status: 'done' },
        { id: 'b', status: 'error' },
        { id: 'c', status: 'done' },
        { id: 'd', status: 'done' },
      ])

      // Sample both summaries in the same frame. The old one can leave before the next Playwright call.
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      const summaries = document.querySelectorAll('[data-testid="agent-actions-summary"]')
      return {
        before,
        during: box(),
        transitions: Array.from(summaries, summary => summary.getAnimations().map(animation =>
          animation instanceof CSSTransition ? animation.transitionProperty : null)),
        animationCount: document.getAnimations().length,
      }
    })
    expect(crossfade.transitions).toEqual(moving ? [['opacity'], ['opacity']] : [[]])
    expect(crossfade.animationCount).toBe(moving ? 2 : 0)
    expect(crossfade.during).toEqual(crossfade.before)
    await settle()
    await expect(page.getByTestId('agent-actions-summary')).toHaveText(/4 steps/)
  })

  test(`an activity card opens in place and draws its diff share with motion set to ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion })
    const moving = reducedMotion === 'no-preference'

    // Counts there from the start show at rest.
    await page.evaluate(() => window.chatRendering.showCard({
      id: 'edit',
      status: 'done',
      added: 3,
      removed: 1,
    }))
    const bar = page.getByTestId('diff-bar')
    await expect(bar).toHaveAttribute('aria-hidden', 'true')
    expect(await page.evaluate(runningMotion)).toEqual([])
    expect(await bar.evaluate(element => (element.firstElementChild as HTMLElement).style.width)).toBe('75%')
    await expect(page.getByText('+3')).toBeVisible()

    // Counts that change while shown move the share.
    await page.evaluate(() => window.chatRendering.showCard({
      id: 'edit',
      status: 'done',
      added: 1,
      removed: 1,
    }))
    expect(await page.evaluate(runningMotion)).toEqual(moving ? ['width'] : [])
    await page.waitForTimeout(600)

    await page.getByRole('button', { expanded: false }).first().click()
    expect(await page.evaluate(runningMotion)).toEqual(moving ? ['grid-template-rows', 'opacity', 'transform'] : [])
  })

  test(`a diff share appearing on a shown card grows in with motion set to ${reducedMotion}`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion })
    await page.evaluate(() => window.chatRendering.showCard({
      id: 'edit',
      status: 'running',
      added: 0,
      removed: 0,
    }))
    await expect(page.getByTestId('diff-bar')).toHaveCount(0)
    await page.evaluate(() => window.chatRendering.showCard({
      id: 'edit',
      status: 'done',
      added: 2,
      removed: 6,
    }))
    expect(await page.evaluate(runningMotion)).toEqual(reducedMotion === 'reduce' ? [] : ['diff-bar-grow'])
  })
}

test('interactive replies explore maps, traces and state machines by keyboard, pointer and reduced motion', async ({ page }) => {
  await page.addScriptTag({ type: 'module', url: '/tests/e2e/interactive-rendering.ts' })
  await page.waitForFunction(() => window.setReply != null)
  const source = JSON.stringify({
    version: 1,
    id: 'explore',
    summary: 'Explore',
    nodes: [
      {
        kind: 'map',
        id: 'sites',
        label: 'Sites',
        source: 'Simulated',
        intervalMs: 500,
        features: [
          {
            id: 'paris',
            label: 'Paris',
            shape: 'point',
            layer: 'Offices',
            points: [[2.35, 48.86]],
          },
          {
            id: 'london',
            label: 'London',
            shape: 'point',
            layer: 'Offices',
            points: [[-0.13, 51.51]],
          },
          {
            id: 'rail',
            label: 'Rail',
            shape: 'path',
            layer: 'Routes',
            points: [[2.35, 48.86], [-0.13, 51.51]],
          },
        ],
      },
      {
        kind: 'trace',
        id: 'request',
        label: 'Request',
        source: 'Trace 7f3',
        spans: [
          {
            id: 'get',
            label: 'GET /items',
            start: 0,
            duration: 120,
          },
          {
            id: 'sql',
            label: 'Query',
            start: 15,
            duration: 80,
            parent: 'get',
            logs: ['slow query'],
            source: 'db.rs:42',
          },
        ],
      },
      {
        kind: 'machine',
        id: 'order',
        label: 'Order states',
        source: 'Spec v3',
        states: [
          { id: 'open', label: 'Open', next: ['paid'] },
          { id: 'paid', label: 'Paid', next: ['open'] },
        ],
      },
    ],
  })
  await page.evaluate(text => window.setReply(text), `\`\`\`cairn-ui\n${source}\n\`\`\``)

  // Map: the list, the scene, layers, measuring and keyboard zoom and advance.
  const map = page.getByRole('region', { name: 'Sites' })
  await expect(map.locator('[data-mark="rail"]')).toHaveCount(1)
  await map.getByRole('button', { name: /^2 · London/ }).click()
  await expect(map.getByRole('button', { name: /^2 · London/ })).toHaveAttribute('aria-pressed', 'true')
  await map.getByRole('button', { name: 'Measure from here' }).click()
  await map.getByRole('button', { name: /^1 · Paris/ }).click()
  await expect(map.locator('[aria-live="polite"]')).toContainText(/km \(London\)/)
  await map.getByRole('button', { name: 'Routes', exact: true }).click()
  await expect(map.getByRole('button', { name: 'Routes', exact: true })).toHaveAttribute('aria-pressed', 'false')
  await expect(map.locator('[data-mark="rail"]')).toHaveCount(0)
  // The last visible layer stays on.
  await expect(map.getByRole('button', { name: 'Offices', exact: true })).toBeDisabled()
  await map.getByRole('button', { name: 'Routes', exact: true }).click()
  const scene = map.getByRole('group', { name: /Enter advances/ })
  await scene.focus()
  await page.keyboard.press('+')
  await expect(map.getByRole('button', { name: '2×' })).toHaveAttribute('aria-pressed', 'true')
  await expect(map.getByRole('button', { name: 'Pan left' })).toBeVisible()
  await page.keyboard.press('Enter')
  await expect(map.getByRole('button', { name: /^2 · London/ })).toHaveAttribute('aria-pressed', 'true')

  // Playback is an explicit gesture that advances on its own and can pause.
  await map.getByRole('button', { name: /^1 · Paris/ }).click()
  await map.getByRole('button', { name: 'Play' }).click()
  await expect(map.getByRole('button', { name: /^3 · Rail/ })).toHaveAttribute('aria-pressed', 'true')

  // Trace: modes and drill-down into source and logs.
  const trace = page.getByRole('region', { name: 'Request' })
  await trace.getByRole('button', { name: /Query/ }).click()
  await trace.getByText('Source and correlated logs').click()
  await expect(trace.locator('pre')).toContainText('slow query')
  await trace.getByRole('button', { name: 'flame' }).click()
  await expect(trace.getByRole('button', { name: 'flame' })).toHaveAttribute('aria-pressed', 'true')
  await expect(trace.getByText(/Each level divides/)).toBeVisible()

  // Machine: transitions follow the declared next states.
  const machine = page.getByRole('region', { name: 'Order states' })
  await machine.getByRole('button', { name: 'Paid' }).click()
  await expect(machine.locator('[aria-live="polite"]')).toContainText('Paid')

  // Reduced motion: no playback, manual advance only.
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await expect(map.getByText('Reduced motion · Advance manually')).toBeVisible()
  await expect(map.getByRole('button', { name: 'Play' })).toBeDisabled()
})
