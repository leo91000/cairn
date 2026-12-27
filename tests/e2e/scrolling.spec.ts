import {
  signIn as authenticateWorkspace,
  expect,
  expectSingleScroll,
  test,
  workspacePath,
} from './fixtures'

test('keeps activity scrolling inside the workspace', async ({ page, workspace }, testInfo) => {
  // This journey covers multiple viewports and screenshots; individual assertions retain their deadlines.
  test.setTimeout(90000)
  await page.setViewportSize({ width: 1440, height: 900 })
  // Seed durable history so the real SSE endpoint supplies the layout fixture.
  for (const chat of workspace.service.store.list('chats')) {
    if (!workspace.service.chats.detail(chat.id).execution)
      continue
    const events = Array.from({ length: 100 }, (_, index) => {
      const text = `Review step ${index + 1}: the checks passed and the next change is ready to inspect.`
      return { type: 'item.completed', text, payload: { item: { id: `layout-${index}`, type: 'agent_message', text } } }
    })
    workspace.service.store.seedEvents(chat.id, events)
  }

  await authenticateWorkspace(page, '/rules')
  await expect(page.getByRole('heading', { name: 'Rules', exact: true })).toBeVisible()
  const chats = await page.request.get(`/api/installations/${workspace.installationId}/api/chats`).then(response => response.json())
  const target = chats.find((chat: { status: string }) => chat.status === 'succeeded') ?? chats[0]
  for (const theme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: theme })
    for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }, { width: 390, height: 664 }, { width: 320, height: 568 }, { width: 844, height: 390 }]) {
      await page.setViewportSize(viewport)
      // Schedule creation stays inside the viewport.
      await page.goto(workspacePath('/rules'))
      await page.getByRole('button', { name: 'Schedule an agent' }).click()
      const dialog = page.getByRole('dialog', { name: 'Schedule an agent' })
      await expect(dialog).toBeVisible()
      await dialog.getByRole('button', { name: 'Create schedule' }).scrollIntoViewIfNeeded()
      await expect(dialog.getByRole('button', { name: 'Create schedule' })).toBeInViewport()
      await page.keyboard.press('Escape')
      await expectSingleScroll(page)
      // A conversation owns the scrolling below its header.
      await page.goto(workspacePath(`/chats/${target.id}`))
      await expect(page.locator('.activity-message').first()).toBeAttached()
      const scroller = page.getByRole('region', { name: 'Activity output' })
      await scroller.evaluate(element => element.scrollTop = 0)
      await expectSingleScroll(page)
      const box = await scroller.boundingBox()
      expect(box!.height).toBeGreaterThan(65)
      const geometry = await scroller.evaluate((element) => {
        const chain = []
        for (let parent: Element | null = element; parent; parent = parent.parentElement) {
          const style = getComputedStyle(parent)
          chain.push({
            name: parent.className,
            height: parent.clientHeight,
            min: style.minHeight,
            flex: style.flex,
            display: style.display,
          })
        }

        return chain
      })
      expect(box!.y + box!.height, JSON.stringify({ geometry })).toBeLessThanOrEqual(viewport.height)
      await scroller.evaluate(element => element.scrollTop = 0)
      await scroller.focus()
      await page.keyboard.press('PageDown')
      await expect.poll(() => scroller.evaluate(element => element.scrollTop)).toBeGreaterThan(0)
      await expectSingleScroll(page)
      // In landscape the skill menu and expanded plan can reach the header.
      const dockOrder = await page.locator('.chat-dock').evaluate(dock => Number(getComputedStyle(dock).zIndex))
      const backdrop = await page.locator('.reading-chat').evaluate((chat) => {
        const layers = ['::before', '::after'].map(pseudo => getComputedStyle(chat, pseudo))
        return layers.filter(layer => layer.backdropFilter.includes('blur(')).map(layer => ({
          mask: layer.maskImage,
          order: Number(layer.zIndex),
          pointerEvents: layer.pointerEvents,
          height: Number.parseFloat(layer.height),
        }))
      })
      expect(backdrop.length).toBeGreaterThan(0)
      for (const layer of backdrop) {
        expect(layer.order).toBeLessThan(dockOrder)
        expect(layer.mask).toContain('linear-gradient')
        expect(layer.pointerEvents).toBe('none')
        expect(layer.height).toBeGreaterThan(0)
        expect(layer.height).toBeLessThan(box!.height)
      }

      await scroller.evaluate((element) => {
        element.scrollTop = 0
        if (element instanceof HTMLElement)
          element.blur()
      })
      await page.screenshot({ path: testInfo.outputPath(`${theme}-${viewport.width}x${viewport.height}-chat.png`), animations: 'disabled' })
    }
  }
})
