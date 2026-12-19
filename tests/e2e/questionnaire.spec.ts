import type {} from '../../scripts/fixtures/questionnaire'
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

for (const highlighted of [false, true]) {
  test(`revoking access dismisses ${highlighted ? 'a highlighted' : 'an opened'} question until a fresh action`, async ({ page }) => {
    const mutations: string[] = []
    await page.route('**/api/chats/chat/questions/question/{answer,cancel}', async (route) => {
      mutations.push(new URL(route.request().url()).pathname.split('/').at(-1)!)
      await route.fulfill({ json: { status: 'answering' } })
    })
    await page.goto(`${address}scripts/fixtures/questionnaire.html`)
    await page.waitForFunction(() => window.questionnaire)
    await page.evaluate((highlighted) => {
      window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
      if (highlighted)
        window.questionnaireHighlight('question')
    }, highlighted)
    if (!highlighted)
      await page.getByRole('button', { name: 'Answer', exact: true }).click()

    const dialog = page.getByRole('dialog', { name: 'Your input', exact: true })
    await expect(dialog).toBeVisible()
    await dialog.getByRole('textbox', { name: 'Your answer', exact: true }).fill('Ship it')
    await expect(dialog.getByRole('button', { name: 'Send answer', exact: true })).toBeEnabled()

    await page.evaluate(() => window.questionnaireAccess(true))
    await expect(dialog).toHaveCount(0)
    await expect(page.getByRole('status')).toContainText('Waiting for someone with access to this agent')
    await expect(page.getByRole('button', { name: 'Answer', exact: true })).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Send answer', exact: true })).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'No longer needed', exact: true })).toHaveCount(0)
    // A refreshed pending question must not revive the old highlighted dialog.
    await page.evaluate(() => window.questionnaire([{ id: 'plan', title: 'Which plan?' }]))
    await expect(dialog).toHaveCount(0)
    expect(mutations).toEqual([])

    await page.evaluate(() => window.questionnaireAccess(false))
    await expect(page.getByRole('button', { name: 'Answer', exact: true })).toBeVisible()
    await expect(dialog).toHaveCount(0)
    await page.evaluate(() => window.questionnaire([{ id: 'plan', title: 'Which plan?' }]))
    await expect(dialog).toHaveCount(0)
    expect(mutations).toEqual([])

    if (highlighted) {
      await page.evaluate(() => window.questionnaireHighlight())
      await page.evaluate(() => window.questionnaireHighlight('question'))
    }
    else {
      await page.getByRole('button', { name: 'Answer', exact: true }).click()
    }

    await expect(dialog).toBeVisible()
    if (highlighted)
      await dialog.getByRole('button', { name: 'Send answer', exact: true }).click()
    else
      await dialog.getByRole('button', { name: 'No longer needed', exact: true }).click()
    await expect(dialog).toHaveCount(0)
    expect(mutations).toEqual([highlighted ? 'answer' : 'cancel'])
  })
}

