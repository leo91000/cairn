import process from 'node:process'
import { expect, test } from '@playwright/test'
import { beaconRelayFixture, executeBeaconSql } from './beacon-relay-fixture'

test('HTML deliverables run their scripts and styles on the isolated user content origin', async ({ page }) => {
  test.setTimeout(60_000)
  const port = 4497
  const usercontent = `http://127.0.0.1:${port}`
  const fixture = await beaconRelayFixture(port)
  const database = new URL(process.env.CAIRN_BEACON_TEST_DATABASE_URL!)
  const schema = `usercontent_${crypto.randomUUID().replaceAll('-', '')}`
  executeBeaconSql(database, `CREATE SCHEMA ${schema}`)
  const isolated = new URL(database)
  isolated.searchParams.set('options', `-c search_path=${schema}`)
  const beacon = fixture.beacon(isolated.toString(), { CAIRN_BEACON_USERCONTENT_ORIGIN: usercontent })
  try {
    await fixture.waitForBeacon(beacon)

    const loader = await fetch(`${usercontent}/`)
    expect(loader.headers.get('content-security-policy')).toContain(`frame-ancestors ${fixture.url}`)
    expect((await fetch(`${usercontent}/api/account/session`)).status).toBe(404)

    await page.goto(fixture.url)
    await expect(page.locator('#app')).toHaveAttribute('data-usercontent-origin', usercontent)
    await page.evaluate(async (origin) => {
      const frame = document.createElement('iframe')
      frame.title = 'Deliverable'
      frame.setAttribute('sandbox', 'allow-scripts')
      frame.src = `${origin}/`
      const ready = new Promise<void>(resolve => window.addEventListener('message', (event) => {
        if (event.source === frame.contentWindow && event.origin === 'null' && event.data?.type === 'cairn:deliverable-ready')
          resolve()
      }))
      document.body.append(frame)
      await ready
      frame.contentWindow!.postMessage({
        type: 'cairn:deliverable-render',
        html: [
          '<!doctype html><html><head><style>',
          '@property --p { syntax: \'<number>\'; inherits: true; initial-value: 0; }',
          'h1 { color: rgb(0, 128, 0) }',
          '</style></head><body><h1>Launch ready</h1><script>',
          'document.body.dataset.ran = "yes";',
          'try { parent.document.title = "escaped" } catch { document.body.dataset.parent = "blocked" }',
          'try { localStorage.setItem("x", "1") } catch { document.body.dataset.storage = "blocked" }',
          '</script></body></html>',
        ].join(''),
      }, '*')
    }, usercontent)

    const frame = page.frameLocator('iframe[title="Deliverable"]')
    await expect(frame.getByRole('heading', { name: 'Launch ready' })).toHaveCSS('color', 'rgb(0, 128, 0)')
    await expect(frame.locator('body')).toHaveAttribute('data-ran', 'yes')
    await expect(frame.locator('body')).toHaveAttribute('data-parent', 'blocked')
    await expect(frame.locator('body')).toHaveAttribute('data-storage', 'blocked')
    expect(await frame.locator('body').evaluate(element => element.ownerDocument.compatMode)).toBe('CSS1Compat')
    expect(await page.title()).not.toBe('escaped')
  }
  finally {
    await fixture.close()
    executeBeaconSql(database, `DROP SCHEMA ${schema} CASCADE`)
  }
})
