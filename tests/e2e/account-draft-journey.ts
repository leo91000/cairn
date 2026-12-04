import type { Page, Route } from '@playwright/test'
import { MAIN_AGENT_ID } from '../../packages/contracts/constants'
import { expect, useRelayForHttpMocks } from './fixtures'
import { sidebar } from './navigation'

export async function fillSessionStorage(page: Page) {
  await page.evaluate(() => {
    let length = 0
    for (let step = 1024 * 1024; step >= 1; step /= 2) {
      while (true) {
        try {
          sessionStorage.setItem('test-quota-padding', 'x'.repeat(length + step))
          length += step
        }
        catch (error) {
          if (!(error instanceof DOMException) || error.name !== 'QuotaExceededError')
            throw error
          break
        }
      }
    }
  })
}

export async function expectNewerProvisionalDraftSurvives(page: Page, workspaceUrl: string, agentName: string) {
  await useRelayForHttpMocks(page)
  await page.goto(workspaceUrl)
  const permissions = '**/api/usable-agents'
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const plan = page.getByRole('button', { name: 'Plan first', exact: true })
  const agent = page.getByRole('radio', { name: agentName, exact: true })
  await expect(agent).toBeChecked()
  await expect(plan).toHaveAttribute('aria-pressed', 'false')

  for (const returnFromAccount of [false, true]) {
    if (returnFromAccount)
      await plan.click()
    await composer.fill('Older ordinary draft for the authorized agent')
    await expect(plan).toHaveAttribute('aria-pressed', 'false')

    const hold = Promise.withResolvers<void>()
    const delay = async (route: Route) => {
      await hold.promise
      await route.continue()
    }

    await page.route(permissions, delay)
    const requested = page.waitForRequest(permissions)
    const text = returnFromAccount ? 'New Plan draft before opening Account settings' : 'New Plan draft while access loads'
    try {
      await page.reload()
      await requested
      await expect(agent).toHaveCount(0)
      await expect(plan).toBeEnabled()
      await composer.fill(text)
      await plan.click()

      if (returnFromAccount) {
        await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
        await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
        await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
        const response = page.waitForResponse(permissions)
        hold.resolve()
        await (await response).finished()
        await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
      }
      else {
        hold.resolve()
      }

      await expect(page).toHaveURL(workspaceUrl)
      await expect(agent).toBeChecked()
      await expect(composer).toHaveValue(text)
      await expect(plan).toHaveAttribute('aria-pressed', 'true')
    }
    finally {
      hold.resolve()
      await page.unroute(permissions, delay)
    }

    await page.reload()
    await expect(agent).toBeChecked()
    await expect(composer).toHaveValue(text)
    await expect(plan).toHaveAttribute('aria-pressed', 'true')
  }
}

export async function expectProvisionalDraftSurvivesAccount(page: Page, workspaceUrl: string, installationId: string, agentName: string, quotaFull: boolean) {
  await useRelayForHttpMocks(page)
  const permissions = '**/api/usable-agents'
  const hold = Promise.withResolvers<void>()
  const delayPermissions = async (route: Route) => {
    await hold.promise
    await route.continue()
  }

  await page.route(permissions, delayPermissions)
  const requested = page.waitForRequest(permissions)

  const text = 'Plan a rehearsal before agent access loads'
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const plan = page.getByRole('button', { name: 'Plan first', exact: true })
  const agent = page.getByRole('radio', { name: agentName, exact: true })
  try {
    await page.goto(workspaceUrl)
    await requested
    await expect(plan).toBeEnabled()
    await expect(agent).toHaveCount(0)
    if (quotaFull)
      await fillSessionStorage(page)
    await composer.fill(text)
    await plan.click()
    await expect(plan).toHaveAttribute('aria-pressed', 'true')
    expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(!quotaFull)

    await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
    await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()

    if (new URL(page.url()).origin === new URL(workspaceUrl).origin) {
      // The path-based Account page shares the workspace document. Let access resolve here.
      const response = page.waitForResponse(permissions, { timeout: 7000 })
      hold.resolve()
      await (await response).finished()
      await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
    }
    else {
      // The subdomain return mounts a new workspace document with access still pending.
      const returning = page.waitForRequest(permissions, { timeout: 7000 })
      await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
      await returning
      await expect(agent).toHaveCount(0)
      await expect(composer).toHaveValue(text)
      await expect(plan).toHaveAttribute('aria-pressed', 'true')
      hold.resolve()
    }

    await expect(page).toHaveURL(workspaceUrl)
    await expect(agent).toBeChecked()
    await expect(composer).toHaveValue(text)
    await expect(plan).toHaveAttribute('aria-pressed', 'true')
  }
  finally {
    hold.resolve()
    await page.unroute(permissions, delayPermissions)
  }

  await page.reload()
  await expect(agent).toBeChecked()
  await expect(composer).toHaveValue(text)
  await expect(plan).toHaveAttribute('aria-pressed', 'true')

  const provisional = `cairn-chat-draft:${installationId}:new:${MAIN_AGENT_ID}:`
  const provisionalCleared = await page.evaluate((key) => {
    const backups = Object.keys(localStorage).filter(key => key.startsWith('cairn-account-drafts:'))
    return sessionStorage.getItem(key) === null && sessionStorage.getItem(`${key}:plan`) === null
      && backups.every(backup => JSON.parse(localStorage.getItem(backup)!).entries.every(([entry]: [string]) => entry !== key))
  }, provisional)
  expect(provisionalCleared).toBe(true)
}
