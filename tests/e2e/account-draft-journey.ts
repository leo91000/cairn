import type { Page, Request, Route } from '@playwright/test'
import { MAIN_AGENT_ID } from '../../packages/contracts/constants'
import { expect, useRelayForHttpMocks } from './fixtures'
import { sidebar } from './navigation'

export async function fillSessionStorage(page: Page) {
  await fillBrowserStorage(page, 'sessionStorage')
}

export async function fillBrowserStorage(page: Page, name: 'sessionStorage' | 'localStorage') {
  await page.evaluate((name) => {
    const storage = window[name]
    let length = 0
    for (let step = 1024 * 1024; step >= 1; step /= 2) {
      while (true) {
        try {
          storage.setItem('test-quota-padding', 'x'.repeat(length + step))
          length += step
        }
        catch (error) {
          if (!(error instanceof DOMException) || error.name !== 'QuotaExceededError')
            throw error
          break
        }
      }
    }
  }, name)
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

  const provisional = `:${installationId}:new:${MAIN_AGENT_ID}:`
  const provisionalCleared = await page.evaluate((suffix) => {
    const keys = Object.keys(sessionStorage).filter(key => key.startsWith('cairn-chat-draft:'))
    return !keys.some(key => key.endsWith(suffix) || key.endsWith(`${suffix}:plan`))
  }, provisional)
  expect(provisionalCleared).toBe(true)
}

export async function openAccountReturnInNewTab(page: Page) {
  const link = page.getByRole('link', { name: 'Back to Cairn', exact: true })
  await expect(link).toHaveAttribute('href', /[?&]cairn_account_drafts=[a-f0-9-]+/)
  const newTab = page.context().waitForEvent('page')
  await link.click({ button: 'middle' })
  return newTab
}

export async function expectEditedAccountDraftSurvivesSend(page: Page, workspaceUrl: string) {
  const original = 'Original draft saved before opening Account settings'
  const edited = 'Edited version sent from the second tab'
  await page.goto(workspaceUrl)
  await page.getByRole('textbox', { name: 'Message', exact: true }).fill(original)
  await sidebar(page).getByRole('button', { name: /^Account(?::|$)/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()

  const sendingTab = await openAccountReturnInNewTab(page)
  try {
    const composer = sendingTab.getByRole('textbox', { name: 'Message', exact: true })
    await expect(composer).toHaveValue(original)
    await composer.fill(edited)
    await sendingTab.getByRole('button', { name: 'Send', exact: true }).click()
    await expect(composer).toHaveValue('')
    await expect(sendingTab.getByText(edited, { exact: true }).first()).toBeVisible()

    const restored = await openAccountReturnInNewTab(page)
    try {
      await expect(restored).toHaveURL(workspaceUrl)
      await expect(restored.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue(original)
    }
    finally {
      await restored.close()
    }
  }
  finally {
    await sendingTab.close()
  }
}

export async function expectClearedDraftStaysCleared(page: Page, workspaceUrl: string) {
  const text = 'Plan before explicitly clearing the draft'
  const composer = page.getByRole('textbox', { name: 'Message', exact: true })
  const plan = page.getByRole('button', { name: 'Plan first', exact: true })
  const profile = page.getByRole('heading', { name: 'Profile', exact: true })
  const back = page.getByRole('link', { name: 'Back to Cairn', exact: true })
  await expect(plan).toBeEnabled()
  await fillSessionStorage(page)
  await composer.fill(text)
  await plan.click()
  expect(await page.evaluate(text => Object.values(sessionStorage).includes(text), text)).toBe(false)

  await sidebar(page).getByRole('button', { name: /^Account(?::|$)/ }).click()
  await page.getByRole('menuitem', { name: 'Account settings', exact: true }).click()
  await expect(profile).toBeVisible()
  await back.click()
  await expect(page).toHaveURL(workspaceUrl)
  await expect(composer).toHaveValue(text)
  await expect(plan).toHaveAttribute('aria-pressed', 'true')

  await composer.fill('')
  await plan.click()
  await page.goBack()
  await expect(profile).toBeVisible()
  await page.reload()
  await expect(profile).toBeVisible()
  await back.click()
  await expect(page).toHaveURL(workspaceUrl)
  await expect(composer).toHaveValue('')
  await expect(plan).toHaveAttribute('aria-pressed', 'false')
}

export async function expectLegacyDraftSurvivesRedirect(page: Page, entry: string, destination: string) {
  const text = 'Example'
  const legacy = `${entry}?draft=${text}`
  const requests: Request[] = []
  const record = (request: Request) => {
    if (request.url() !== legacy)
      requests.push(request)
  }

  page.on('request', record)
  // Give the browser the legacy address while fetching the first document from
  // its clean URL. A real initial HTTP navigation containing a query has
  // already disclosed that query by the time any browser code can run.
  await page.route(legacy, route => route.continue({ url: entry }), { times: 1 })

  try {
    await page.goto(legacy)
    await expect(page).toHaveURL(destination)
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue(text)
    expect(requests.some((request) => {
      if (!request.isNavigationRequest())
        return false
      const url = new URL(request.url())
      url.searchParams.delete('cairn_draft_transfer')
      return url.href === destination
    })).toBe(true)
    for (const request of requests) {
      expect(request.url()).not.toContain(text)
      expect(request.headers().referer ?? '').not.toContain(text)
    }
  }
  finally {
    page.off('request', record)
  }
}
