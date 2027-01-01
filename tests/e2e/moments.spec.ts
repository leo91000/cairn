import type { Page } from '@playwright/test'
import type {} from '../../scripts/fixtures/moments'
import { Buffer } from 'node:buffer'
import { expect, test } from '@playwright/test'
import { useViteFixture } from './vite-fixture'
import { mockSpeech, openDictation } from './voice-fixtures'

const fixtureUrl = useViteFixture('moments.html')
test.setTimeout(60_000)

const banner = '[role="status"]:has([aria-label="Answer pending questions"])'

async function open(page: Page) {
  await page.goto(fixtureUrl())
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

test.describe('Model comparison', () => {
  const comparisonUrl = useViteFixture('model-comparison.html', 'apps/web/public')

  async function simulate(page: Page, queuedTrial?: {
    chatId: string
    taskId: string
    messages: { id: string, text: string }[]
  }) {
    const revision = 'ab47c07d894e0c3f56a83a4cb6a0197e41c34acd'
    const nextRevision = '3c1a6c85bea6127f5d9c9ae40cef014bf6554c9f'
    const task = 'Keep search filters when returning to the list.'
    const commands = ['pnpm test', 'printf \'a  b\'']
    const starts: string[] = []
    const retries: string[] = []
    const models = ['quick', 'deep'].map((model, index) => ({
      model,
      displayName: index ? 'Deep thinker' : 'Quick coder',
      isDefault: !index,
      defaultReasoningEffort: index ? 'high' : 'medium',
      routes: [],
      supportedReasoningEfforts: index ? [] : [{ reasoningEffort: 'medium', description: '' }],
      serviceTiers: index ? [] : [{ id: 'priority', name: 'Fast' }],
    }))
    const expectedCandidates = [
      {
        provider: 'codex',
        model: 'quick',
        reasoning: 'medium',
        speed: 'priority',
      },
      {
        provider: 'codex',
        model: 'deep',
        reasoning: '',
        speed: 'standard',
      },
    ]
    let revoked = false
    let moved = true
    const results = {
      chatId: 'parent',
      task,
      revision: nextRevision,
      branch: 'main',
      tests: commands,
      maxConcurrentTasks: 1,
      stopped: false,
      selectedId: '',
      candidates: models.map((model, index) => ({
        chatId: model.model,
        requested: {
          provider: 'codex',
          model: model.model,
          reasoning: index ? '' : model.defaultReasoningEffort,
          speed: index ? 'standard' : 'priority',
        },
        observedProvider: index ? undefined : 'codex',
        observedSpeed: index ? undefined : 'standard',
        state: index ? 'failed' : 'complete',
        canRetry: !!index,
        canChoose: !index,
        intervened: !!index,
        queuePaused: !!index,
        files: index ? [] : ['src/search.ts'],
        added: index ? undefined : 28,
        removed: index ? undefined : 4,
        durationMs: index ? undefined : 51420,
        report: index ? undefined : 'Restored filters from the previous search.',
        error: index ? 'Unable to start' : undefined,
        tests: index ? [] : ['passed', 'skipped'],
      })),
    }
    await page.route('**/api/**', async (route) => {
      const request = route.request()
      const path = new URL(request.url()).pathname
      if (path.includes('/acp/')) {
        const acpModels = models.map(model => ({ ...model, model: `first/${model.model}` }))
        return route.fulfill({ json: { connected: true, checkedAt: Date.now(), models: acpModels } })
      }

      if (path.endsWith('/models') || path.endsWith('/model-availability'))
        return route.fulfill({ json: { connected: path.includes('/codex/'), checkedAt: Date.now(), models } })
      if (path.endsWith('/stream')) {
        const id = path.split('/').at(-2)!
        const queue = queuedTrial?.chatId === id ? queuedTrial : undefined
        const chat = {
          id,
          title: id === 'parent' ? 'Search filters' : 'Quick coder',
          agentId: '00000000-0000-4000-8000-000000000001',
          projectId: 'project',
          isComparison: id === 'parent',
          isComparisonTrial: results.candidates.some(candidate => candidate.chatId === id) && results.selectedId !== id,
          comparisonTaskId: queue?.taskId,
          paused: !!queue,
          messages: queue?.messages.map(message => ({
            ...message,
            chatId: id,
            status: 'queued',
            mode: 'queue',
            model: id,
            attachments: [],
          })) ?? [],
          questions: [],
          sideQuestions: [],
          lifecycle: 'active',
        }
        const batch = {
          state: { chat, chats: [chat] },
          events: [],
          reset: true,
          more: false,
          history: 'test',
        }
        return route.fulfill({ contentType: 'text/event-stream', body: `event: batch\nid: 1\ndata: ${JSON.stringify(batch)}\n\n` })
      }

      if (path.endsWith('/comparison/preview')) {
        expect(request.postDataJSON().candidates).toEqual(expectedCandidates)
        return route.fulfill({ json: { revision: moved ? revision : nextRevision, branch: 'main' } })
      }

      if (path === '/api/chats/comparison') {
        const input = request.postDataJSON()
        expect(input).toMatchObject({
          task,
          revision: moved ? revision : nextRevision,
          candidates: expectedCandidates,
          tests: commands,
          maxConcurrentTasks: 1,
        })
        starts.push(input.requestId)
        if (moved) {
          moved = false
          return route.fulfill({ status: 409, json: { error: 'Preview again' } })
        }

        if (starts.length === 2)
          return route.abort()
        if (starts.length === 3)
          return route.fulfill({ status: 410, json: { error: 'Comparison deleted' } })
        return route.fulfill({ json: results })
      }

      if (path === '/api/chats/parent/comparison') {
        if (revoked)
          return route.fulfill({ status: 403, json: { error: 'No access' } })
        if (request.method() === 'POST') {
          const input = request.postDataJSON()
          if (input.action === 'stop') {
            if (input.candidateId) {
              expect(input.candidateId).toBe('deep')
              results.candidates[1].state = 'stopped'
            }
            else {
              results.stopped = true
            }
          }
          else if (input.action === 'retry') {
            expect(input.requestId).toMatch(/^[a-f0-9-]{36}$/)
            expect(input.candidateId).toBe('deep')
            retries.push(input.requestId)
            if (retries.length === 1) {
              // The server accepted the retry, but it failed again before the next read.
              results.candidates[1].error = 'Retry failed again'
              return route.abort()
            }

            if (input.requestId === retries[0])
              return route.fulfill({ json: results })

            Object.assign(results.candidates[1], {
              state: 'complete',
              canRetry: false,
              canChoose: true,
              error: undefined,
              changedTests: true,
              added: 15,
              removed: 1,
              files: ['src/search.ts', 'tests/search  results.ts'],
              observedProvider: 'claude',
              observedModel: 'standard',
              tests: ['passed', 'failed'],
            })
          }
          else {
            expect(input).toMatchObject({ action: 'choose', candidateId: 'quick' })
            results.selectedId = input.candidateId
            for (const item of results.candidates)
              item.canChoose = false
          }
        }

        return route.fulfill({ json: results })
      }

      await route.fulfill({ json: [] })
    })

    return {
      task,
      commands,
      revision,
      starts,
      retries,
      results,
      revoke() {
        revoked = true
      },
    }
  }

  test('an ACP profile cannot launch a model comparison', async ({ page }) => {
    const { task } = await simulate(page)
    await page.goto(`${comparisonUrl()}?acp#/chats?project=project`)
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill(task)
    await expect(page.getByRole('button', { name: /Agent, model, reasoning and speed: ACP/ })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Compare models' })).toHaveCount(0)
  })

  test('model comparison waits for reviewed dictation and stays separate from image comparison', async ({ page }) => {
    const { task } = await simulate(page)
    await mockSpeech(page)
    await page.goto(`${comparisonUrl()}#/chats?project=project`)
    const message = page.getByRole('textbox', { name: 'Message', exact: true })
    await message.fill(task)
    const compare = page.getByRole('button', { name: 'Compare models' })
    await expect(compare).toHaveText('')
    await expect(compare.locator('.i-lucide-columns-2')).toBeVisible()
    const voice = await openDictation(page)
    await voice.getByRole('button', { name: 'Dictate on this device' }).click()
    await expect(compare).toBeDisabled()
    await page.getByRole('button', { name: 'Stop dictation' }).click()
    await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
    await page.getByRole('button', { name: 'Review', exact: true }).click()
    await voice.getByLabel('Reviewed transcript').fill('Review the result')
    await voice.getByRole('button', { name: 'Insert into draft' }).click()
    await compare.click()
    const dialog = page.getByRole('dialog', { name: 'Compare models' })
    await expect(dialog).toContainText('Review the result')
    await dialog.getByRole('button', { name: 'Cancel' }).click()

    const text = await message.inputValue()
    const png = await page.evaluate(() => document.createElement('canvas').toDataURL().split(',')[1])
    await page.getByLabel('Attach files', { exact: true }).setInputFiles(['first.png', 'second.png'].map(name =>
      ({ name, mimeType: 'image/png', buffer: Buffer.from(png, 'base64') })))
    await expect(compare).toBeDisabled()
    await page.getByRole('button', { name: 'Compare images' }).click()
    const images = page.getByRole('dialog', { name: 'Compare draft images' })
    await expect(images).toBeVisible()
    await expect(dialog).toHaveCount(0)
    await images.getByRole('button', { name: 'Close dialog' }).click()
    await expect(message).toHaveValue(text)
  })

  test('comparisons keep reviewed task values hidden and redact common tests on input and paste', async ({ page }) => {
    const { task, results } = await simulate(page)
    const fixture = 'sk-proj-0123456789abcdefghij'
    const marked = `${task} ⟦hidden 1⟧`
    const tests = ['pnpm test # ⟦hidden⟧', 'pnpm check # ⟦hidden⟧']
    Object.assign(results, { task: marked, tests })
    await page.route('**/api/chats/comparison', (route) => {
      const input = route.request().postDataJSON()
      expect(input).toMatchObject({ task: marked, tests })
      expect(input).not.toHaveProperty('allowSensitiveText')
      expect(JSON.stringify(input)).not.toContain(fixture)
      return route.fulfill({ json: results })
    })

    await page.goto(`${comparisonUrl()}#/chats?project=project`)
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    await composer.fill(`${task} ${fixture}`)
    await expect(composer).toHaveValue(marked)
    const include = page.getByRole('checkbox', { name: /include on send/ })
    await include.check()
    const compare = page.getByRole('button', { name: 'Compare models' })
    await compare.click()
    const dialog = page.getByRole('dialog', { name: 'Compare models' })
    await expect(dialog).toContainText(marked)
    await expect(dialog).toContainText('Both models receive markers')
    await dialog.getByRole('button', { name: 'Cancel' }).click()
    await expect(include).toBeChecked()
    await compare.click()
    await dialog.getByRole('group', { name: 'Candidate B' }).getByRole('button').click()
    const picker = page.getByRole('dialog', { name: 'Agent & model' })
    await picker.getByText('Deep thinker', { exact: true }).click()
    await picker.getByRole('button', { name: 'Close', exact: true }).click()
    const commands = dialog.getByLabel('Common tests')
    await commands.fill(`pnpm test # ${fixture}`)
    await expect(commands).toHaveValue(tests[0])
    const intercepted = await commands.evaluate((field: HTMLTextAreaElement, text) => {
      field.setSelectionRange(field.value.length, field.value.length)
      const clipboardData = new DataTransfer()
      clipboardData.setData('text/plain', text)
      const event = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(event, 'clipboardData', { value: clipboardData })
      return !field.dispatchEvent(event)
    }, `\npnpm check # ${fixture}`)
    expect(intercepted).toBe(true)
    await expect(commands).toHaveValue(tests.join('\n'))
    await dialog.getByRole('button', { name: 'Check revision' }).click()
    await dialog.getByRole('button', { name: 'Start comparison' }).click()
    await expect(page.getByRole('region', { name: 'Model comparison' })).toContainText(marked)
    await expect(include).toHaveCount(0)
  })

  test('one draft previews a pinned model comparison, retries the same launch and continues a candidate', async ({ page }) => {
    const {
      task,
      commands,
      revision,
      starts,
      retries,
    } = await simulate(page)
    await page.setViewportSize({ width: 390, height: 900 })
    await page.goto(`${comparisonUrl()}#/chats?project=project`)
    const compare = page.getByRole('button', { name: 'Compare models' })
    await expect(compare).toBeDisabled()
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill(task)
    await compare.click()
    const dialog = page.getByRole('dialog', { name: 'Compare models' })
    await expect.poll(() => dialog.evaluate(element => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(1)
    await page.setViewportSize({ width: 1280, height: 900 })
    await dialog.getByRole('group', { name: 'Candidate B' }).getByRole('button').click()
    const picker = page.getByRole('dialog', { name: 'Agent & model' })
    await expect(picker.getByRole('radio', { name: 'Codex' })).toBeVisible()
    await expect(picker.getByRole('radio', { name: 'ACP' })).toHaveCount(0)
    await picker.getByText('Deep thinker', { exact: true }).click()
    await picker.getByRole('button', { name: 'Close', exact: true }).click()
    await dialog.getByLabel('Common tests').fill(commands.join('\n'))
    await dialog.getByLabel('Execution limit').selectOption('1')
    await dialog.getByRole('button', { name: 'Check revision' }).click()
    await expect(dialog).toContainText(revision)
    const start = dialog.getByRole('button', { name: 'Start comparison' })
    await page.screenshot({ path: test.info().outputPath('comparison-launch.png'), animations: 'disabled' })
    await start.click()
    await expect(dialog.getByRole('alert')).toContainText('Preview again')
    await dialog.getByRole('button', { name: 'Check revision' }).click()
    await start.click()
    await expect(dialog.getByRole('alert')).toBeVisible()
    await start.click()
    await expect(dialog.getByRole('alert')).toContainText('Comparison deleted')
    expect(starts).toHaveLength(3)
    await dialog.getByRole('button', { name: 'Check revision' }).click()
    await start.click()
    const view = page.getByRole('region', { name: 'Model comparison' })
    await expect(view).toContainText('Execution failed')
    await expect(view).toContainText('Queue paused')
    await expect(view).toContainText('Fallback to Standard')
    await expect(view).toContainText('Additional input or model change')
    expect(starts).toHaveLength(4)
    expect(starts[3]).not.toBe(starts[2])
    expect(starts[0]).toBeTruthy()
    expect(starts[1]).not.toBe(starts[0])
    expect(starts[2]).toBe(starts[1])
    await view.getByRole('button', { name: 'Retry B' }).click()
    await expect(view.getByRole('alert')).toBeVisible()
    await expect(view).toContainText('Retry failed again')
    await page.reload()
    await expect(view).toContainText('Retry failed again')
    await view.getByRole('button', { name: 'Confirm retry for B' }).click()
    await expect(view.getByRole('button', { name: 'Retry B' })).toBeEnabled()
    expect(retries).toHaveLength(2)
    expect(retries[1]).toBe(retries[0])
    await view.getByRole('button', { name: 'Retry B' }).click()
    await expect(view).toContainText('Different from request')
    expect(retries).toHaveLength(3)
    expect(retries[2]).not.toBe(retries[0])
    await expect(view).toContainText('Changes reported')
    await expect(view).toContainText('B only')
    await expect(view.getByRole('rowheader').last()).toHaveText(/printf 'a {2}b'/, { useInnerText: true })
    await expect(view.locator('code').filter({ hasText: 'results.ts' })).toHaveText(/search {2}results\.ts/, { useInnerText: true })
    await expect(view).toContainText('skipped')
    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 900 })
      await expect.poll(() => view.evaluate(element => element.scrollWidth - element.clientWidth)).toBeLessThanOrEqual(1)
      await page.screenshot({ path: test.info().outputPath(`comparison-${width}.png`), animations: 'disabled' })
    }

    await view.evaluate((element) => {
      element.scrollTop = 100
    })
    await view.getByRole('region', { name: 'Candidate B' }).getByRole('link', { name: 'Open conversation' }).click()
    await expect(page).toHaveURL(/#\/chats\/deep$/)
    await page.goBack()
    await expect.poll(() => view.evaluate(element => element.scrollTop)).toBe(100)
    await view.getByRole('button', { name: 'Continue with A' }).click()
    await expect(page).toHaveURL(/#\/chats\/quick$/)
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible()
    await page.goBack()
    await expect(view).toContainText('Chosen')
    await expect(view.getByRole('button', { name: 'Continue with A' })).toHaveCount(0)
  })

  test('a trial keeps the queued comparison task fixed and lets people edit follow-ups', async ({ page }) => {
    await simulate(page, {
      chatId: 'deep',
      taskId: 'initial',
      messages: [
        { id: 'initial', text: 'Compare the search filters.' },
        { id: 'followup', text: 'Check the mobile view.' },
      ],
    })
    await page.goto(`${comparisonUrl()}#/chats/deep`)
    const sheet = page.getByRole('dialog', { name: 'Queued message' })
    const edit = sheet.getByRole('button', { name: 'Edit', exact: true })
    await page.getByRole('button', { name: '+ 1 other message', exact: true }).click()
    await page.getByRole('button', { name: 'Queued message options: Compare the search filters.' }).click()
    await expect(sheet).toBeVisible()
    await expect(edit).toHaveCount(0)
    await expect(sheet.getByRole('button', { name: 'Remove from queue' })).toBeEnabled()
    await page.keyboard.press('Escape')

    await page.getByRole('button', { name: 'Queued message options: Check the mobile view.' }).click()
    await edit.click()
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    await expect(composer).toHaveValue('Check the mobile view.')
    await composer.fill('Check mobile and desktop.')
    const saved = page.waitForRequest('**/api/chats/deep/messages/followup')
    await page.getByRole('button', { name: 'Save', exact: true }).click()
    expect((await saved).postDataJSON()).toMatchObject({ text: 'Check mobile and desktop.' })
  })

  test('only the chosen candidate can schedule messages or start a goal', async ({ page }) => {
    await simulate(page)
    const messages: unknown[] = []
    await page.route('**/api/chats/quick/messages', (route) => {
      const message = route.request().postDataJSON()
      messages.push(message)
      return route.fulfill({ json: message })
    })

    await page.goto(`${comparisonUrl()}#/chats/parent`)
    const view = page.getByRole('region', { name: 'Model comparison' })
    await view.getByRole('region', { name: 'Candidate A' }).getByRole('link', { name: 'Open conversation' }).click()
    const composer = page.getByRole('textbox', { name: 'Message', exact: true })
    const send = page.getByRole('button', { name: 'Send', exact: true })
    const schedule = page.getByRole('button', { name: 'Schedule message' })
    await composer.fill('Check the search filters.')
    await expect(send).toBeEnabled()
    await expect(schedule).toHaveCount(0)

    const objective = 'Verify the search filters.'
    await composer.fill(`/goal ${objective}`)
    await expect(page.getByTestId('goal-hint')).toContainText('Choose this candidate')
    await expect(send).toBeDisabled()
    await composer.press('Control+Enter')
    await expect(composer).toHaveValue(`/goal ${objective}`)
    await composer.fill('')

    await page.goBack()
    await view.getByRole('button', { name: 'Continue with A' }).click()
    await expect(schedule).toBeVisible()
    await composer.fill(`/goal ${objective}`)
    await expect(page.getByTestId('goal-hint')).toContainText('what to achieve')
    await send.click()
    await expect(composer).toHaveValue('')
    expect(messages).toEqual([expect.objectContaining({ text: objective, goal: true })])
  })

  test('a running comparison reopens with separate stop controls and clears results on revocation', async ({ page }) => {
    const { results, revoke } = await simulate(page)
    Object.assign(results.candidates[0], {
      state: 'question',
      canChoose: false,
      requested: { provider: 'antigravity', model: 'neon', reasoning: 'high' },
      observedProvider: 'antigravity',
      observedSelection: 'neon',
      observedModel: 'neon-high',
    })
    Object.assign(results.candidates[1], {
      state: 'running',
      canRetry: false,
      error: undefined,
      requested: { provider: 'opencode', model: 'auto/demo' },
      observedProvider: 'opencode',
      observedSelection: 'auto/demo',
      observedModel: 'example/demo',
    })
    await page.goto(`${comparisonUrl()}#/chats/parent`)
    const view = page.getByRole('region', { name: 'Model comparison' })
    await expect(view).toContainText('Needs an answer')
    await expect(view).toContainText('Selection · neon')
    await expect(view).toContainText('Selection · auto/demo')
    await expect(view).not.toContainText('Different from request')
    await view.getByRole('button', { name: 'Stop B', exact: true }).click()
    await expect(view).toContainText('Stopped')
    await expect(view.getByRole('button', { name: 'Stop A' })).toBeVisible()
    await view.getByRole('button', { name: 'Stop both' }).click()
    await expect(view).toContainText('Comparison stopped')
    revoke()
    await view.getByRole('button', { name: 'Refresh' }).click()
    await expect(view.getByRole('alert')).toContainText('No access')
    await expect(view.getByRole('region', { name: 'Candidate A' })).toHaveCount(0)
  })
})