for (const width of [1440, 390]) {
  test(`multiple choices keep their comment and enforce the complete group at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 })
    let answer: any
    await page.route('**/api/chats/chat/questions/question/answer', async (route) => {
      answer = route.request().postDataJSON()
      await route.fulfill({ json: { status: 'answering' } })
    })
    await page.goto(`${address}scripts/fixtures/questionnaire.html`)
    await page.waitForFunction(() => window.questionnaire)
    await page.evaluate(() => window.questionnaire([
      {
        id: 'platforms',
        title: 'Which platforms?',
        mode: 'multiple',
        minChoices: 2,
        maxChoices: 2,
        options: [
          { id: 'android', label: 'Android', recommended: true },
          { id: 'web', label: 'Web' },
          { id: 'desktop', label: 'Desktop' },
        ],
      },
      { id: 'next', title: 'Next step?' },
    ]))
    await page.getByRole('button', { name: 'Answer', exact: true }).click()
    const send = page.getByRole('button', { name: 'Send answer', exact: true })
    await expect(page.getByRole('checkbox', { name: /Android/ })).not.toBeChecked()
    await expect(page.getByText('Recommended', { exact: true })).toBeVisible()
    await expect(send).toBeDisabled()
    await page.getByRole('checkbox', { name: /Android/ }).check()
    await page.getByRole('textbox', { name: /Comment or your own answer/ }).fill('Android first')
    await page.getByRole('textbox', { name: 'Your answer', exact: true }).fill('Ship it')
    await expect(page.getByRole('checkbox', { name: /Android/ })).toBeChecked()
    await expect(send).toBeDisabled()
    await expect(page.getByText('1 selected · Choose 1 more', { exact: true })).toBeVisible()
    await page.getByRole('checkbox', { name: 'Web', exact: true }).check()
    await expect(send).toBeEnabled()
    await page.getByRole('checkbox', { name: 'Desktop', exact: true }).check()
    await expect(send).toBeDisabled()
    await expect(page.getByText('3 selected · Remove 1', { exact: true })).toBeVisible()
    await page.getByRole('checkbox', { name: 'Desktop', exact: true }).uncheck()
    await send.click()
    await expect(page.getByRole('dialog')).not.toBeVisible()
    expect(answer.answers).toEqual({ platforms: { selected: ['android', 'web'], comment: 'Android first' }, next: { selected: [], comment: 'Ship it' } })
  })
}

test('single choice supports a comment and can be cleared for a text-only alternative', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => window.questionnaire([{ id: 'plan', title: 'Which plan?', options: [{ id: 'small', label: 'Small' }, { id: 'large', label: 'Large' }] }]))
  await page.getByRole('button', { name: 'Answer', exact: true }).click()
  await page.getByRole('radio', { name: 'Small', exact: true }).check()
  await page.getByRole('textbox').fill('A different plan')
  await expect(page.getByRole('radio', { name: 'Small', exact: true })).toBeChecked()
  await page.getByRole('button', { name: 'Clear choices' }).click()
  await expect(page.getByRole('radio', { name: 'Small', exact: true })).not.toBeChecked()
  await expect(page.getByRole('textbox')).toHaveValue('A different plan')
  await expect(page.getByRole('button', { name: 'Send answer', exact: true })).toBeEnabled()
})

test('submitted answers have a readable conversation summary', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaireHistory)
  await page.evaluate(() => window.questionnaireHistory(`My answers to your questions:\n\n${JSON.stringify([{
    questionId: 'platforms',
    question: 'Which platforms?',
    selected: [{ id: 'android', label: 'Android' }, { id: 'web', label: 'Web' }],
    comment: 'Android first\nWeb next',
  }])}`))
  const bubble = page.locator('.user-bubble')
  await expect(bubble).toContainText('Choices: Android, Web')
  await expect(bubble).toContainText('Comment: Android first\nWeb next')
  await expect(bubble).not.toContainText('questionId')
  await expect(bubble).not.toContainText('selected')
})

test('generated defaults use single selection for both cards and submission', async ({ page }) => {
  let answer: any
  await page.route('**/api/chats/chat/questions/question/answer', async (route) => {
    answer = route.request().postDataJSON()
    await route.fulfill({ json: { status: 'answering' } })
  })
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => window.questionnaire([{
    id: 'filters',
    title: 'Which editor?',
    options: [
      { id: 'structured', label: 'Structured editor', description: 'Groups and filters' },
      { id: 'expressions', label: 'Editor with expressions', description: 'Expressions too' },
      { id: 'simple', label: 'Simple filters', description: 'Conditions only' },
    ],
  }]))
  await page.getByRole('button', { name: 'Answer', exact: true }).click()
  await page.getByText('Structured editor', { exact: true }).click()
  await expect(page.getByRole('radio', { name: 'Structured editor Groups and filters', exact: true })).toBeChecked()
  await page.getByText('Simple filters', { exact: true }).click()
  await expect(page.getByRole('radio', { name: 'Structured editor Groups and filters', exact: true })).not.toBeChecked()
  await expect(page.getByRole('radio', { name: 'Simple filters Conditions only', exact: true })).toBeChecked()
  await expect(page.getByText('Choose one option, or answer using text only')).toBeVisible()
  const submission = page.waitForResponse('**/api/chats/chat/questions/question/answer')
  await page.getByRole('button', { name: 'Send answer', exact: true }).click()
  await submission
  expect(answer.answers.filters).toEqual({ selected: ['simple'], comment: '' })
})

for (const invalid of ['missing IDs', 'duplicate IDs']) {
  test(`unsupported questions with ${invalid} cannot produce an ambiguous answer`, async ({ page }) => {
    await page.goto(`${address}scripts/fixtures/questionnaire.html`)
    await page.waitForFunction(() => window.questionnaireRaw)
    await page.evaluate(invalid => window.questionnaireRaw([{
      id: 'filters',
      title: 'Which editor?',
      options: [
        { ...(invalid === 'duplicate IDs' ? { id: 'same' } : {}), label: 'Structured editor' },
        { ...(invalid === 'duplicate IDs' ? { id: 'same' } : {}), label: 'Simple filters' },
      ],
    }]), invalid)
    await page.getByRole('button', { name: 'Answer', exact: true }).click()
    await expect(page.getByRole('alert')).toContainText('Update the Cairn installation')
    await expect(page.getByRole('radio')).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Send answer', exact: true })).toBeDisabled()
    await page.route('**/api/chats/chat/questions/question/cancel', route => route.fulfill({ json: { status: 'cancelled' } }))
    await page.getByRole('button', { name: 'No longer needed', exact: true }).click()
    await expect(page.getByRole('dialog')).not.toBeVisible()
  })
}

for (const outcome of ['answering', 'cancelled', 'cancelled on submit']) {
  test(`interactive proposals expire on edits and reconcile an answer · ${outcome}`, async ({ page }) => {
    const submitted: { id: string, answers: { plan: { comment: string } } }[] = []
    await page.route('**/api/chats/chat', async (route) => {
      await route.fulfill({
        json: {
          id: 'chat',
          lifecycle: 'active',
          title: 'Review',
          agentName: 'Test agent',
          questions: [{ id: 'question', status: submitted.length ? outcome : 'pending', messageId: submitted[0]?.id }],
        },
      })
    })
    await page.route('**/api/chats/chat/questions/question/answer', async (route) => {
      submitted.push(route.request().postDataJSON())
      if (outcome === 'cancelled on submit') {
        await route.fulfill({ json: { id: 'question', messageId: submitted[0]!.id, status: 'cancelled' } })
        return
      }

      // The server received the POST, but its reply never reached the browser.
      await route.fulfill({ status: 500 })
    })
    await page.goto(`${address}scripts/fixtures/questionnaire.html`)
    await page.waitForFunction(() => window.reviewDecision)
    await page.evaluate(() => {
      window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
      window.reviewDecision('Proposal one')
    })
    const review = page.getByRole('button', { name: 'Review as question answer' })
    const dialog = page.getByRole('dialog', { name: 'Your input' })
    await review.click()
    await expect(dialog.getByRole('textbox')).toHaveValue('Proposal one')
    await page.evaluate(() => window.reviewDecision('Proposal two'))
    await expect(dialog).toBeHidden()
    expect(submitted).toHaveLength(0)
    await review.click()
    await expect(dialog.getByRole('textbox')).toHaveValue('Proposal two')
    await dialog.getByRole('button', { name: 'Send answer' }).click()
    if (outcome !== 'cancelled on submit') {
      await expect(dialog).toContainText('Outcome unknown')
      await dialog.getByRole('button', { name: 'Send answer' }).click()
    }

    await expect(dialog).toBeHidden()
    await expect(page.getByText(outcome === 'answering' ? /Accepted · / : /Delivery unconfirmed · /)).toBeVisible()
    await expect(review).toHaveCount(0)
    expect(submitted).toHaveLength(1)
    expect(submitted[0]!.answers.plan.comment).toBe('Proposal two')
  })
}
