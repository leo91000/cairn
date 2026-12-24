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

test('in place of the composer a questionnaire goes one question at a time and can wait', async ({ page }) => {
  let answer: any
  await page.route('**/api/chats/chat/questions/question/answer', async (route) => {
    answer = route.request().postDataJSON()
    await route.fulfill({ json: { status: 'answering' } })
  })
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaire([
      { id: 'title', title: 'Which title?', options: [{ id: 'friendly', label: 'Nothing waits for you' }, { id: 'plain', label: 'All clear', description: 'Two words' }] },
      { id: 'tone', title: 'Which tone?' },
    ])
  })

  const card = page.getByRole('form', { name: 'Designer asks' })
  await expect(card).toBeVisible()
  await expect(page.locator('[aria-live="polite"]').filter({ hasText: 'Designer asks: Which title?' })).toHaveCount(1)
  await expect(card).toContainText('1 of 2')
  // It opened by itself: the focus stays where it was.
  await expect(page.locator('body')).toBeFocused()
  // The numbers shown beside the choices work from there.
  await page.keyboard.press('1')
  await expect(card.getByRole('radio', { name: 'Nothing waits for you', exact: true })).toBeChecked()
  await card.getByRole('button', { name: 'Clear choices' }).click()
  const next = card.getByRole('button', { name: 'Next', exact: true })
  await expect(next).toBeDisabled()

  await card.getByRole('button', { name: 'Answer later', exact: true }).press('Enter')
  await expect(card).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Answer pending questions', exact: true })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(card.getByRole('radio', { name: 'Nothing waits for you', exact: true })).toBeFocused()

  await page.keyboard.press('2')
  await expect(card.getByRole('radio', { name: 'All clear Two words', exact: true })).toBeChecked()
  await next.click()
  await expect(card).toContainText('2 of 2')
  await expect(card.getByText('Which title?')).toHaveCount(0)
  await expect(card.getByRole('textbox', { name: 'Your answer', exact: true })).toBeFocused()

  // Going back keeps the choice.
  await card.getByRole('button', { name: 'Previous step', exact: true }).click()
  await expect(card.getByRole('radio', { name: 'All clear Two words', exact: true })).toBeChecked()
  await next.click()
  await page.keyboard.type('Calm')
  await page.keyboard.press('Enter')
  await expect(card).toHaveCount(0)
  expect(answer.answers).toEqual({ title: { selected: ['plain'], comment: '' }, tone: { selected: [], comment: 'Calm' } })
})

test('a question that arrives while a message is being written waits in its banner', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline(true)
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
  })
  await expect(page.getByRole('button', { name: 'Answer pending questions', exact: true })).toBeVisible()
  await expect(page.getByRole('form', { name: 'Designer asks' })).toHaveCount(0)
})

test('the composer comes back when the conversation with an open question is left', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
  })
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await expect(page.getByRole('form', { name: 'Designer asks' })).toBeVisible()
  await expect(message).toBeHidden()

  await page.evaluate(() => window.questionnaireLeave())
  await expect(page.getByRole('form', { name: 'Designer asks' })).toHaveCount(0)
  await expect(message).toBeVisible()
})

test('an answer being prepared waits for the person who looks at another page, except a secret', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaire([
      { id: 'title', title: 'Which title?', options: [{ id: 'calm', label: 'Calm' }, { id: 'plain', label: 'Plain' }] },
      { id: 'token', title: 'Which token?', secret: true },
      { id: 'tone', title: 'Which tone?' },
    ])
  })
  const card = page.getByRole('form', { name: 'Designer asks' })
  const answer = card.getByLabel('Your answer', { exact: true })
  const next = card.getByRole('button', { name: 'Next', exact: true })
  await card.getByRole('radio', { name: 'Plain', exact: true }).check()
  await next.click()
  await answer.fill('s3cret')
  await next.click()
  await answer.fill('Warm')

  await page.evaluate(() => window.questionnaireLeave())
  await expect(card).toHaveCount(0)
  await page.evaluate(() => window.questionnaireLeave(false))
  // The secret is asked again; everything else is still there.
  await expect(card).toContainText('2 of 3')
  await expect(answer).toHaveValue('')
  await answer.fill('s3cret')

  // Another conversation shown in the same card forgets it too.
  const questions = await page.evaluate(() => window.questionnaireShown())
  await page.evaluate(() => window.questionnaire([{ id: 'color', title: 'Which color?' }], 'other'))
  await expect(card).toContainText('Which color?')
  await page.evaluate(fields => window.questionnaire(fields), questions)
  await expect(card).toContainText('2 of 3')
  await expect(answer).toHaveValue('')
  await answer.fill('s3cret')
  await next.click()
  await expect(answer).toHaveValue('Warm')
  await card.getByRole('button', { name: 'Previous step', exact: true }).click()
  await card.getByRole('button', { name: 'Previous step', exact: true }).click()
  await expect(card.getByRole('radio', { name: 'Plain', exact: true })).toBeChecked()
})

