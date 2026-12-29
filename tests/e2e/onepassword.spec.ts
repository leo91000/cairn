import { test as browserTest } from '@playwright/test'
import {
  expect,
  expectSingleScroll,
  openAgentSection,
  signIn,
  test,
  useRelayForHttpMocks,
  workspacePath,
} from './fixtures'
import { expectHelp } from './help'

const MAIN_AGENT_ID = '00000000-0000-4000-8000-000000000001'

test('1Password service accounts are plugin instances with private tokens, granted from the agent page', async ({ page, workspace }, testInfo) => {
  test.setTimeout(90000)
  // The instance save is observed below, so requests must go through HTTP.
  await useRelayForHttpMocks(page)
  await signIn(page, '/connections')
  // 1Password and GitHub live with the plugins only: Connections offers neither before it is set up.
  await expect(page.getByRole('heading', { name: 'Accounts', exact: true })).toBeVisible()
  // The page says there is no tool only once it read them all.
  await expect(page.getByText('No tool yet.')).toBeVisible()
  await expect(page.getByText('1Password')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'GitHub' })).toHaveCount(0)
  await page.goto(workspacePath('/plugins'))
  await page.getByRole('link', { name: '1Password · Set up' }).click()
  await expect(page).toHaveURL(workspacePath('/plugins/onepassword'))
  await expect(page.getByRole('heading', { name: '1Password', exact: true })).toBeVisible()
  // The package declares what agents get; Cairn renders it.
  const usage = page.getByRole('complementary', { name: 'How agents use it' })
  await expect(usage.getByText('cairn plugin onepassword read --account <account> <reference>')).toBeVisible()
  await expect(usage.getByText('op', { exact: true })).toBeVisible()
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 844 })
    await expectSingleScroll(page)
    await page.screenshot({ path: testInfo.outputPath(`onepassword-plugin-${width}.png`), fullPage: true, animations: 'disabled' })
  }

  await expect(page.getByRole('region', { name: 'Set up your first service account' })).toContainText('read access to the vaults agents may use')
  await page.getByRole('button', { name: 'Add service account' }).click()
  let dialog = page.getByRole('dialog', { name: 'New service account' })
  await expect(dialog.getByRole('link', { name: /Open the guide/ })).toHaveAttribute('href', /developer\.1password\.com/)
  const token = dialog.getByLabel('Service account token', { exact: true })
  await expect(token).toHaveAttribute('type', 'password')
  await token.fill('ops_browser_fixture')
  await dialog.getByRole('button', { name: 'Continue' }).click()
  // Writing is a separate, high-risk permission that stays off unless the owner turns it on.
  await expect(dialog.getByRole('heading', { name: 'Permissions' })).toBeVisible()
  await expect(dialog.getByRole('checkbox', { name: /^Create items and edit fields/ })).not.toBeChecked()
  await dialog.getByRole('button', { name: 'Continue' }).click()
  // A new account may be granted on its last step; nothing is granted unless ticked.
  await expect(dialog.getByRole('heading', { name: 'Agents' })).toBeVisible()
  await expect(dialog.getByRole('checkbox', { name: 'Main agent', exact: true })).not.toBeChecked()
  await dialog.getByLabel('Name', { exact: true }).fill('Production secrets')
  for (const width of [1440, 390, 320]) {
    await page.setViewportSize({ width, height: 844 })
    await expectSingleScroll(page)
    await dialog.screenshot({ path: testInfo.outputPath(`onepassword-editor-${width}.png`) })
  }

  await dialog.getByRole('button', { name: 'Save service account' }).click()
  await expect(dialog).toHaveCount(0)
  const accounts = async () => (await workspace.api('/api/plugins')).connections.filter((item: { pluginId: string }) => item.pluginId === 'onepassword')
  let saved = await accounts()
  expect(saved).toHaveLength(1)
  expect(JSON.stringify(await workspace.api('/api/plugins'))).not.toContain('ops_browser_fixture')
  expect(saved[0].agentIds).toEqual([])
  expect(saved[0].secretKeys).toEqual(['token'])

  // Even the main agent gets an account only when granted on its page, after a review.
  await page.goto(workspacePath(`/agents/${MAIN_AGENT_ID}`))
  await openAgentSection(page, 'Secrets & plugins')
  const accounts1Password = page.getByRole('region', { name: '1Password · service accounts' })
  await expect(accounts1Password.getByText('With access, the agent reads the secrets of the account, and writes them where the account allows it. No access by default, including Main. Secrets already read cannot be recalled.', { exact: true })).toBeVisible()
  await expectHelp(accounts1Password, '1Password · service accounts', 'No access by default, including Main')

  // The keyboard reads the end of an explanation longer than the window.
  await page.setViewportSize({ width: 390, height: 280 })
  const about = accounts1Password.getByRole('button', { name: 'About 1Password · service accounts', exact: true })
  const explanation = about.locator('xpath=following-sibling::*')
  await about.focus()
  await page.keyboard.press('Enter')
  await expect(explanation).toBeVisible()
  expect(await explanation.evaluate(element => element.scrollHeight > element.clientHeight)).toBe(true)
  await page.keyboard.press('Tab')
  await expect(explanation).toBeFocused()
  await page.keyboard.press('End')
  await expect.poll(() => explanation.evaluate(element => element.scrollHeight - element.clientHeight - element.scrollTop)).toBeLessThan(2)
  // Closing it returns to its button; leaving it closes it.
  await page.keyboard.press('Escape')
  await expect(explanation).toBeHidden()
  await expect(about).toBeFocused()
  await page.keyboard.press('Enter')
  await page.keyboard.press('Tab')
  await expect(explanation).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(explanation).toBeHidden()
  await page.setViewportSize({ width: 1440, height: 844 })

  await expect(accounts1Password.getByText('Not granted', { exact: true })).toBeVisible()
  await accounts1Password.getByRole('switch', { name: 'Access to 1Password Production secrets' }).check()
  for (const width of [1440, 390, 320]) {
    await page.setViewportSize({ width, height: 844 })
    await expectSingleScroll(page)
    await page.screenshot({ path: testInfo.outputPath(`onepassword-agent-${width}.png`), fullPage: true, animations: 'disabled' })
  }

  await page.setViewportSize({ width: 1440, height: 844 })

  async function saveGrant(transition: string) {
    await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
    const review = page.getByRole('dialog', { name: 'Review before saving' })
    await expect(review).toContainText('1Password · Production secrets')
    await expect(review).toContainText(transition)
    await review.getByRole('button', { name: 'Save', exact: true }).click()
    await expect(review).toHaveCount(0)
  }

  await saveGrant('No access → Full access')
  saved = await accounts()
  expect(saved[0].agentIds).toEqual([MAIN_AGENT_ID])
  expect((await workspace.api('/api/agents')).find((agent: { id: string }) => agent.id === MAIN_AGENT_ID).plugins).toEqual([saved[0].id])

  await workspace.restart()
  await page.goto(workspacePath('/plugins/onepassword'))
  const account = page.getByRole('article', { name: 'Production secrets' })
  await expect(account.getByText('Saved', { exact: true })).toBeVisible()
  await expect(account.getByText('Authorized agents: Main agent')).toBeVisible()
  await expect(account.getByRole('link', { name: 'Manage on agent pages ›' })).toBeVisible()
  await expect(account.getByRole('button', { name: 'Show vaults' })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('onepassword-instance.png'), fullPage: true, animations: 'disabled' })

  await account.getByRole('button', { name: 'Edit Production secrets', exact: true }).click()
  dialog = page.getByRole('dialog', { name: 'Edit Production secrets' })
  await expect(dialog.getByLabel('Service account token', { exact: true })).toHaveValue('')
  // Once it exists, its agents are listed read-only: grants change on agent pages.
  await dialog.getByRole('button', { name: 'Step 3: Agents', exact: true }).click()
  await expect(dialog.getByRole('region', { name: 'Agents' })).toContainText('Authorized agents: Main agent')
  await expect(dialog.getByRole('link', { name: 'Manage on agent pages ›' })).toBeVisible()
  await expect(dialog.getByRole('checkbox', { name: 'Main agent', exact: true })).toHaveCount(0)
  const editing = page.waitForRequest(request => request.url().endsWith('/plugins/manage') && request.postDataJSON()?.kind === 'save' && request.postDataJSON()?.pluginId === 'onepassword')
  await dialog.getByRole('checkbox', { name: 'Active', exact: true }).uncheck()
  await dialog.getByRole('button', { name: 'Save service account' }).click()
  expect((await editing).postDataJSON().data).not.toHaveProperty('agentIds')
  await expect(account.getByRole('status').filter({ hasText: 'Paused' })).toBeVisible()
  saved = await accounts()
  // Saving the instance keeps the grants made on agent pages.
  expect(saved[0].agentIds).toEqual([MAIN_AGENT_ID])
  expect(saved[0].enabled).toBe(false)
  // The saved token survived an edit that left it blank.
  expect(saved[0].secretKeys).toEqual(['token'])

  // The agent keeps the grant while the account is disabled; fully revoking it needs review.
  await page.goto(workspacePath(`/agents/${MAIN_AGENT_ID}?section=plugins`))
  await expect(accounts1Password.getByText('Account disabled', { exact: true })).toBeVisible()
  await page.getByRole('link', { name: 'Back to access', exact: true }).click()
  await expect(page.getByRole('status').filter({ hasText: '1 thing to check' })).toContainText('1Password “Production secrets” is disabled')
  await openAgentSection(page, 'Secrets & plugins')
  await accounts1Password.getByRole('switch', { name: 'Access to 1Password Production secrets' }).uncheck()
  await saveGrant('Full access → No access')
  expect((await accounts())[0].agentIds).toEqual([])
  await page.goto(workspacePath('/plugins/onepassword'))
  await expect(account.getByText('No agent can use it yet.')).toBeVisible()

  await account.getByRole('button', { name: 'Delete Production secrets', exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete service account', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Set up your first service account' })).toBeVisible()
})

