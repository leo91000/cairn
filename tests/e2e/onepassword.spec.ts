import {
  signIn as authenticateWorkspace,
  expect,
  expectSingleScroll,
  openAgentSection,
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
  await page.goto(workspacePath('/connections'))
  await authenticateWorkspace(page)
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

  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  const review = page.getByRole('dialog', { name: 'Review before saving' })
  await expect(review).toContainText('1Password · Production secrets')
  await expect(review).toContainText('No access → Full access')
  await review.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(review).toHaveCount(0)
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
  await page.getByRole('region', { name: 'Unsaved changes' }).getByRole('button', { name: 'Save', exact: true }).click()
  const grantReviewDialog = page.getByRole('dialog', { name: 'Review before saving' })
  await expect(grantReviewDialog).toContainText('1Password · Production secrets')
  await expect(grantReviewDialog).toContainText('Full access → No access')
  await grantReviewDialog.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(grantReviewDialog).toHaveCount(0)
  expect((await accounts())[0].agentIds).toEqual([])
  await page.goto(workspacePath('/plugins/onepassword'))
  await expect(account.getByText('No agent can use it yet.')).toBeVisible()

  await account.getByRole('button', { name: 'Delete Production secrets', exact: true }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete service account', exact: true }).click()
  await expect(page.getByRole('region', { name: 'Set up your first service account' })).toBeVisible()
})