test('a question left open does not open the one of a conversation where a message is being written', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
  })
  const card = page.getByRole('form', { name: 'Designer asks' })
  await expect(card).toBeVisible()

  await page.evaluate(() => {
    window.questionnaireInline(true)
    window.questionnaire([{ id: 'color', title: 'Which color?' }], 'other')
  })
  await expect(card).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Answer pending questions', exact: true })).toContainText('Which color?')
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible()

  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
  })
  await expect(card).toContainText('Which plan?')
})

for (const refused of [false, true]) {
  test(`${refused ? 'a refused' : 'an accepted'} answer leaves the question of the conversation opened meanwhile alone`, async ({ page }) => {
    const release = Promise.withResolvers<void>()
    await page.route('**/api/chats/chat/questions/question/answer', async (route) => {
      await release.promise
      await route.fulfill(refused ? { status: 503, json: { error: 'The installation is busy' } } : { json: { status: 'answering' } })
    })
    await page.goto(`${address}scripts/fixtures/questionnaire.html`)
    await page.waitForFunction(() => window.questionnaire)
    await page.evaluate(() => {
      window.questionnaireInline()
      window.questionnaireKeep()
      window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
    })
    const card = page.getByRole('form', { name: 'Designer asks' })
    const answer = card.getByRole('textbox', { name: 'Your answer', exact: true })
    await answer.fill('The short one')
    const settled = page.waitForResponse('**/questions/question/answer')
    await card.getByRole('button', { name: 'Send answer', exact: true }).click()
    await expect(card.getByRole('button', { name: 'Sending…', exact: true })).toBeDisabled()

    await page.evaluate(() => window.questionnaire([{ id: 'color', title: 'Which color?' }], 'other'))
    await expect(card).toContainText('Which color?')
    await answer.fill('Green')
    await expect(card.getByRole('button', { name: 'Send answer', exact: true })).toBeEnabled()

    release.resolve()
    await (await settled).finished()
    await page.keyboard.type(' or blue')
    await expect(answer).toHaveValue('Green or blue')
    await expect(answer).toBeFocused()
    await expect(card.getByRole('alert')).toHaveCount(0)

    // The refusal waits with its own question.
    if (refused) {
      await page.evaluate(() => window.questionnaire([{ id: 'plan', title: 'Which plan?' }]))
      await expect(card.getByRole('alert')).toContainText('The installation is busy')
      await expect(answer).toHaveValue('The short one')
    }
  })
}

for (const refused of [false, true]) {
  test(`${refused ? 'a refused' : 'an accepted'} answer leaves the next question of the same conversation to the person`, async ({ page }) => {
    const release = Promise.withResolvers<void>()
    await page.route('**/api/chats/chat/questions/question/answer', async (route) => {
      await release.promise
      await route.fulfill(refused ? { status: 503, json: { error: 'The installation is busy' } } : { json: { status: 'answering' } })
    })
    await page.goto(`${address}scripts/fixtures/questionnaire.html`)
    await page.waitForFunction(() => window.questionnaire)
    await page.evaluate(() => {
      window.questionnaireInline()
      window.questionnaireKeep()
      window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
      window.questionnaireAdd('color', 'Which color?')
    })
    const card = page.getByRole('form', { name: 'Designer asks' })
    const answer = card.getByRole('textbox', { name: 'Your answer', exact: true })
    await answer.fill('The short one')
    const settled = page.waitForResponse('**/questions/question/answer')
    await card.getByRole('button', { name: 'Send answer', exact: true }).click()
    await card.getByRole('button', { name: 'Next question', exact: true }).click()
    await answer.fill('Green')

    release.resolve()
    await (await settled).finished()
    await page.keyboard.type(' or blue')
    await expect(card).toContainText('Which color?')
    await expect(answer).toHaveValue('Green or blue')
    await expect(answer).toBeFocused()
  })
}

test('a question settled elsewhere closes, and the next one opens only when asked for', async ({ page }) => {
  await page.route('**/api/chats/chat/questions/color/answer', route => route.fulfill({ json: { status: 'answering' } }))
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaireKeep()
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
    window.questionnaireAdd('color', 'Which color?')
  })
  const card = page.getByRole('form', { name: 'Designer asks' })
  const answer = card.getByRole('textbox', { name: 'Your answer', exact: true })
  await answer.fill('The short one')

  await page.evaluate(() => window.questionnaireSettle('question'))
  await expect(card).toHaveCount(0)
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeFocused()
  const banner = page.getByRole('button', { name: 'Answer pending questions', exact: true })
  await expect(banner).toContainText('Which color?')

  await banner.click()
  await expect(answer).toHaveValue('')
  await answer.fill('Green')
  await page.evaluate(() => window.questionnaireAdd('size', 'Which size?'))
  await expect(card).toContainText('Which color?')
  await page.keyboard.press('Enter')
  await expect(card).toHaveCount(0)
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeFocused()

  // The list may still hold it for a moment: opening again starts from nothing.
  await banner.click()
  await expect(answer).toHaveValue('')
})