test('private browser fills require a checked reference, consent and one matching target', async ({ page, workspace }, testInfo) => {
  await useRelayForHttpMocks(page)
  const chat = await workspace.api('/api/chats', 'POST', {})
  const request = {
    requestId: '00000000-0000-4000-8000-000000000042',
    status: 'pending',
    origin: 'https://signin.example.test',
    selector: '#password',
    expiresAt: Date.now() + 600000,
  }
  const other = {
    ...request,
    requestId: '00000000-0000-4000-8000-000000000046',
    selector: '#username',
    status: 'approved',
  }
  const requests = [other, request]
  const accountId = '00000000-0000-4000-8000-000000000043'
  const reference = 'op://demo/site/password'
  const profile = {
    profileId: '00000000-0000-4000-8000-000000000044',
    revision: 'v1',
    name: 'Sample site',
    accountId,
    reference,
    dependencies: [
      { chatId: chat.id, requestId: request.requestId },
      { chatId: '00000000-0000-4000-8000-000000000045', requestId: request.requestId },
    ],
  }
  const decisions: unknown[] = []
  let browsing = true
  const verification = 'fixture-verification'
  let validated = false
  let saved = false
  let lists = 0
  await page.route('**/secret-requests', (route) => {
    const body = route.request().postDataJSON()
    // This chat is idle. A transient first failure must not hide the card.
    if (body.action === 'list' && ++lists === 1)
      return route.fulfill({ status: 503, json: {} })
    if (body.action !== 'list') {
      decisions.push(body)
      const target = requests.find(item => item.requestId === body.requestId)!
      target.status = body.action === 'approve' ? 'approved' : 'revoked'
    }

    return route.fulfill({ json: { agentId: MAIN_AGENT_ID, requests } })
  })
  await page.route('**/secret-references', (route) => {
    const body = route.request().postDataJSON()
    const { action } = body
    if (action === 'list')
      return route.fulfill({ json: { accounts: [{ id: accountId, name: 'Test account' }], profiles: saved ? [profile] : [] } })
    if (action === 'browse') {
      if (!browsing)
        return route.fulfill({ status: 403, json: { error: 'Metadata disabled' } })
      const items = body.item
        ? [{ id: 'password', name: 'Password', reference }, { id: 'username', name: 'Login', reference: 'op://demo/site/username' }]
        : body.vault ? [{ id: 'site', name: 'Site' }] : [{ id: 'demo', name: 'Demo' }]
      return route.fulfill({ json: { items } })
    }

    if (action === 'validate') {
      validated = body.accountId === accountId && body.reference === reference
      return route.fulfill({ json: { valid: validated, verification } })
    }

    if (action === 'save')
      saved = validated && body.verification === verification && body.accountId === accountId && body.reference === reference && body.name === profile.name
    return route.fulfill({ json: {} })
  })
  await signIn(page, `/agents/${MAIN_AGENT_ID}`)
  await openAgentSection(page, 'Secrets & plugins')
  await page.getByRole('button', { name: 'Manage references' }).click()
  const settings = page.getByRole('dialog', { name: 'Private browser fills' })
  await settings.getByRole('button', { name: 'New reference' }).click()
  await settings.getByRole('textbox', { name: 'Reference name' }).fill(profile.name)
  await settings.getByRole('combobox', { name: '1Password account' }).selectOption(accountId)
  await settings.getByRole('combobox', { name: 'Vault' }).selectOption('demo')
  await settings.getByRole('combobox', { name: 'Item' }).selectOption('site')
  const field = settings.getByRole('combobox', { name: 'Field' })
  await field.selectOption(reference)
  const save = settings.getByRole('button', { name: 'Save reference' })
  await expect(save).toBeDisabled()
  await settings.getByRole('button', { name: 'Verify reference' }).click()
  await expect(save).toBeEnabled()
  await field.selectOption('op://demo/site/username')
  await expect(save).toBeDisabled()
  await field.selectOption(reference)
  await settings.getByRole('button', { name: 'Verify reference' }).click()
  await save.click()
  await settings.getByRole('button', { name: 'Duplicate' }).click()
  await expect(settings.getByRole('combobox', { name: '1Password account' })).toHaveValue('')
  await expect(save).toBeDisabled()
  await settings.getByRole('button', { name: 'Cancel' }).click()
  await settings.getByRole('button', { name: 'Remove' }).click()
  for (const { chatId, requestId } of profile.dependencies)
    await expect(settings.getByRole('listitem').filter({ hasText: chatId })).toContainText(requestId)
  await settings.getByRole('button', { name: 'Close dialog' }).click()

  validated = false
  browsing = false
  await page.goto(workspacePath(`/chats/${chat.id}`))
  const cards = page.getByRole('region', { name: 'Private requests' })
  const password = cards.getByRole('article').filter({ hasText: request.selector })
  const username = cards.getByRole('article').filter({ hasText: other.selector })
  await expect(password).toContainText(request.origin, { timeout: 20000 })
  expect(lists).toBeGreaterThan(1)
  await expect(username).toContainText(request.origin)
  await password.getByRole('button', { name: 'Review fill' }).click()
  const consent = page.getByRole('dialog', { name: 'Private 1Password request' })
  await expect(consent).toContainText(request.origin)
  await expect(consent).toContainText(request.selector)
  const approve = consent.getByRole('button', { name: 'Approve one fill' })
  await consent.getByRole('combobox', { name: '1Password account' }).selectOption(accountId)
  await expect(consent.getByText(/Browsing unavailable/)).toBeVisible()
  const manual = consent.getByRole('textbox', { name: /1Password field reference/ })
  await manual.fill('ghp_0123456789abcdefghij')
  await expect(manual).toHaveValue('⟦hidden⟧')
  await expect(consent.getByRole('button', { name: 'Verify reference' })).toBeDisabled()
  await manual.fill(reference)
  await consent.getByRole('button', { name: 'Verify reference' }).click()
  await expect(approve).toBeEnabled()
  await manual.fill('op://demo/site/username')
  await expect(approve).toBeDisabled()
  await consent.getByRole('combobox', { name: 'Saved reference' }).selectOption(profile.profileId)
  await expect(approve).toBeDisabled()
  await consent.getByRole('button', { name: 'Verify reference' }).click()
  await expect(approve).toBeEnabled()
  expect(validated).toBe(true)
  expect(decisions).toEqual([])
  await consent.screenshot({ path: testInfo.outputPath('private-fill.png') })
  await approve.click()
  await expect(cards.getByRole('button', { name: 'Revoke fill' })).toHaveCount(2)
  await password.getByRole('button', { name: 'Revoke fill' }).click()
  await expect(password).toHaveCount(0)
  await username.getByRole('button', { name: 'Revoke fill' }).click()
  await expect(cards).toHaveCount(0)
  expect(decisions).toEqual([
    {
      chatId: chat.id,
      action: 'approve',
      requestId: request.requestId,
      profileId: profile.profileId,
      revision: profile.revision,
      verification,
    },
    { chatId: chat.id, action: 'revoke', requestId: request.requestId },
    { chatId: chat.id, action: 'revoke', requestId: other.requestId },
  ])
  expect(workspace.service.store.chatMessages(chat.id)).toHaveLength(0)
})

