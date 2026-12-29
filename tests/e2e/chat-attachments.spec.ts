import { Buffer } from 'node:buffer'
import { readFileSync } from 'node:fs'
import {
  expect,
  expectChatReady,
  expectSingleScroll,
  initializeRepository,
  signIn,
  test,
  useRelayForHttpMocks,
} from './fixtures'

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
  await expectChatReady(page)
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
  await expectChatReady(page)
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
  await expect(attachMenu.getByRole('menuitem')).toHaveText(['Photos', 'Camera', 'Files', 'Hide next paste'])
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
  // Acknowledgement replaces the optimistic row. Measure the settled image, since a
  // detached image can remain complete while its bounding rectangle is 0 × 0.
  await expect(singleMessage.getByRole('status')).toHaveCount(0)
  // Scrolling into view can resume following. Let the reply finish before revealing
  // the thumbnail so the growing reply cannot scroll it out of view.
  await expectChatReady(page)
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
