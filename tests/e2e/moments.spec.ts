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

test('ending a running pulse lets the completion animation finish', async ({ page }) => {
  await open(page)
  await page.evaluate(() => window.moments.preview(false))
  await opened(page)
  const dot = page.getByTestId('subagent-dot')
  const event = await dot.evaluate((element) => {
    const pulse = element.getAnimations().some(animation => animation instanceof CSSAnimation && animation.animationName === 'subagent-pulse')
    if (!pulse)
      return 'missing pulse'
    return new Promise<string>((resolve) => {
      for (const name of ['animationend', 'animationcancel']) {
        element.addEventListener(name, (event) => {
          if ((event as AnimationEvent).animationName === 'subagent-settle')
            resolve(event.type)
        })
      }

      window.moments.preview(true)
      setTimeout(resolve, 2000, 'missing completion')
    })
  })
  expect(event).toBe('animationend')
})

test('the first server confirmation of a slow preview is still', async ({ page }) => {
  await open(page)
  await page.evaluate(() => {
    window.moments.loading(true)
    window.moments.preview(false)
    window.moments.recovery(1)
    window.moments.files([['report']])
  })
  await expect(page.getByTestId('subagent')).toBeVisible()
  await page.getByRole('button', { name: 'Expand table' }).click()
  const modal = page.getByRole('dialog', { name: 'Expanded table' })
  await expect(modal).toBeVisible()
  await opened(page)
  await page.evaluate(() => {
    window.moments.loading(false)
    window.moments.preview(true)
    window.moments.files([['report'], ['chart']])
    window.moments.recovery(2)
  })
  await expect(page.getByTestId('subagent')).toHaveCount(0)
  await expect(page.getByTestId('recovery-notice')).toContainText('Retry 2')
  await expect(page.locator('main tbody tr:not(dialog *)')).toHaveCount(2)
  await expect(modal.locator('tbody tr')).toHaveCount(2)
  await expect(page.getByTestId('diff-bar')).toBeVisible()
  await expect(page.getByTestId('diff-bar')).not.toHaveClass(/diff-bar-grow/)
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
  expect(await page.getByTestId('agent-actions-summary').count()).toBe(1)
  expect(await page.evaluate(() => document.getAnimations().length)).toBe(0)
  await page.keyboard.press('Escape')
  await page.evaluate(() => window.moments.questions(['a']))
  expect(await running(page, banner)).toBe(1)
})

test('the recent window and middle plan and team rows stay laid out while following', async ({ page }) => {
  await open(page)
  const visibility = await page.evaluate(() => {
    const conversation = document.createElement('div')
    conversation.className = 'activity-conversation defer-layout'
    const middle = ['agent-plan', 'subagent-team', 'chat-wait', 'chat-message'].map((name) => {
      const row = document.createElement('section')
      row.className = name
      return row
    })
    const padding = (length: number) => Array.from({ length }, () => document.createElement('div'))
    const recent = document.createElement('article')
    recent.className = 'chat-message'
    conversation.append(...padding(10), ...middle, ...padding(12), recent, ...padding(16))
    document.body.append(conversation)
    return [...middle, recent].map(row => getComputedStyle(row).contentVisibility)
  })
  expect(visibility).toEqual(['visible', 'visible', 'visible', 'auto', 'visible'])
})

test('a question banner opens, crossfades its count and closes once answered', async ({ page }) => {
  await open(page)
  await opened(page)

  // Sample the motion in the same browser task. A slow test runner can otherwise
  // miss a 260 ms entrance between separate protocol calls.
  const height = await page.evaluate(async (selector) => {
    window.moments.questions(['a'])
    await Promise.resolve()
    const element = document.querySelector(selector)!
    const [opening] = element.getAnimations()
    if (!opening || opening.playState !== 'running')
      throw new Error('Expected the question to open')
    opening.currentTime = 40
    return element.getBoundingClientRect().height
  }, banner)
  await expect(page.locator(banner)).toBeVisible()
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

test('a recovery interrupted during entry closes from its current height and cannot be cancelled', async ({ page }) => {
  await open(page)
  await opened(page)
  const result = await page.evaluate(async () => {
    window.moments.recovery(1)
    await Promise.resolve()
    const notice = document.querySelector<HTMLElement>('[data-testid="recovery-notice"]')!
    const opening = notice.getAnimations()[0]!
    opening.pause()
    opening.currentTime = 40
    const height = notice.offsetHeight
    window.moments.recovery(null)
    await Promise.resolve()
    return { height, closing: notice.offsetHeight, inert: notice.inert }
  })
  expect(result.height).toBeGreaterThan(0)
  expect(result.closing).toBe(result.height)
  expect(result.inert).toBe(true)
  await expect(page.getByTestId('recovery-notice')).toHaveCount(0)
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

  // Sample each motion in the browser task that starts it, as for the question banner.
  const marks = await page.evaluate(async () => {
    window.moments.outcome(true)
    await Promise.resolve()
    return document.querySelectorAll('.outcome-mark').length
  })
  expect(marks).toBe(1)

  const evidence = page.getByText('The deploy key was revoked.')
  const toggled = (button: HTMLElement) => {
    button.click()
    return Promise.resolve().then(() => [...document.querySelectorAll('.chat-outcome [id]')]
      .flatMap(element => element.getAnimations())
      .filter(animation => animation.playState === 'running')
      .length)
  }

  expect(await page.getByRole('button', { name: 'View evidence' }).evaluate(toggled)).toBe(1)
  await expect(evidence).toBeVisible()
  await expect.poll(() => running(page, '.chat-outcome [id]')).toBe(0)
  // Leaving, the evidence stays while its height closes.
  expect(await page.getByRole('button', { name: 'Hide evidence' }).evaluate(toggled)).toBe(1)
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

test('a rail starting live arrives with its row instead of cascading its cards', async ({ page }) => {
  await open(page)
  await opened(page)

  await page.evaluate(() => window.moments.files([['report'], ['chart']]))
  const delays = await page.locator('.artifact-rail > li').evaluateAll(cards => cards.map(card => card.getAnimations().length))
  expect(delays).toEqual([0, 0])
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