// Exercise the browser bridge against real DOM nodes, with no persistent profile,
// service account or outbound navigation.
for (const scenario of ['success', 'duplicate', 'duplicate during read', 'replacement', 'shadow relocation', 'navigation', 'read-only input', 'repurposed input', 'disabled at start']) {
  browserTest(`private fill checks the original input in the browser: ${scenario}`, async ({ page }) => {
    const moduleUrl = new URL('../../deploy/browser/lib/session.mjs', import.meta.url)
    const { BrowserSession } = await import(moduleUrl.href)
    const origin = 'https://example.test'
    const selector = '#password'
    const requestId = 'c61fdf57-0b46-48df-a86a-07022ce2fe79'
    const synthetic = 'synthetic-only-example'
    const reads: unknown[] = []
    const input = '<input id="password" type="password">'
    await page.route('https://example.test/**', route => route.fulfill({
      contentType: 'text/html',
      body: scenario === 'duplicate' ? input + input : input,
    }))
    await page.goto(`${origin}/login`)
    if (scenario === 'disabled at start')
      await page.locator(selector).evaluate(el => el.setAttribute('disabled', ''))
    await page.locator(selector).first().evaluate((el) => {
      el.addEventListener('input', () => el.setAttribute('data-input', 'received'))
    })
    const session = new BrowserSession({
      syncEnabled: false,
      readApproved: async (target: unknown) => {
        reads.push(target)
        if (scenario === 'navigation')
          await page.goto(`${origin}/another-form`)
        if (scenario === 'replacement')
          await page.locator(selector).evaluate(el => el.replaceWith(el.cloneNode(true)))
        if (scenario === 'shadow relocation') {
          await page.locator(selector).evaluate((el) => {
            const host = document.createElement('div')
            el.after(host, el.cloneNode(true))
            host.attachShadow({ mode: 'open' }).append(el)
          })
        }

        if (scenario === 'duplicate during read')
          await page.locator(selector).evaluate(el => el.after(el.cloneNode(true)))
        if (scenario === 'repurposed input') {
          await page.locator(selector).evaluate((el) => {
            el.setAttribute('disabled', '')
            setTimeout(() => {
              el.id = 'unrelated'
              el.removeAttribute('disabled')
            }, 200)
          })
        }

        if (scenario === 'read-only input')
          await page.locator(selector).evaluate(el => el.setAttribute('readonly', ''))
        return synthetic
      },
    })
    session.context = page.context()
    session.activePage = page
    const action = session.fill({ selector, secret: { requestId }, timeoutMs: 2000 })
    if (scenario === 'success') {
      const result = await action
      expect(result).toEqual({ ok: true, filledFromSecret: true })
      const field = page.locator(selector)
      await expect(field).toHaveAttribute('data-cairn-secret', '1')
      await expect(field).toHaveAttribute('data-input', 'received')
      expect(await field.evaluate((el: HTMLInputElement, text: string) => el.value === text, synthetic)).toBe(true)
      expect(JSON.stringify(await session.snapshot()).includes(synthetic)).toBe(false)
    }
    else {
      const error = await action.catch((cause: Error) => cause.message)
      expect(typeof error).toBe('string')
      expect(error.includes(synthetic)).toBe(false)
      expect(error).toMatch(/unique|target changed|Private fill failed/)
      if (scenario === 'repurposed input')
        await expect(page.locator('#unrelated')).toBeEnabled()
      expect(await page.locator('input').evaluateAll((fields: HTMLInputElement[]) => fields.every(field => field.value === ''))).toBe(true)
    }

    expect(reads).toEqual(scenario === 'duplicate' || scenario === 'disabled at start'
      ? []
      : [{
          requestId,
          leaseId: null,
          pageOrigin: origin,
          selector,
        }])
    await expect(page.locator('[data-cairn-target]')).toHaveCount(0)
  })
}