test('a question that arrives while a composer button has the focus waits in its banner', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => window.questionnaireInline())
  const attach = page.getByRole('button', { name: 'Attach', exact: true })
  await attach.focus()
  await page.evaluate(() => window.questionnaire([{ id: 'plan', title: 'Which plan?' }]))
  await expect(page.getByRole('button', { name: 'Answer pending questions', exact: true })).toBeVisible()
  await expect(page.getByRole('form', { name: 'Designer asks' })).toHaveCount(0)
  await expect(attach).toBeFocused()
})

test('a new question opens itself, not the one set aside, and never replaces the one being answered', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
  })
  const card = page.getByRole('form', { name: 'Designer asks' })
  await card.getByRole('button', { name: 'Answer later', exact: true }).press('Enter')
  await expect(card).toHaveCount(0)

  await page.evaluate(() => window.questionnaireAdd('color', 'Which color?'))
  await expect(card).toContainText('Which color?')
  await expect(card).toContainText('2 / 2')
  await expect(page.locator('[aria-live="polite"]').filter({ hasText: 'Designer asks: Which color?' })).toHaveCount(1)

  const answer = card.getByRole('textbox', { name: 'Your answer', exact: true })
  await answer.fill('Green')
  await page.evaluate(() => window.questionnaireAdd('size', 'Which size?'))
  await expect(card).toContainText('2 / 3')
  await expect(card).toContainText('Which color?')
  await expect(answer).toBeFocused()

  // The person is answering: a window that becomes a phone keeps the question, as a sheet.
  await page.evaluate(() => window.questionnaireInline(false, false))
  await expect(page.getByRole('dialog', { name: 'Your input', exact: true }).getByRole('textbox', { name: 'Your answer', exact: true })).toHaveValue('Green')
})

test('a question opens with its conversation even when the message field had the focus', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
  })
  const card = page.getByRole('form', { name: 'Designer asks' })
  await card.getByRole('button', { name: 'Answer later', exact: true }).click()
  await page.getByRole('textbox', { name: 'Message', exact: true }).focus()

  await page.evaluate(() => window.questionnaire([{ id: 'color', title: 'Which color?' }], 'other'))
  await expect(card).toContainText('Which color?')
  await expect(card.getByRole('textbox', { name: 'Your answer', exact: true })).toBeFocused()
})

test('a question opened from a link takes the focus', async ({ page }) => {
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline(true)
    window.questionnaireHighlight('question')
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
  })
  await expect(page.getByRole('form', { name: 'Designer asks' }).getByRole('textbox', { name: 'Your answer', exact: true })).toBeFocused()

  // Answered from another device meanwhile: the person stays where they were writing.
  await page.evaluate(() => window.questionnaireRaw([], 'answered'))
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeFocused()
})

test('sending from the keyboard keeps the focus on a refusal and returns it to the composer once accepted', async ({ page }) => {
  let refuse = true
  await page.route('**/api/chats/chat/questions/question/answer', route => refuse
    ? route.fulfill({ status: 503, json: { error: 'The installation is busy' } })
    : route.fulfill({ json: { status: 'answering' } }))
  await page.goto(`${address}scripts/fixtures/questionnaire.html`)
  await page.waitForFunction(() => window.questionnaire)
  await page.evaluate(() => {
    window.questionnaireInline()
    window.questionnaire([{ id: 'plan', title: 'Which plan?' }])
  })
  const card = page.getByRole('form', { name: 'Designer asks' })
  const answer = card.getByRole('textbox', { name: 'Your answer', exact: true })
  await expect(answer).toHaveAccessibleDescription('Which plan?')
  await answer.fill('The short one')

  // Escape that cancels a composed word does not put the question aside.
  await answer.dispatchEvent('keydown', { key: 'Escape', isComposing: true, bubbles: true })
  await expect(card).toBeVisible()
  // Enter that confirms a composed word does not send it.
  await answer.dispatchEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true })
  await expect(card.getByRole('alert')).toHaveCount(0)

  const send = card.getByRole('button', { name: 'Send answer', exact: true })
  await send.focus()
  await page.keyboard.press('Enter')
  await expect(card.getByRole('alert')).toContainText('The installation is busy')
  await expect(send).toBeFocused()

  refuse = false
  await page.keyboard.press('Enter')
  await expect(card).toHaveCount(0)
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeFocused()
})
