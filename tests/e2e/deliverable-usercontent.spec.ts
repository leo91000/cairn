import { expect, test } from '@playwright/test'
import { withUserContentBeacon } from './isolated-beacon-fixture'

test('HTML deliverables run their scripts and styles on the isolated user content origin', async ({ page }) => {
  test.setTimeout(60_000)
  // Chromium and WebKit projects may run at once locally.
  const port = test.info().project.name.includes('webkit') ? 4498 : 4497
  await withUserContentBeacon({ port }, async ({ url, usercontent }) => {
    const loader = await fetch(`${usercontent}/`)
    expect(loader.headers.get('content-security-policy')).toContain(`frame-ancestors ${url}`)
    expect((await fetch(`${usercontent}/api/account/session`)).status).toBe(404)

    await page.goto(url)
    await expect(page.locator('#app')).toHaveAttribute('data-usercontent-origin', usercontent)
    await page.evaluate(async (origin) => {
      const frame = document.createElement('iframe')
      frame.title = 'Deliverable'
      frame.setAttribute('sandbox', 'allow-scripts allow-forms')
      frame.src = `${origin}/?frame=frame-1`
      const html = [
        '<!doctype html><html><head><style>',
        '@property --p { syntax: \'<number>\'; inherits: true; initial-value: 0; }',
        'h1 { color: rgb(0, 128, 0) }',
        '</style></head><body><h1>Launch ready</h1><script>',
        'document.body.dataset.ran = "yes";',
        'try { parent.document.title = "escaped" } catch { document.body.dataset.parent = "blocked" }',
        'try { localStorage.setItem("x", "1") } catch { document.body.dataset.storage = "blocked" }',
        'window.name = String(Number(window.name || 0) + 1); document.body.dataset.runs = window.name',
        '</script>',
        '<form action="https://example.test/collect" onsubmit="event.preventDefault(); document.body.dataset.submitted = \'yes\'"><button>Submit answer</button></form>',
        '<button onclick="location.reload()">Restart</button>',
        '</body></html>',
      ].join('')
      // Same handshake as the viewer: answer every announcement of this frame.
      window.addEventListener('message', (event) => {
        if (event.source === frame.contentWindow && event.origin === 'null' && event.data?.type === 'cairn:deliverable-ready' && event.data.frame === 'frame-1')
          frame.contentWindow!.postMessage({ type: 'cairn:deliverable-render', html }, '*')
      })
      document.body.append(frame)
    }, usercontent)

    const frame = page.frameLocator('iframe[title="Deliverable"]')
    await expect(frame.getByRole('heading', { name: 'Launch ready' })).toHaveCSS('color', 'rgb(0, 128, 0)')
    await expect(frame.locator('body')).toHaveAttribute('data-ran', 'yes')
    await expect(frame.locator('body')).toHaveAttribute('data-parent', 'blocked')
    await expect(frame.locator('body')).toHaveAttribute('data-storage', 'blocked')
    expect(await frame.locator('body').evaluate(element => element.ownerDocument.compatMode)).toBe('CSS1Compat')
    expect(await page.title()).not.toBe('escaped')
    await expect(frame.locator('body')).toHaveAttribute('data-runs', '1')
    await frame.getByRole('button', { name: 'Submit answer' }).click()
    await expect(frame.locator('body')).toHaveAttribute('data-submitted', 'yes')
    await frame.getByRole('button', { name: 'Restart' }).click()
    await expect(frame.locator('body')).toHaveAttribute('data-runs', '2')
    await expect(frame.getByRole('heading', { name: 'Launch ready' })).toBeVisible()
  })
})

test('the loader serves installation subdomains and refuses other parents', async ({ page }) => {
  test.setTimeout(60_000)
  const port = test.info().project.name.includes('webkit') ? 4496 : 4495

  // Probe readiness on localhost. Node may not resolve the browser's subdomains,
  // and the numeric loopback host serves only user content.
  await withUserContentBeacon({
    port,
    origin: `http://cairn.localhost:${port}`,
    installationSubdomains: true,
    timeoutMs: 7000,
  }, async ({ usercontent }) => {
    // Stand-in parent documents; the loader and its policy come from Beacon, fetched
    // outside the browser because Chromium's local network checks block it from them.
    await page.route(url => url.origin === usercontent && url.pathname === '/', async route => route.fulfill({ response: await route.fetch() }))
    const parent = '<!doctype html><title>Parent</title>'
    await page.route(`http://leo.cairn.localhost:${port}/parent`, route => route.fulfill({ contentType: 'text/html', body: parent }))
    await page.route(`http://evil.test:${port}/parent`, route => route.fulfill({ contentType: 'text/html', body: parent }))
    await page.route(`http://a.b.cairn.localhost:${port}/parent`, route => route.fulfill({ contentType: 'text/html', body: parent }))

    const render = (origin: string) => page.evaluate(async (origin) => {
      const frame = document.createElement('iframe')
      frame.title = 'Deliverable'
      frame.setAttribute('sandbox', 'allow-scripts allow-forms')
      frame.src = `${origin}/?frame=frame-1`
      const announced = new Promise<boolean>((resolve) => {
        window.addEventListener('message', (event) => {
          if (event.source !== frame.contentWindow || event.data?.type !== 'cairn:deliverable-ready' || event.data.frame !== 'frame-1')
            return
          frame.contentWindow!.postMessage({ type: 'cairn:deliverable-render', html: '<h1>Subdomain page</h1>' }, '*')
          resolve(true)
        })
        setTimeout(resolve, 5000, false)
      })
      document.body.append(frame)
      return announced
    }, origin)

    await page.goto(`http://leo.cairn.localhost:${port}/parent`)
    expect(await render(usercontent)).toBe(true)
    await expect(page.frameLocator('iframe[title="Deliverable"]').getByRole('heading', { name: 'Subdomain page' })).toBeVisible()

    // frame-ancestors admits any depth of subdomain, but the loader only accepts
    // a single installation label: it announces itself and ignores the page.
    await page.goto(`http://a.b.cairn.localhost:${port}/parent`)
    expect(await render(usercontent)).toBe(true)
    await page.waitForTimeout(1000)
    await expect(page.frameLocator('iframe[title="Deliverable"]').getByRole('heading', { name: 'Subdomain page' })).toHaveCount(0)

    await page.goto(`http://evil.test:${port}/parent`)
    expect(await render(usercontent)).toBe(false)
  })
})
