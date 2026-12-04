import type { Page, Route } from '@playwright/test'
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

export async function expectProvisionalDraftSurvivesAccount(page: Page, workspaceUrl: string, agentName: string, quotaFull: boolean) {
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

    hold.resolve()
    await expect(agent).toBeChecked()
    await expect(composer).toHaveValue(text)
    await expect(plan).toHaveAttribute('aria-pressed', 'true')
  }
  finally {
    hold.resolve()
    await page.unroute(permissions, delayPermissions)
  }

  await sidebar(page).getByRole('button', { name: /^Account:/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Profile', exact: true })).toBeVisible()
  await page.getByRole('link', { name: 'Back to Cairn', exact: true }).click()
  await expect(page).toHaveURL(workspaceUrl)
  for (const reload of [false, true]) {
    if (reload)
      await page.reload()
    await expect(agent).toBeChecked()
    await expect(composer).toHaveValue(text)
    await expect(plan).toHaveAttribute('aria-pressed', 'true')
  }
}
