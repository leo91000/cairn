import type { Page } from '@playwright/test'
import type {} from '../../scripts/fixtures/moments'
import process from 'node:process'
import { expect, test } from '@playwright/test'
import tailwindcss from '@tailwindcss/vite'
import vue from '@vitejs/plugin-vue'
import { createServer } from 'vite'

let server: Awaited<ReturnType<typeof createServer>>
let address: string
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
test.setTimeout(60_000)

const banner = '[role="status"]:has([aria-label="Answer pending questions"])'

async function open(page: Page) {
  await page.goto(`${address}scripts/fixtures/moments.html`)
  await page.waitForFunction(() => window.moments)
}

/** Waits until the conversation has opened, so later changes are observed live. */
async function opened(page: Page) {
  await page.waitForTimeout(800)
}

function running(page: Page, selector: string) {
  return page.evaluate(selector => [...document.querySelectorAll(selector)].flatMap(element => element.getAnimations()).filter(animation => animation.playState === 'running').length, selector)
}

test('a conversation opens with its moments already in place', async ({ page }) => {
  await open(page)
  await page.evaluate(() => {
    window.moments.open()
    window.moments.questions(['a'])
    window.moments.recovery(1)
    window.moments.outcome(true)
    window.moments.files([['report'], ['chart']])
  })

  await expect(page.locator(banner)).toBeVisible()
  await expect(page.getByTestId('recovery-notice')).toBeVisible()
  expect(await page.evaluate(() => document.getAnimations().length)).toBe(0)
  await expect(page.locator('.outcome-mark')).toHaveCount(0)
})

test('a question banner opens, crossfades its count and closes once answered', async ({ page }) => {
  await open(page)
  await opened(page)

  await page.evaluate(() => window.moments.questions(['a']))
  await expect(page.locator(banner)).toBeVisible()
  expect(await running(page, banner)).toBe(1)
  const height = await page.locator(banner).evaluate(element => element.getBoundingClientRect().height)
  await expect.poll(() => running(page, banner)).toBe(0)
  const settled = await page.locator(banner).evaluate(element => element.getBoundingClientRect().height)
  expect(height).toBeLessThan(settled)

  await page.evaluate(() => window.moments.questions(['a', 'b']))
  await expect(page.locator('.question-count-leave-active')).toHaveCount(1)
  await expect(page.locator(banner)).toContainText('2 questions')
  expect(await running(page, banner)).toBe(0)

  await page.evaluate(() => window.moments.questions([]))
  // Leaving, the banner stays while its height closes.
  await expect(page.locator(banner)).toHaveCount(1)
  expect(await running(page, banner)).toBe(1)
  await expect(page.locator(banner)).toHaveCount(0)
})

test('an automatic recovery opens and closes in place, and its attempts recolour', async ({ page }) => {
  await open(page)
  await opened(page)

  await page.evaluate(() => window.moments.recovery(1))
  const notice = page.getByTestId('recovery-notice')
  await expect(notice).toBeVisible()
  expect(await running(page, '[data-testid="recovery-notice"]')).toBe(1)
  await expect.poll(() => running(page, '[data-testid="recovery-notice"]')).toBe(0)

  await page.evaluate(() => window.moments.recovery(2))
  const segment = notice.locator('[role="progressbar"] span').nth(1)
  await expect.poll(() => segment.evaluate(element => element.getAnimations().length)).toBe(1)

  await page.evaluate(() => window.moments.recovery(null))
  await expect(notice).toHaveCount(1)
  await expect(notice).toHaveCount(0)
})

test('an outcome appearing live marks its warning, and its evidence opens and closes', async ({ page }) => {
  await open(page)
  await opened(page)

  await page.evaluate(() => window.moments.outcome(true))
  await expect(page.locator('.outcome-mark')).toHaveCount(1)

  const evidence = page.getByText('The deploy key was revoked.')
  await page.getByRole('button', { name: 'View evidence' }).click()
  await expect(evidence).toBeVisible()
  expect(await running(page, '.chat-outcome [id]')).toBe(1)
  await page.getByRole('button', { name: 'Hide evidence' }).click()
  await expect(evidence).toHaveCount(1)
  await expect(evidence).toHaveCount(0)
})

test('deliverables joining a rail arrive one after another', async ({ page }) => {
  await open(page)
  await page.evaluate(() => window.moments.files([['report']]))
  await opened(page)

  await page.evaluate(() => window.moments.files([['report'], ['chart'], ['notes']]))
  const delays = await page.locator('.artifact-rail > li').evaluateAll(cards => cards.map(card => card.getAnimations().map(animation => (animation.effect as KeyframeEffect).getTiming().delay)))
  expect(delays).toEqual([[], [0], [60]])

  // A new version replaces its card in place.
  await page.waitForTimeout(600)
  await page.evaluate(() => window.moments.files([['report', 2], ['chart'], ['notes']]))
  expect(await page.evaluate(() => document.getAnimations().length)).toBe(0)
})

test('deliverables starting a rail live arrive one after another', async ({ page }) => {
  await open(page)
  await opened(page)

  await page.evaluate(() => window.moments.files([['report'], ['chart']]))
  const delays = await page.locator('.artifact-rail > li').evaluateAll(cards => cards.map(card => card.getAnimations().map(animation => (animation.effect as KeyframeEffect).getTiming().delay)))
  expect(delays).toEqual([[0], [60]])
})

test('reduced motion shows and hides every moment at once', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await open(page)
  await page.evaluate(() => window.moments.files([['report']]))
  await opened(page)

  await page.evaluate(() => {
    window.moments.questions(['a'])
    window.moments.recovery(1)
    window.moments.outcome(true)
    window.moments.files([['report'], ['chart']])
  })
  await expect(page.locator(banner)).toBeVisible()
  expect(await page.evaluate(() => document.getAnimations().length)).toBe(0)
  await expect(page.locator('.outcome-mark')).toHaveCount(0)

  await page.evaluate(() => {
    window.moments.questions([])
    window.moments.recovery(null)
  })
  await expect(page.locator(banner)).toHaveCount(0)
  await expect(page.getByTestId('recovery-notice')).toHaveCount(0)
})
