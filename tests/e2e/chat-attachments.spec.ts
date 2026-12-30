import type { Locator, Page } from '@playwright/test'
import type { Workspace } from './fixtures'
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { sendMessageAndWaitForSuccess } from './chat-turn-setup'
import {
  expect,
  expectChatReady,
  expectSingleScroll,
  initializeRepository,
  openChatDetails,
  signIn,
  isolatedWorkspaceTest as test,
  useRelayForHttpMocks,
} from './fixtures'
import { chooseTarget, filList, showWholeFil } from './navigation'
import { mockSpeech, openDictation } from './voice-fixtures'

test('unconfirmed deliveries preserve an image-only resend and leave the draft alone', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await signIn(page, `/chats/${chat.id}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([{
    name: 'only.svg',
    mimeType: 'image/svg+xml',
    buffer: Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="red"/></svg>'),
  }])
  await page.getByRole('button', { name: 'Preview only.svg' }).waitFor()
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect.poll(() => workspace.service.store.chatMessages(chat.id)).toHaveLength(1)
  const [original] = workspace.service.store.chatMessages(chat.id)
  workspace.service.store.unconfirmedDelivery(chat.id, original.id)
  await page.reload()
  await composer.fill('Draft in progress')
  await page.getByText('Delivery unconfirmed (1)').click()
  const notice = page.locator('details').filter({ hasText: 'Delivery unconfirmed' })
  await expect(notice.getByRole('button', { name: 'Preview only.svg' })).toBeVisible()
  await notice.getByRole('button', { name: 'Resend', exact: true }).click()
  await expect(notice).toHaveCount(0)
  await expect(composer).toHaveValue('Draft in progress')
  const [replacement] = (await workspace.api(`/api/chats/${chat.id}`)).messages
  expect(replacement.id).not.toBe(original.id)
  expect(replacement.attachments).toEqual(original.attachments)
  expect(replacement.status).toBe('queued')
  workspace.service.store.unconfirmedDelivery(chat.id, replacement.id)
  await page.reload()
  await page.getByText('Delivery unconfirmed (1)').click()
  await notice.getByRole('button', { name: 'Dismiss' }).click()
  await expect(notice).toHaveCount(0)
  await page.reload()
  await expect(composer).toHaveValue('Draft in progress')
  await expect(notice).toHaveCount(0)
  expect((await workspace.api(`/api/chats/${chat.id}`)).messages).toEqual([])
})

async function expectAttachmentTurnReady(page: Page, workspace: Workspace, filename: string) {
  // Delivered messages leave the pending queue. Match the rendered attachment
  // to its turn before checking the panel's own refresh.
  const chatId = page.url().split('/').at(-1)!
  const row = page.locator('.activity-message').filter({
    has: page.getByRole('button', { name: `Preview ${filename}`, exact: true }),
  })
  await expect(row).toHaveAttribute('data-message-id', /.+/)
  const messageId = await row.getAttribute('data-message-id')
  await expect.poll(async () => {
    const { execution } = await workspace.api(`/api/chats/${chatId}`)
    return { status: execution?.status, messageId: execution?.chatExecution?.messageId }
  }, { timeout: 30000 }).toEqual({ status: 'succeeded', messageId })
  await expectChatReady(page)
}

test('sent SVGs remain images in the mosaic, viewer and clipboard', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  let streamRequests = 0
  await page.route(/\/chats\/[^/]+\/attachments\/[^/?]+\/stream$/, (route) => {
    streamRequests++
    return route.continue()
  })
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: {
        write: async (items: ClipboardItem[]) => {
          const png = await items[0].getType('image/png')
          document.documentElement.dataset.copiedType = png.type
        },
      },
    })
  })
  initializeRepository(workspace.projectPath)
  await signIn(page, '/chats')
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([{
    name: 'logo.svg',
    mimeType: 'image/svg+xml',
    buffer: Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="red"/><script>document.documentElement.dataset.svgScript="executed"</script></svg>'),
  }])
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Inspect the vector logo.')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
  await page.reload() // Discard local draft object URLs; exercise the stored attachment.
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible()
  await expectAttachmentTurnReady(page, workspace, 'logo.svg')
  const message = page.locator('.activity-message').filter({ hasText: 'Inspect the vector logo.' })
  const thumbnail = message.getByRole('button', { name: 'Preview logo.svg', exact: true })
  await thumbnail.scrollIntoViewIfNeeded() // Stored thumbnails load only when near the viewport.
  await expect.poll(() => thumbnail.locator('img').evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(20)
  await thumbnail.click()
  const viewer = page.getByRole('dialog', { name: 'Attachment viewer' })
  await expect.poll(() => viewer.getByLabel('Image preview', { exact: true }).locator('img').evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(20)
  await page.keyboard.press('Escape')
  await message.getByRole('button', { name: 'More actions for logo.svg', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Copy image', exact: true }).click()
  await expect(page.locator('html')).toHaveAttribute('data-copied-type', 'image/png')
  expect(streamRequests).toBeGreaterThan(0)
  await expect(page.locator('html')).not.toHaveAttribute('data-svg-script', 'executed')
  await message.getByRole('button', { name: 'More actions for logo.svg', exact: true }).click()
  const download = page.waitForEvent('download')
  await page.getByRole('menuitem', { name: 'Download', exact: true }).click()
  expect((await download).suggestedFilename()).toBe('logo.svg')
  await expectChatReady(page)
})

test('download failures stay visible inside the attachment viewer', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await useRelayForHttpMocks(page)
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'canShare', { configurable: true, value: () => false })
  })
  const failure = 'The file could not be downloaded. Try again.'
  await page.route(/\/chats\/[^/]+\/attachments\/[^/?]+\/stream$/, route => route.fulfill({ status: 500, json: { error: failure } }))
  initializeRepository(workspace.projectPath)
  await signIn(page, '/chats')
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([{
    name: 'retry.txt',
    mimeType: 'text/plain',
    buffer: Buffer.from('Read this document.'),
  }])
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Check the file download.')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
  await expectAttachmentTurnReady(page, workspace, 'retry.txt')
  const message = page.locator('.activity-message').filter({ hasText: 'Check the file download.' })
  await message.getByRole('button', { name: 'Preview retry.txt', exact: true }).click()
  const viewer = page.getByRole('dialog', { name: 'Attachment viewer' })
  await viewer.getByRole('link', { name: 'Download retry.txt', exact: true }).click()
  const feedback = viewer.getByRole('status').filter({ hasText: failure })
  await expect(feedback).toBeVisible()
  expect(await feedback.evaluate((element) => {
    const bounds = element.getBoundingClientRect()
    return element.contains(document.elementFromPoint(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2))
  })).toBe(true)
  await viewer.getByRole('button', { name: 'Close viewer', exact: true }).click()
  await expect(viewer).toBeHidden()
})

test('uploads images and files, previews them and preserves attachments while editing the queue', async ({ page, workspace }) => {
  // WebKit alone needs about 46 seconds on CI for this whole journey.
  test.setTimeout(90000)
  await useRelayForHttpMocks(page)
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'canShare', { configurable: true, value: () => true })
    Object.defineProperty(navigator, 'share', {
      configurable: true,
      value: (data: ShareData) => {
        if (!navigator.userActivation.isActive)
          return Promise.reject(new DOMException('User activation expired', 'NotAllowedError'))
        document.documentElement.dataset.sharedFile = data.files?.[0]?.name
        return Promise.resolve()
      },
    })
  })
  initializeRepository(workspace.projectPath)
  await signIn(page, '/chats')
  const image = { name: 'design.png', mimeType: 'image/png', buffer: readFileSync('docs/screenshots/overview-desktop.png') }
  const notes = { name: 'review-notes.md', mimeType: 'text/markdown', buffer: Buffer.from('# Design review\nMake the controls easier to reach on mobile.') }
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([image])
  await page.locator('form').evaluate((form) => {
    const transfer = new DataTransfer()
    transfer.items.add(new File(['# Design review\nMake the controls easier to reach on mobile.'], 'review-notes.md', { type: 'text/markdown' }))
    form.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: transfer }))
  })
  await page.getByRole('textbox', { name: 'Message', exact: true }).evaluate((textarea) => {
    const transfer = new DataTransfer()
    transfer.items.add(new File(['fixture'], 'pasted.png', { type: 'image/png' }))
    textarea.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: transfer }))
  })
  await page.getByRole('button', { name: 'Remove pasted.png' }).click()
  // The ＋ button offers photos, the camera and any file.
  await page.getByRole('button', { name: 'Add images or files', exact: true }).click()
  const attachMenu = page.getByRole('menu', { name: 'Attach' })
  await expect(attachMenu.getByRole('menuitem')).toHaveText(['Photos', 'Camera', 'Files', 'French dictation', 'Hide next paste'])
  await page.keyboard.press('Escape')
  await expect(attachMenu).toBeHidden()
  await expect(page.getByRole('button', { name: 'Add images or files', exact: true })).toBeFocused()
  const tray = page.locator('form').getByRole('list', { name: 'Attachments' })
  await expect(tray.getByRole('button', { name: /^Preview / })).toHaveCount(2)
  await expect(tray.getByRole('button', { name: 'Preview review-notes.md', exact: true })).toContainText(/MD · \d+ B/)
  await expect(page.getByRole('button', { name: 'Preview design.png', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Preview design.png', exact: true }).click()
  const viewer = page.getByRole('dialog', { name: 'Attachment viewer' })
  await expect(viewer.getByRole('heading', { name: 'design.png' })).toBeVisible()
  await expect(viewer.getByText(/^PNG · [\d.]+ (KB|MB) · \d+ × \d+$/)).toBeVisible()
  await viewer.getByRole('button', { name: 'Actual size', exact: true }).click()
  const imagePreview = viewer.getByLabel('Image preview', { exact: true })
  await expect.poll(() => imagePreview.evaluate(element => element.scrollWidth > element.clientWidth || element.scrollHeight > element.clientHeight)).toBe(true)
  await viewer.getByRole('button', { name: 'Fit image', exact: true }).click()
  await page.keyboard.press('ArrowRight')
  await expect(viewer.getByRole('heading', { name: 'review-notes.md' })).toBeVisible()
  await expect(viewer.getByText('Uploaded when you send the message')).toBeVisible()
  await viewer.getByRole('button', { name: 'Previous attachment' }).click()
  await expect(viewer.getByRole('heading', { name: 'design.png' })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(viewer).toBeHidden()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Compare this design with the notes. fixture:chat-hang')
  await page.setViewportSize({ width: 1440, height: 1000 })
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('attachments-desktop-light.png'), animations: 'disabled' })
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page).toHaveURL(/\/chats\/[a-z]+-[a-z]+-[a-f0-9]{8}$/)
  const chatId = page.url().split('/').at(-1)!
  const user = page.locator('.activity-message').filter({ hasText: 'Compare this design' })
  await expect(user.getByRole('button', { name: 'Preview design.png', exact: true })).toBeVisible()
  // Attachments sit above the bubble, outside it.
  expect(await user.evaluate(element => element.querySelector('.message-attachments')!.compareDocumentPosition(element.querySelector('.user-bubble')!) & Node.DOCUMENT_POSITION_FOLLOWING)).toBeTruthy()
  await expect(user.getByRole('button', { name: 'Preview review-notes.md', exact: true })).toBeVisible()
  // The optimistic message is replaced once the agent acknowledges it; act on the settled one.
  await expect(page.locator('.activity-message').filter({ hasText: 'trace the component boundaries' })).toBeVisible()
  await expect(user.getByRole('status')).toHaveCount(0)
  // A slow original download must finish before the final Share gesture.
  let delayedOriginals = 0
  await page.route(/\/chats\/[^/]+\/attachments\/[^/?]+\/stream$/, async (route) => {
    delayedOriginals++
    await new Promise(resolve => setTimeout(resolve, 5500))
    await route.continue()
  }, { times: 1 })
  await user.getByRole('button', { name: 'More actions for review-notes.md', exact: true }).click()
  const actions = page.getByRole('menu', { name: 'Actions for review-notes.md' })
  await expect(actions.getByRole('menuitem', { name: 'Reuse in new message' })).toBeVisible()
  const share = actions.getByRole('menuitem', { name: 'Share', exact: true })
  await expect(share).toBeEnabled({ timeout: 15000 })
  await share.click()
  await expect(page.locator('html')).toHaveAttribute('data-shared-file', 'review-notes.md')
  expect(delayedOriginals).toBe(1)
  await user.getByRole('button', { name: 'More actions for review-notes.md', exact: true }).click()
  const download = actions.getByRole('menuitem', { name: 'Download' })
  const response = await page.request.get((await download.getAttribute('href'))!)
  expect(await response.text()).toContain('# Design review')
  expect(response.headers()['content-disposition']).toContain('attachment;')
  await page.keyboard.press('Escape')
  await expect(actions).toBeHidden()
  await user.getByRole('button', { name: 'Preview design.png', exact: true }).click()
  await expect(viewer.getByRole('heading', { name: 'design.png' })).toBeVisible()
  await expect(viewer.getByRole('link', { name: 'Download design.png' })).toBeVisible()
  await expect(viewer.getByRole('button', { name: 'Share design.png', exact: true })).toBeEnabled()
  await viewer.getByRole('button', { name: 'Share design.png', exact: true }).click()
  await expect(page.locator('html')).toHaveAttribute('data-shared-file', 'design.png')
  await expect(viewer.getByRole('list', { name: 'Attachments' }).getByRole('button')).toHaveCount(2)
  await page.keyboard.press('Escape')
  // Reuse puts the same record back in the draft, without uploading it again.
  await user.getByRole('button', { name: 'More actions for review-notes.md', exact: true }).click()
  await actions.getByRole('menuitem', { name: 'Reuse in new message' }).click()
  await expect(tray.getByRole('button', { name: 'Preview review-notes.md', exact: true })).toBeVisible()
  await tray.getByRole('button', { name: 'Remove review-notes.md' }).click()
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([image])
  await page.getByRole('button', { name: 'Send after this turn', exact: true }).click()
  await expect(page.getByTestId('queued-message')).toHaveCount(1)
  const lastMessage = async () => (await workspace.api(`/api/chats/${chatId}`)).messages.at(-1)
  const queued = await lastMessage()
  expect(queued).toMatchObject({ status: 'queued', attachments: [{ id: expect.any(String), name: image.name }] })
  // A refused item blocks sending but still counts as an unsent draft.
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([{ name: 'refused.dat', mimeType: 'application/octet-stream', buffer: Buffer.alloc(10 * 1024 * 1024 + 1) }])
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Keep this unsent draft')
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Keep this unsent draft')
  await expect(tray.getByRole('button', { name: 'Remove refused.dat', exact: true })).toBeVisible()
  await tray.getByRole('button', { name: 'Remove refused.dat', exact: true }).click()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('')
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Remove design.png' })).toBeVisible()
  await page.getByRole('button', { name: 'Add images or files', exact: true }).click()
  await expect(page.getByRole('menu', { name: 'Attach', exact: true })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'French dictation' })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Review this image next.')
  await page.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(lastMessage).toMatchObject({
    text: 'Review this image next.',
    attachments: [{ id: queued.attachments[0].id }],
  })
  await expect(page.getByLabel('Attach files', { exact: true })).toBeEnabled()
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([{ ...notes, name: 'follow-up.md' }, { ...image, name: 'mobile-design.png' }])
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Use this extra context.')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.mouse.move(0, 0)
  await expect(page.getByRole('button', { name: 'Send now', exact: true })).toBeInViewport()
  await expectSingleScroll(page)
  await page.screenshot({ path: test.info().outputPath('attachments-mobile-dark.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 320, height: 600 })
  await expectSingleScroll(page)
  await expect(page.getByRole('button', { name: 'Send after this turn', exact: true })).toBeInViewport()
  await page.getByRole('button', { name: 'Send now', exact: true }).click()
  await expect(page.locator('.activity-message').getByRole('button', { name: 'Preview follow-up.md', exact: true })).toBeVisible()
  await page.reload()
  await expect(page.locator('.activity-message').getByRole('button', { name: 'Preview design.png', exact: true })).toBeVisible()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('finish now')
  await page.getByRole('button', { name: 'Send now', exact: true }).click()
  // Finishing the current turn starts a second one. Require the exact edited
  // queue entry to complete before checking that the UI has settled.
  await expect.poll(async () => {
    const { execution } = await workspace.api(`/api/chats/${chatId}`)
    return { status: execution?.status, messageId: execution?.chatExecution?.messageId }
  }, { timeout: 30000 }).toEqual({ status: 'succeeded', messageId: queued.id })
  await expectChatReady(page)
  await expect.poll(async () => (await workspace.api(`/api/chats/${chatId}`)).messages.every((m: { status: string }) => m.status === 'delivered')).toBe(true)
  await expect(page.getByLabel('Attach files', { exact: true })).toBeEnabled()
  // Reload can restore a paused reading position. Exercise that state deliberately:
  // an offscreen attachment is visible to Playwright but its preview stays lazy.
  await page.locator('.activity-scroll').evaluate(element => element.scrollTop = 30)
  await expect(page.getByRole('button', { name: 'Latest messages', exact: true })).toBeVisible()
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([{ ...image, name: 'image-only.png' }])
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  const singleMessage = page.locator('.activity-message').filter({ has: page.getByRole('button', { name: 'Preview image-only.png', exact: true }) })
  const single = singleMessage.getByRole('button', { name: 'Preview image-only.png', exact: true })
  await expect(single).toBeVisible()
  // Scrolling into view can resume following. Let the reply finish before revealing
  // the thumbnail so the growing reply cannot scroll it out of view.
  await expectAttachmentTurnReady(page, workspace, 'image-only.png')
  // Acknowledgement replaces the optimistic row. Measure the settled image, since a
  // detached image can remain complete while its bounding rectangle is 0 × 0.
  await expect(singleMessage.getByRole('status')).toHaveCount(0)
  // The installation records the picture's 1440 × 1000 size, so the placeholder and the
  // picture take the same box: the conversation does not move when the preview loads.
  const box = /^width: 15rem; height: 10\.416\d*rem;$/
  await expect(single.locator('img, .animate-pulse').first()).toHaveAttribute('style', box)
  await expect(single).not.toBeInViewport()
  await single.scrollIntoViewIfNeeded()
  await expect(single).toBeInViewport()
  await expect(single.locator('img')).toHaveJSProperty('complete', true)
  await expect(single.locator('img')).toHaveAttribute('style', box)
  const loaded = await single.locator('img').evaluate(img => img.getBoundingClientRect().width / img.getBoundingClientRect().height)
  expect(loaded).toBeCloseTo(1.44, 2)
  // A file over 10 MB stays in the draft with its reason and blocks sending until it is removed.
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([{ name: 'large.dat', mimeType: 'application/octet-stream', buffer: Buffer.alloc(10 * 1024 * 1024 + 1) }])
  await expect(tray.getByText('Too large (10.0 MB > 10 MB)', { exact: true })).toBeVisible()
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Here is the dump')
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeDisabled()
  await tray.getByRole('button', { name: 'Remove large.dat' }).click()
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled()
})

test('project vocabulary can be saved and cleared without any recognizer or microphone', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const actions: string[] = []
  await page.route('**/dictation', (route) => {
    actions.push(route.request().postDataJSON().action)
    return route.fulfill({ json: { nodes: [] } })
  })
  await page.addInitScript(() => {
    Object.defineProperty(window, 'SpeechRecognition', { value: undefined })
    Object.defineProperty(window, 'webkitSpeechRecognition', { value: undefined })
    Object.defineProperty(navigator, 'mediaDevices', {
      value: {
        getUserMedia() {
          document.documentElement.dataset.micRequested = 'true'
          throw new Error('No microphone')
        },
      },
    })
  })

  await signIn(page, `/chats/${chat.slug}`)
  for (const [before, after] of [['', 'carne=Cairn'], ['carne=Cairn', ''], ['', '']]) {
    const dialog = await openDictation(page)
    await expect(dialog.getByText(/Local dictation requires/)).toBeVisible()
    await expect(dialog.getByText(/No transcription node available/)).toBeVisible()
    await dialog.getByText(/Vocabulary ·/).click()
    const field = dialog.getByLabel('Project vocabulary')
    await expect(field).toHaveValue(before)
    if (before !== after) {
      await field.fill(after)
      await dialog.getByRole('button', { name: 'Save vocabulary' }).click()
      await expect(dialog.getByText(after ? 'Vocabulary saved.' : 'Vocabulary cleared.')).toBeVisible()
    }

    await dialog.getByRole('button', { name: 'Close dialog' }).click()
    await expect(dialog).toBeHidden()
  }

  await expect(page.locator('html')).not.toHaveAttribute('data-mic-requested', 'true')
  expect(actions).toEqual(['status', 'status', 'status'])
})

test('voice and image comments protect pasted fragments and the lexicon refuses secrets', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  const fixture = 'sk-0123456789abcdefghij'

  async function pasteDetected(field: Locator, prefix: string) {
    // The token is detectable on the clipboard, but loses its word boundary after X.
    await field.fill(prefix)
    const prevented = await field.evaluate((input: HTMLTextAreaElement, value) => {
      input.setSelectionRange(input.value.length, input.value.length)
      const clipboardData = new DataTransfer()
      clipboardData.setData('text/plain', value)
      const event = new Event('paste', { bubbles: true, cancelable: true })
      Object.defineProperty(event, 'clipboardData', { value: clipboardData })
      return !input.dispatchEvent(event)
    }, fixture)
    expect(prevented).toBe(true)
    await expect(field).toHaveValue(`${prefix}⟦hidden⟧`)
  }

  await page.addInitScript((fixture) => {
    const save = Storage.prototype.setItem
    Storage.prototype.setItem = function (key, value) {
      if (String(value).includes(fixture))
        document.documentElement.dataset.unsafeDraft = 'true'
      return save.call(this, key, value)
    }
  }, fixture)
  await mockSpeech(page)
  await signIn(page, `/chats/${chat.id}`)
  const queue = page.getByRole('button', { name: 'Queue', exact: true })
  await expect(queue).toBeVisible()
  const dialog = await openDictation(page)
  await dialog.getByText(/Vocabulary ·/).click()
  const vocabulary = dialog.getByLabel('Project vocabulary')
  await pasteDetected(vocabulary, 'carne=X')
  await dialog.getByRole('button', { name: 'Save vocabulary' }).click()
  await expect(dialog.getByRole('alert')).toContainText('Remove possible secrets')
  await vocabulary.fill('')
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await page.getByRole('button', { name: 'Stop dictation' }).click()
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  await pasteDetected(dialog.getByLabel('Reviewed transcript'), 'Check X')
  await dialog.getByRole('button', { name: 'Insert into draft' }).click()
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await expect(composer).toHaveValue('Check X⟦hidden⟧')

  await page.getByLabel('Attach files', { exact: true }).setInputFiles({
    name: 'draft.png',
    mimeType: 'image/png',
    buffer: Buffer.from(await syntheticImage(page, 'image/png'), 'base64'),
  })
  await page.getByRole('button', { name: 'Annotate draft.png' }).click()
  const editor = page.getByRole('dialog', { name: 'Annotate image' })
  await pasteDetected(editor.getByLabel('Draft comment'), 'Compare X')
  await editor.getByRole('button', { name: 'Replace in draft' }).click()
  await page.getByLabel('Attach files', { exact: true }).setInputFiles({
    name: 'other.png',
    mimeType: 'image/png',
    buffer: Buffer.from(await syntheticImage(page, 'image/png'), 'base64'),
  })
  await page.getByRole('button', { name: 'Compare images' }).click()
  const modal = page.getByRole('dialog', { name: 'Compare draft images' })
  await pasteDetected(modal.getByLabel('Before comment'), 'Before X')
  await modal.getByRole('button', { name: 'Close dialog' }).click()
  const safe = 'Check X⟦hidden⟧\n\nannotated-1.png — Compare X⟦hidden⟧'
  await expect(composer).toHaveValue(safe)
  await expect(page.getByRole('checkbox', { name: /Not a secret/ })).toHaveCount(0)
  await queue.click()
  await expect.poll(() => workspace.service.store.chatMessages(chat.id).map(message => message.text)).toEqual([safe])
  await expect(page.locator('html')).not.toHaveAttribute('data-unsafe-draft', 'true')
})

test('a retained dictation cannot replace a newer vocabulary saved in the same project', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await page.setViewportSize({ width: 1440, height: 900 })
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  for (const chat of [first, second])
    workspace.service.chatRun(chat.id, 'Vocabulary review')

  await mockSpeech(page)
  await signIn(page, `/chats/${first.slug}`)
  await showWholeFil(page)
  const row = (id: string) => filList(page).locator(`[data-fil-key="chat:${id}"]`)
  const dialog = page.getByRole('dialog', { name: 'French dictation' })
  const field = dialog.getByLabel('Project vocabulary')
  const transcript = dialog.getByLabel('Reviewed transcript')
  const toggle = dialog.getByText(/Vocabulary ·/)
  for (const [chat, terms, expected] of [[first, 'carne=Cairn', 'Cairn et a c p'], [second, 'a c p=ACP', 'carne et ACP']] as const) {
    await expect(page).toHaveURL(new RegExp(`/chats/${chat.slug}$`))
    await openDictation(page)
    await toggle.click()
    await expect(field).toHaveValue('')
    await field.fill(terms)
    if (chat === second) {
      await dialog.getByRole('button', { name: 'Save vocabulary' }).click()
      await expect(dialog.getByText('Vocabulary saved.')).toBeVisible()
    }

    await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
    await page.getByRole('button', { name: 'Stop dictation' }).click()
    await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
    await page.getByRole('button', { name: 'Review', exact: true }).click()
    await expect(transcript).toHaveValue(expected)
    await dialog.getByRole('button', { name: 'Close dialog' }).click()
    await expect(dialog).toBeHidden()
    await row(chat === first ? second.id : first.id).click()
  }

  await expect(page).toHaveURL(new RegExp(`/chats/${first.slug}$`))
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  await dialog.getByRole('button', { name: 'Restore original' }).click()
  await expect(transcript).toHaveValue('carne et a c p')
  await toggle.click()
  await dialog.getByRole('button', { name: 'Reapply to original' }).click()
  await expect(transcript).toHaveValue('Cairn et a c p')
  await dialog.getByRole('button', { name: 'Insert into draft' }).click()
  await openDictation(page)
  await toggle.click()
  await expect(field).toHaveValue('a c p=ACP')
})

test('French local dictation follows edits and returns only to the original draft', async ({ page, workspace }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await useRelayForHttpMocks(page)
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  for (const [chat, title] of [[first, 'Dictation target'], [second, 'Separate draft']] as const) {
    workspace.service.store.put('chats', { id: chat.id, title })
    workspace.service.chatRun(chat.id, title)
  }

  await mockSpeech(page)
  const requests: string[] = []
  await page.route('**/dictation', (route) => {
    requests.push(route.request().postDataJSON().action)
    return route.fulfill({ json: { nodes: [] } })
  })

  await signIn(page, `/chats/${first.slug}`)
  await showWholeFil(page)
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Test ici.')
  await message.evaluate((element: HTMLTextAreaElement) => element.setSelectionRange(4, 4))
  const dialog = await openDictation(page)
  await dialog.getByText(/Vocabulary ·/).click()
  await dialog.getByLabel('Project vocabulary').fill('carne=Cairn\na c p=ACP')
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await expect(page.getByRole('button', { name: 'Stop dictation' })).toBeVisible()
  const schedule = page.getByRole('button', { name: 'Schedule message', exact: true })
  await expect(schedule).toBeDisabled()
  await message.fill('Autre test ici.')
  const row = (id: string) => filList(page).locator(`[data-fil-key="chat:${id}"]`)
  await row(second.id).click()
  await expect(page).toHaveURL(new RegExp(`/chats/${second.slug}$`))
  await message.fill('Independent')
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  await expect(page.getByText('Review French dictation', { exact: true })).toBeHidden()
  await expect(message).toHaveValue('Independent')
  await row(first.id).click()
  await expect(schedule).toBeDisabled()
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  const transcript = dialog.getByLabel('Reviewed transcript')
  await expect(transcript).toHaveValue('Cairn et ACP')
  await dialog.getByRole('button', { name: 'Restore original' }).click()
  await expect(transcript).toHaveValue('carne et a c p')
  await transcript.fill('Cairn et ACP')
  await dialog.getByText(/Vocabulary ·/).click()
  await dialog.getByLabel('Project vocabulary').fill('carne=Cairn')
  await dialog.getByRole('button', { name: 'Save vocabulary' }).click()
  await expect(dialog.getByText('Vocabulary saved.')).toBeVisible()
  await expect(transcript).toHaveValue('Cairn et ACP')
  await dialog.getByText(/Vocabulary ·/).click()
  await test.info().attach('dictation-review', { body: await dialog.screenshot({ animations: 'disabled' }), contentType: 'image/png' })
  await dialog.getByRole('button', { name: 'Insert into draft' }).click()
  await expect(message).toHaveValue('Autre test Cairn et ACP ici.')
  await expect(schedule).toBeEnabled()
  expect(requests).not.toContain('transcribe')
})

test('the phone Fil keeps hidden reviews with their original conversation', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await page.setViewportSize({ width: 390, height: 844 })
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  for (const chat of [first, second])
    workspace.service.chatRun(chat.id, 'Voice navigation')

  await mockSpeech(page)
  await signIn(page, `/chats/${first.slug}`)
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Origin')
  const dialog = await openDictation(page)
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await expect(page.getByRole('button', { name: 'Stop dictation' })).toBeVisible()
  const back = async () => {
    await page.getByRole('button', { name: 'Conversations', exact: true }).click()
    await page.getByRole('link', { name: 'Back to the Fil', exact: true }).click()
    await showWholeFil(page)
  }

  const row = (id: string) => filList(page).locator(`[data-fil-key="chat:${id}"]`).getByRole('button', { name: /^Open “/ })
  await back()
  await expect(page.locator('html')).toHaveAttribute('data-mic-closed', 'true')
  await row(second.id).click()
  await message.fill('Separate message')
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  await expect(message).toHaveValue('Separate message')
  await expect(page.getByText('Review French dictation', { exact: true })).toBeHidden()
  await back()
  await row(first.id).click()
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  await expect(dialog.getByLabel('Reviewed transcript')).toHaveValue('carne et a c p')
  await dialog.getByLabel('Reviewed transcript').fill('Cairn')
  await dialog.getByRole('button', { name: 'Close dialog' }).click()
  await back()
  await row(second.id).click()
  await expect(message).toHaveValue('Separate message')
  await back()
  await row(first.id).click()
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  await expect(dialog.getByLabel('Reviewed transcript')).toHaveValue('Cairn')
  await dialog.getByRole('button', { name: 'Insert into draft' }).click()
  await expect(message).toHaveValue('Origin Cairn')
})

for (const initial of ['Test ici.', '']) {
  test(`the ${initial ? 'written' : 'voice-only'} plain draft stays distinct from a link to the same project during dictation`, async ({ page, workspace }) => {
    const name = initial ? 'Written draft project' : 'Voice-only project'
    const project = await workspace.service.project({ name, path: workspace.projectPath })
    await page.setViewportSize({ width: 1440, height: 900 })
    await mockSpeech(page)
    await signIn(page, `/chats?project=${project.id}`)
    await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'New conversation', exact: true }).click()
    await expect(page).toHaveURL(/\/chats$/)
    const message = page.getByRole('textbox', { name: 'Message', exact: true })
    if (initial)
      await message.fill(initial)
    await chooseTarget(page, 'Project', name)
    const dialog = await openDictation(page)
    await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
    await expect(page.getByRole('button', { name: 'Stop dictation' })).toBeVisible()
    await page.goBack()
    await expect(message).toHaveValue('')
    await expect(page.locator('html')).toHaveAttribute('data-mic-closed', 'true')
    await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
    await expect(page.getByText('Review French dictation', { exact: true })).toBeHidden()
    await page.goForward()
    await expect(message).toHaveValue(initial)
    await page.getByRole('button', { name: 'Review', exact: true }).click()
    await expect(dialog.getByLabel('Reviewed transcript')).toHaveValue('carne et a c p')
  })
}

test('deleting another conversation leaves the original dictation review available', async ({ page, workspace }) => {
  test.setTimeout(60000)
  await page.setViewportSize({ width: 1440, height: 900 })
  const first = await workspace.api('/api/chats', 'POST', {})
  const second = await workspace.api('/api/chats', 'POST', {})
  for (const [chat, title] of [[first, 'Keep this review'], [second, 'Delete this conversation']] as const) {
    workspace.service.store.put('chats', { id: chat.id, title })
    workspace.service.chatRun(chat.id, title)
  }

  await mockSpeech(page)
  await signIn(page, `/chats/${first.slug}`)
  await showWholeFil(page)
  const dialog = await openDictation(page)
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await page.getByRole('button', { name: 'Stop dictation' }).click()
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  const review = page.getByRole('button', { name: 'Review', exact: true })
  await expect(review).toBeVisible()
  const row = (id: string) => filList(page).locator(`[data-fil-key="chat:${id}"]`)
  await row(second.id).click()
  await expect(page).toHaveURL(new RegExp(`/chats/${second.slug}$`))
  await (await openChatDetails(page)).action('Delete conversation').click()
  await page.getByRole('dialog', { name: 'Delete conversation?', exact: true }).getByRole('button', { name: 'Delete now', exact: true }).click()
  await expect(page).toHaveURL(/\/chats$/)
  await row(first.id).click()
  await review.click()
  await expect(dialog.getByLabel('Reviewed transcript')).toHaveValue('carne et a c p')
})

test('opening a new conversation preserves an existing conversation’s dictation caret', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await page.setViewportSize({ width: 1440, height: 900 })
  await mockSpeech(page)
  await signIn(page, `/chats/${chat.slug}`)
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Test ici.')
  await message.evaluate((element: HTMLTextAreaElement) => element.setSelectionRange(4, 4))
  const dialog = await openDictation(page)
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await expect(page.getByRole('button', { name: 'Stop dictation' })).toBeVisible()
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'New conversation', exact: true }).click()
  await expect(page.locator('html')).toHaveAttribute('data-mic-closed', 'true')
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  await page.goBack()
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  await dialog.getByLabel('Reviewed transcript').fill('Cairn')
  await dialog.getByRole('button', { name: 'Insert into draft' }).click()
  await expect(message).toHaveValue('Test Cairn ici.')
})

test('a fresh conversation retires the previous unsent dictation at the same address', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 })
  await mockSpeech(page)
  await signIn(page, '/chats')
  const dialog = await openDictation(page)
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await page.getByRole('button', { name: 'Stop dictation' }).click()
  await page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'New conversation', exact: true }).click()
  await expect(page.getByText('Transcribing…', { exact: true })).toBeHidden()
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  await expect(page.getByText('Review French dictation', { exact: true })).toBeHidden()
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('')
})

test('opening code review stops dictation and keeps the transcript out of feedback', async ({ page, workspace }) => {
  await mockSpeech(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, `/chats/${chat.id}`)
  // The composer can mount before the conversation header moves the attachment button.
  await expectChatReady(page)
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Draft')
  const dialog = await openDictation(page)
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await expect(page.getByRole('button', { name: 'Stop dictation' })).toBeVisible()

  const panel = await openChatDetails(page)
  await panel.action('Review changes').click()
  const review = page.getByRole('dialog', { name: 'Review changes' })
  await expect(review).toBeVisible()
  await expect(page.locator('html')).toHaveAttribute('data-mic-closed', 'true')
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  await expect(review).not.toContainText('carne et a c p')
  await review.getByRole('button', { name: 'Close dialog' }).click()

  await expect(message).toHaveValue('Draft')
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  await expect(dialog.getByLabel('Reviewed transcript')).toHaveValue('carne et a c p')
  expect(workspace.service.store.chatMessages(chat.id)).toHaveLength(0)
})

for (const destination of ['local', 'node']) {
  test(`a private fill review stops the microphone during ${destination} dictation and keeps the draft separate`, async ({ page, workspace }) => {
    await useRelayForHttpMocks(page)
    const chat = await workspace.api('/api/chats', 'POST', {})
    await mockSpeech(page)
    const node = destination === 'node'
    const actions: string[] = []
    await page.route('**/dictation', (route) => {
      actions.push(route.request().postDataJSON().action)
      return route.fulfill({ json: { nodes: [{ id: 'fixture', name: 'Studio' }] } })
    })
    const request = {
      requestId: randomUUID(),
      status: 'pending',
      origin: 'https://signin.example.test',
      selector: '#password',
      expiresAt: Date.now() + 600000,
    }
    await page.route('**/secret-requests', route => route.fulfill({
      json: { agentId: '00000000-0000-4000-8000-000000000001', requests: [request] },
    }))
    await page.route('**/secret-references', route => route.fulfill({ json: { accounts: [], profiles: [] } }))
    await signIn(page, `/chats/${chat.id}`)

    // Let the pending request render before opening the attachment menu.
    const reviewFill = page.getByRole('button', { name: 'Review fill' })
    await expect(reviewFill).toBeVisible()

    const message = page.getByRole('textbox', { name: 'Message', exact: true })
    await message.fill('Draft')
    const dialog = await openDictation(page)
    await dialog.getByRole('button', { name: node ? 'Record for Studio fixture' : 'Dictate on this device' }).click()
    await expect(page.getByRole('button', { name: 'Stop dictation' })).toBeVisible()
    await reviewFill.click()
    const consent = page.getByRole('dialog', { name: 'Private 1Password request' })
    await expect(consent).toContainText(request.selector)
    await expect(page.locator('html')).toHaveAttribute('data-mic-closed', 'true')
    await page.evaluate(event => window.dispatchEvent(new Event(event)), node ? 'deliver-audio' : 'deliver-transcript')
    await expect(consent).not.toContainText('carne et a c p')
    await consent.getByRole('button', { name: 'Close dialog' }).click()
    await expect(message).toHaveValue('Draft')
    if (node) {
      await expect(page.getByRole('button', { name: 'Confirm destination' })).toBeVisible()
      expect(actions).toEqual(['status'])
    }
    else {
      await page.getByRole('button', { name: 'Review', exact: true }).click()
      await expect(dialog.getByLabel('Reviewed transcript')).toHaveValue('carne et a c p')
    }

    expect(workspace.service.store.chatMessages(chat.id)).toHaveLength(0)
  })
}

test('the mobile questionnaire stops the microphone and leaves its answer blank', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await page.setViewportSize({ width: 390, height: 844 })
  await mockSpeech(page)
  await signIn(page, `/chats/${chat.id}`)
  const dialog = await openDictation(page)
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await expect(page.getByRole('button', { name: 'Stop dictation' })).toBeVisible()

  // Another client starts a turn while the user is speaking. Synchronize on the
  // actual question, which can arrive before the worker finishes that turn.
  await workspace.api(`/api/chats/${chat.id}/messages`, 'POST', { id: randomUUID(), text: 'fixture:cairn-question' })
  const answer = page.getByRole('button', { name: 'Answer', exact: true })
  await answer.waitFor()
  await expect(page.getByRole('button', { name: 'Stop dictation' })).toBeVisible()
  await answer.click()
  await expect(page.locator('html')).toHaveAttribute('data-mic-closed', 'true')
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  await expect(page.getByRole('button', { name: 'Send answer', exact: true })).toBeDisabled()
  await page.getByRole('button', { name: 'No longer needed', exact: true }).click()
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  await expect(dialog.getByLabel('Reviewed transcript')).toHaveValue('carne et a c p')
})

test('a pending review protects even an empty draft from a queued edit', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await mockSpeech(page)
  await signIn(page, `/chats/${chat.id}`)
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await message.fill('Queued')
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect(message).toHaveValue('')
  const dialog = await openDictation(page)
  await dialog.getByRole('button', { name: 'Dictate on this device' }).click()
  await page.getByRole('button', { name: 'Stop dictation' }).click()
  await page.evaluate(() => window.dispatchEvent(new Event('deliver-transcript')))
  await page.getByRole('button', { name: /^Queued message options/ }).first().click()
  await page.getByRole('dialog', { name: 'Queued message' }).getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(message).toHaveValue('')
  await page.getByRole('button', { name: 'Review', exact: true }).click()
  await expect(dialog.getByLabel('Reviewed transcript')).toHaveValue('carne et a c p')
})

test('node dictation requires a second confirmation and cancels in-flight audio on permission loss', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  await mockSpeech(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const records: Record<string, unknown>[] = []
  const pending = Promise.withResolvers<void>()
  await page.route('**/dictation', async (route) => {
    const body = route.request().postDataJSON()
    records.push(body)
    if (body.action === 'transcribe') {
      await pending.promise
      return route.fulfill({ json: { text: 'Late transcript' } }).catch(() => {})
    }

    return route.fulfill({ json: { nodes: [{ id: 'other', name: 'Studio' }, { id: 'fixture', name: 'Studio' }] } })
  })
  try {
    await signIn(page, `/chats/${chat.id}`)
    const message = page.getByRole('textbox', { name: 'Message', exact: true })
    await message.fill('Before')
    const dialog = await openDictation(page)
    await dialog.getByRole('button', { name: 'Record for Studio fixture' }).click()
    await page.getByRole('button', { name: 'Stop dictation' }).click()
    // A suspended worklet must not keep recording while the UI processes the clip.
    expect(await page.locator('html').getAttribute('data-mic-closed')).toBe('true')
    await page.evaluate(() => window.dispatchEvent(new Event('deliver-audio')))
    await page.getByRole('button', { name: 'Confirm destination' }).click()
    expect(records.map(body => body.action)).toEqual(['status'])
    await expect(dialog.getByText('fixture', { exact: true })).toBeVisible()
    await dialog.getByRole('button', { name: 'Send audio to Studio' }).click()
    await expect.poll(() => records.length).toBe(2)
    expect(records[1]).toMatchObject({
      action: 'transcribe',
      nodeId: 'fixture',
      consent: true,
      requestId: expect.any(String),
      audio: 'AAAAQAAAAMA=',
    })
    await page.evaluate(() => window.dispatchEvent(new Event('revoke-microphone')))
    await expect.poll(() => records.at(-1)).toEqual({ chatId: chat.id, action: 'cancel', requestId: records[1].requestId })
    pending.resolve()
    await expect(page.getByText('Dictation failed', { exact: true })).toBeVisible()
    await expect(message).toHaveValue('Before')
  }
  finally {
    pending.resolve()
  }
})

async function syntheticImage(page: Page, type: string) {
  return page.evaluate((type) => {
    const canvas = document.createElement('canvas')
    canvas.width = 400
    canvas.height = 200
    const context = canvas.getContext('2d')!
    context.fillStyle = '#fff'
    context.fillRect(0, 0, canvas.width, canvas.height)
    context.fillStyle = '#183976'
    context.fillRect(40, 20, 120, 40)
    context.fillStyle = '#fff'
    context.font = '16px sans-serif'
    context.fillText('Continue', 65, 45)
    context.fillStyle = '#213046'
    context.fillText('Demo account', 41, 90)
    return canvas.toDataURL(type).split(',')[1]
  }, type)
}

test('re-editing keeps the safe image name already used in a comment', async ({ page, workspace }) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await useRelayForHttpMocks(page)
  const { promise: gate, resolve: release } = Promise.withResolvers<void>()
  await page.route(`**/api/chats/${chat.slug}**`, async (route) => {
    await gate
    await route.continue()
  })
  try {
    await signIn(page, `/chats/${chat.slug}`)
    const buffer = Buffer.from(await syntheticImage(page, 'image/png'), 'base64')
    await page.getByLabel('Attach files', { exact: true }).setInputFiles(['private.png', 'another.png'].map(name => ({
      name,
      mimeType: 'image/png',
      buffer,
    })))
    await expect(page.getByRole('button', { name: 'Preview private.png' })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Annotate private.png' })).toHaveCount(0)
  }
  finally {
    release()
  }

  const edit = async (name: string, comment = '') => {
    await page.getByRole('button', { name: `Annotate ${name}` }).click()
    const editor = page.getByRole('dialog', { name: 'Annotate image' })
    if (comment)
      await editor.getByLabel('Draft comment').fill(comment)
    await editor.getByRole('button', { name: 'Replace in draft' }).click()
    await expect(editor).toBeHidden()
  }

  await edit('private.png', 'First')
  await edit('annotated-1.png')
  await expect(page.getByRole('button', { name: 'Preview annotated-1.png' })).toBeVisible()
  await page.getByRole('button', { name: 'Remove annotated-1.png', exact: true }).click()
  await edit('another.png', 'Second')
  await expect(page.getByRole('button', { name: 'Preview annotated-2.png' })).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('annotated-1.png — First\n\nannotated-2.png — Second')
})

test('comparison replaces both imported JPEGs atomically and sends only fresh PNGs', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await signIn(page, `/chats/${chat.id}`)
  const uploads: string[] = []
  await page.route(/\/attachments\/[^/?]+\?name=/, (route) => {
    uploads.push(route.request().url())
    return route.continue()
  })

  const jpeg = Buffer.from(await syntheticImage(page, 'image/jpeg'), 'base64')
  const metadata = Buffer.from('Exif\0\0private-location-fixture')
  const buffer = Buffer.concat([
    jpeg.subarray(0, 2),
    Buffer.from([0xFF, 0xE1, 0, metadata.length + 2]),
    metadata,
    jpeg.subarray(2),
  ])
  const inputNames = ['private-a.jpg', 'private-b.jpg']
  await page.getByLabel('Attach files', { exact: true }).setInputFiles(inputNames.map(name => ({
    name,
    mimeType: 'image/jpeg',
    buffer,
  })))
  // Fail the second export once. No part of the first should reach the draft.
  await page.evaluate(() => {
    const original = HTMLCanvasElement.prototype.toBlob
    let calls = 0
    HTMLCanvasElement.prototype.toBlob = function (callback, type, quality) {
      if (++calls === 2) {
        HTMLCanvasElement.prototype.toBlob = original
        callback(null)
      }
      else {
        original.call(this, callback, type, quality)
      }
    }
  })
  await page.getByRole('button', { name: 'Compare images' }).click()
  const modal = page.getByRole('dialog', { name: 'Compare draft images' })
  const add = modal.getByRole('button', { name: 'Add comparison to draft' })
  await expect(add).toBeDisabled()
  await expect(modal.getByRole('alert')).toContainText('Could not prepare')
  await modal.getByRole('button', { name: 'Close dialog' }).click()
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await expect(message).toHaveValue('')
  for (const name of inputNames)
    await expect(page.getByRole('button', { name: `Preview ${name}` })).toBeVisible()

  await page.getByRole('button', { name: 'Compare images' }).click()
  await modal.getByLabel('Before comment').fill('Current')
  await modal.getByLabel('After comment').fill('Target')
  await add.click()
  await expect(message).toHaveValue('Before (comparison-1.png) — Current\nAfter (comparison-2.png) — Target')
  expect(uploads).toHaveLength(0)
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect.poll(() => workspace.service.store.chatMessages(chat.id)).toHaveLength(1)
  expect(uploads.map(url => new URL(url).searchParams.get('name')).sort()).toEqual(['comparison-1.png', 'comparison-2.png'])
  for (const url of uploads) {
    const response = await page.request.get(`${url.split('?')[0]}/stream`)
    expect(response.ok()).toBe(true)
    const bytes = await response.body()
    expect(bytes.subarray(1, 4).toString()).toBe('PNG')
    expect(bytes.includes(metadata)).toBe(false)
  }
})

test('comparison shows the exact still PNG sent for an animated import', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await signIn(page, `/chats/${chat.id}`)
  // Remember which file each preview uses without making blob: network requests.
  const files = await page.evaluateHandle(() => {
    const blobs = new Map<string, Blob>()
    const create = URL.createObjectURL
    URL.createObjectURL = (file) => {
      const url = create(file)
      if (file instanceof Blob)
        blobs.set(url, file)
      return url
    }

    return blobs
  })
  const still = Buffer.from(await syntheticImage(page, 'image/png'), 'base64')
  await page.getByLabel('Attach files', { exact: true }).setInputFiles([
    { name: 'animated.gif', mimeType: 'image/gif', buffer: readFileSync('tests/fixtures/artifacts/animated.gif') },
    { name: 'still.png', mimeType: 'image/png', buffer: still },
  ])
  await page.getByRole('button', { name: 'Compare images' }).click()
  const modal = page.getByRole('dialog', { name: 'Compare draft images' })
  await modal.getByLabel('Before comment').fill('Compare this frame')
  const preview = await modal.getByRole('img', { name: 'Before' }).evaluate(async (img, blobs) => {
    const file = blobs.get((img as HTMLImageElement).src)!
    return { type: file.type, bytes: [...new Uint8Array(await file.arrayBuffer())] }
  }, files)
  expect(preview.type).toBe('image/png')
  await modal.getByRole('button', { name: 'Add comparison to draft' }).click()
  const uploaded = page.waitForRequest(request => new URL(request.url()).searchParams.get('name') === 'comparison-1.png')
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect.poll(() => workspace.service.store.chatMessages(chat.id)).toHaveLength(1)
  const response = await page.request.get(`${(await uploaded).url().split('?')[0]}/stream`)
  expect(response.ok()).toBe(true)
  expect(await response.body()).toEqual(Buffer.from(preview.bytes))
})

test('a failed queue resume never offers the accepted image for a second send', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await sendMessageAndWaitForSuccess(workspace, chat.id, 'Previous turn')
  workspace.service.store.updateRun(chat.id, { status: 'cancelled' })
  workspace.service.store.put('chats', { ...workspace.service.store.get('chats', chat.id)!, paused: true })
  await signIn(page, `/chats/${chat.id}`)
  await page.route(`**/chats/${chat.id}/pause`, route => route.fulfill({
    status: 503,
    json: { error: 'Temporary resume failure' },
  }), { times: 1 })

  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  await composer.fill('Check the contrast')
  await page.getByLabel('Attach files', { exact: true }).setInputFiles({
    name: 'contrast.png',
    mimeType: 'image/png',
    buffer: Buffer.from(await syntheticImage(page, 'image/png'), 'base64'),
  })
  const remove = page.getByRole('button', { name: 'Remove contrast.png', exact: true })
  await expect(remove).toBeVisible()
  await page.getByRole('button', { name: 'Send', exact: true }).click()
  await expect(page.getByText('Message accepted. Check the queue and resume it if still paused.')).toBeVisible()
  await expect(composer).toHaveValue('')
  await expect(remove).toHaveCount(0)
  const messages = () => workspace.service.store.chatMessages(chat.id)
  const accepted = messages().find(message => message.text === 'Check the contrast')!
  expect(accepted.attachments).toHaveLength(1)
  await page.getByTestId('conversation-queue').getByRole('button', { name: 'Resume', exact: true }).click()
  await expect.poll(() => workspace.service.chats.detail(chat.id).paused).toBe(false)
  expect(messages().map(message => message.id)).toEqual(expect.arrayContaining([accepted.id]))
  expect(messages()).toHaveLength(2)
})

test('generic and missing file types allow image edits only until an upload attempt', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await signIn(page, `/chats/${chat.id}`)
  await page.route(/\/attachments\/[^/?]+\?name=/, route =>
    route.fulfill({ status: 503, json: { error: 'Unconfirmed image upload' } }))
  const png = await syntheticImage(page, 'image/png')
  const jpeg = await syntheticImage(page, 'image/jpeg')
  await page.getByLabel('Attach files', { exact: true }).evaluate((input: HTMLInputElement, bytes) => {
    const files = new DataTransfer()
    const read = (data: string) => Uint8Array.from(atob(data), c => c.charCodeAt(0))
    files.items.add(new File([read(bytes.png)], 'photo.PNG', { type: 'application/octet-stream' }))
    files.items.add(new File([read(bytes.jpeg)], 'photo.jpg'))
    input.files = files.files
    input.dispatchEvent(new Event('change', { bubbles: true }))
  }, { png, jpeg })
  const annotate = page.getByRole('button', { name: /^Annotate photo\./ })
  const compare = page.getByRole('button', { name: 'Compare images' })
  await expect(annotate).toHaveCount(2)
  await compare.click()
  const modal = page.getByRole('dialog', { name: 'Compare draft images' })
  await expect(modal.getByLabel('Before comment')).toBeEnabled()
  await modal.getByRole('button', { name: 'Close dialog' }).click()
  await page.getByRole('button', { name: 'Queue', exact: true }).click()
  await expect(page.getByText('Unconfirmed image upload', { exact: true }).first()).toBeVisible()
  await expect(annotate).toHaveCount(0)
  await expect(compare).toHaveCount(0)
})

test('redacted images upload only flattened pixels and retry with the same attachment', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  await signIn(page, `/chats/${chat.id}`)
  const uploads: string[] = []
  await page.route(/\/attachments\/[^/?]+\?name=/, (route) => {
    uploads.push(route.request().url())
    if (uploads.length === 1)
      return route.fulfill({ status: 503, json: { error: 'Temporary upload failure' } })
    return route.continue()
  })

  const marker = Buffer.from('original-private-metadata')
  const image = Buffer.from(await syntheticImage(page, 'image/png'), 'base64')
  await page.getByLabel('Attach files', { exact: true }).setInputFiles({
    name: 'original.png',
    mimeType: 'image/png',
    buffer: Buffer.concat([image, marker]),
  })
  await page.getByRole('button', { name: 'Annotate original.png' }).click()
  const editor = page.getByRole('dialog', { name: 'Annotate image' })
  await expect(editor.getByRole('button', { name: 'Replace in draft' })).toBeEnabled()
  await editor.getByRole('button', { name: 'Redact' }).click()
  await page.setViewportSize({ width: 390, height: 844 })
  await editor.getByRole('combobox', { name: 'Zoom' }).selectOption({ label: '2×' })
  const box = (await editor.locator('canvas').boundingBox())!
  await page.mouse.move(box.x + box.width * 0.05, box.y + box.height * 0.34)
  await page.mouse.down()
  await page.mouse.move(box.x + box.width * 0.44, box.y + box.height * 0.53)
  await page.mouse.up()
  await expect(editor.getByRole('button', { name: 'Undo' })).toBeEnabled()
  await page.setViewportSize({ width: 844, height: 390 })
  await editor.getByRole('button', { name: 'Replace in draft' }).click()
  await expect(page.getByRole('button', { name: 'Preview annotated-1.png' })).toBeVisible()
  expect(uploads).toHaveLength(0)
  const queue = page.getByRole('button', { name: 'Queue', exact: true })
  await queue.click()
  await expect(page.getByText('Temporary upload failure', { exact: true })).toBeVisible()
  await queue.click()
  await expect.poll(() => workspace.service.store.chatMessages(chat.id)).toHaveLength(1)
  expect(uploads).toHaveLength(2)
  expect(uploads[0]).toBe(uploads[1])
  expect(uploads[0]).toContain('name=annotated-1.png')
  const response = await page.request.get(`${uploads[0].split('?')[0]}/stream`)
  expect(response.ok()).toBe(true)
  const uploaded = await response.body()
  expect(uploaded.includes(marker)).toBe(false)
  const pixels = await page.evaluate(async (data) => {
    const bytes = Uint8Array.from(atob(data), value => value.charCodeAt(0))
    const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }))
    const canvas = document.createElement('canvas')
    canvas.width = bitmap.width
    canvas.height = bitmap.height
    const context = canvas.getContext('2d')!
    context.drawImage(bitmap, 0, 0)
    return [80, 260].map(x => [...context.getImageData(x, 80, 1, 1).data])
  }, uploaded.toString('base64'))
  expect(pixels).toEqual([[0, 0, 0, 255], [255, 255, 255, 255]])
})

test('Live captures respect control, select a historical element and compare draft images locally', async ({ page, workspace }) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  await signIn(page, `/chats/${chat.id}`)
  await expectChatReady(page)
  const jpeg = await syntheticImage(page, 'image/jpeg')
  const id = '1'.repeat(32)
  let controlled = true
  const actions: Record<string, unknown>[] = []
  await page.route('**/live', (route) => {
    const body = route.request().postDataJSON()
    if (body.action === 'list') {
      return route.fulfill({
        json: {
          sessions: [{
            id,
            title: 'Preview',
            kind: 'browser',
            remaining: 600,
            ready: true,
            controlled,
          }],
        },
      })
    }

    actions.push(body)
    return route.fulfill({
      json: {
        jpeg,
        elements: [{
          x: 0.1,
          y: 0.1,
          width: 0.3,
          height: 0.2,
        }],
      },
    })
  })

  const open = async () => {
    await page.getByRole('button', { name: 'Add images or files' }).click()
    await page.getByRole('menuitem', { name: 'Live capture' }).click()
  }

  await open()
  const capture = page.getByRole('button', { name: 'Capture for draft' })
  await expect(capture).toBeDisabled()
  await expect(page.getByLabel('Browser viewport')).toBeDisabled()
  controlled = false
  await page.getByRole('dialog', { name: 'Live sessions' }).getByRole('button', { name: 'Refresh' }).click()
  await expect(capture).toBeEnabled()
  await capture.click()
  const editor = page.getByRole('dialog', { name: 'Annotate image' })
  const attach = editor.getByRole('button', { name: 'Attach to draft' })
  await expect(attach).toBeEnabled()
  await editor.getByRole('button', { name: 'Element' }).click()
  const bounds = (await editor.locator('canvas').boundingBox())!
  await page.mouse.click(bounds.x + bounds.width * 0.2, bounds.y + bounds.height * 0.2)
  await expect(editor.getByRole('button', { name: 'Undo' })).toBeEnabled()
  await editor.getByLabel('Draft comment').fill('Review the button contrast.')
  await test.info().attach('live-annotation', { body: await editor.screenshot({ animations: 'disabled' }), contentType: 'image/png' })
  await attach.click()
  await expect(page.getByRole('button', { name: 'Preview live-1.png' })).toBeVisible()
  await open()
  await page.getByLabel('Browser viewport').selectOption('tablet')
  await page.getByRole('button', { name: 'Resize and capture' }).click()
  await attach.click()
  await page.getByRole('button', { name: 'Compare images' }).click()
  await page.getByLabel('After comment').fill('Check the new spacing.')
  await page.getByRole('button', { name: 'Add comparison to draft' }).click()
  const message = page.getByRole('textbox', { name: 'Message', exact: true })
  await expect(message).toHaveValue(/Review the button contrast\.[\s\S]+Check the new spacing\./)
  expect(actions).toEqual([
    { chatId: chat.id, id, action: 'frame' },
    {
      chatId: chat.id,
      id,
      action: 'input',
      event: { action: 'viewport', size: 'tablet' },
    },
  ])
  expect(workspace.service.store.chatMessages(chat.id)).toHaveLength(0)
})

test('pasted secrets are replaced before the first draft write and need explicit confirmation to leave', async ({ page, workspace }, testInfo) => {
  const chat = await workspace.api('/api/chats', 'POST', {})
  await workspace.api(`/api/chats/${chat.id}/pause`, 'POST', { paused: true })
  const fixture = 'sk-proj-0123456789abcdefghij'
  const manual = 'unrecognized example'
  await page.addInitScript(({ fixture, manual }) => {
    const save = Storage.prototype.setItem
    Storage.prototype.setItem = function (key, value) {
      if (String(value).includes(fixture) || String(value).includes(manual))
        document.documentElement.dataset.unsafeDraft = 'true'
      return save.call(this, key, value)
    }
  }, { fixture, manual })
  await signIn(page, `/chats/${chat.id}`)
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  // Wait for the paused chat, including the switch from its provisional draft.
  const queue = page.getByRole('button', { name: 'Queue', exact: true })
  await expect(queue).toBeVisible()
  const paste = (text: string) => composer.evaluate((field, text) => {
    const clipboardData = new DataTransfer()
    clipboardData.setData('text/plain', text)
    const event = new Event('paste', { bubbles: true, cancelable: true })
    Object.defineProperty(event, 'clipboardData', { value: clipboardData })
    return !field.dispatchEvent(event)
  }, text)
  await composer.fill('Link https://example.com')
  expect(await paste(`${fixture}\nmiddle ${fixture}`)).toBe(true)
  expect(await paste(` then ${fixture} end`)).toBe(true)
  const safe = 'Link https://example.com⟦hidden 1⟧\nmiddle ⟦hidden 2⟧ then ⟦hidden 3⟧ end'
  await expect(composer).toHaveValue(safe)
  await expect(page.getByRole('checkbox', { name: /Not a secret/ })).toHaveCount(3)
  await page.getByRole('checkbox', { name: /hidden 2/ }).check()
  await page.locator('.chat-composer').screenshot({ path: testInfo.outputPath('private-paste.png') })
  await expect(page.locator('html')).not.toHaveAttribute('data-unsafe-draft', 'true')
  page.once('dialog', dialog => dialog.dismiss())
  await queue.click()
  await expect(composer).toHaveValue(safe)
  await expect(page.getByRole('checkbox', { name: /hidden 2/ })).not.toBeChecked()
  expect(workspace.service.store.chatMessages(chat.id)).toHaveLength(0)
  await page.reload()
  await expect(queue).toBeVisible()
  await expect(composer).toHaveValue(safe)
  await expect(page.getByRole('checkbox', { name: /Not a secret/ })).toHaveCount(0)
  await composer.focus()
  await page.getByRole('button', { name: 'Add images or files', exact: true }).click()
  await page.getByRole('menuitem', { name: 'Hide next paste' }).click()
  await composer.evaluate((field: HTMLTextAreaElement) => field.setSelectionRange(field.value.length, field.value.length))
  expect(await paste(manual)).toBe(true)
  await expect(composer).toHaveValue(`${safe}⟦hidden 4⟧`)
  await expect(page.getByRole('checkbox', { name: /hidden 4/ })).toHaveCount(1)
  await expect(page.locator('html')).not.toHaveAttribute('data-unsafe-draft', 'true')
  await page.getByRole('button', { name: 'Remove ⟦hidden 2⟧' }).click()
  const redacted = `${safe.replace('⟦hidden 2⟧', '')}⟦hidden 4⟧`
  await expect(composer).toHaveValue(redacted)
  await queue.click()
  await expect.poll(() => workspace.service.store.chatMessages(chat.id)).toHaveLength(1)
  expect((await workspace.api(`/api/chats/${chat.id}`)).messages[0].text).toBe(redacted)

  await expect(composer).toHaveValue('')
  await composer.fill('password="" then follow-up')
  await composer.evaluate((field: HTMLTextAreaElement) => field.setSelectionRange(10, 10))
  expect(await paste(fixture)).toBe(true)
  expect(await paste(fixture)).toBe(true)
  await expect(composer).toHaveValue(/^⟦hidden \d+⟧⟦hidden \d+⟧ then follow-up$/)
  await expect(page.locator('html')).not.toHaveAttribute('data-unsafe-draft', 'true')
})
