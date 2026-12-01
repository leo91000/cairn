import type { Page } from '@playwright/test'
import { expect } from '@playwright/test'

/** The Fil's list: in the sidebar on wide screens, the home screen on phones. */
export function filList(page: Page) {
  return page.getByRole('region', { name: 'Conversations', exact: true })
}

/** Unfold every Fil section, Recent included, so each active conversation is listed. */
export async function showWholeFil(page: Page) {
  const list = filList(page)
  await expect(list).toBeVisible()
  await expect(list.locator('section').first()).toBeVisible()
  const collapsed = list.locator('section > div > button[aria-expanded="false"]')
  await expect(async () => {
    while (await collapsed.count())
      await collapsed.first().click()
    await expect(collapsed).toHaveCount(0, { timeout: 500 })
  }).toPass({ timeout: 7000 })
}

/** The workspace sidebar of wide screens, with the installation, navigation, Fil and account. */
export function sidebar(page: Page) {
  return page.getByRole('complementary', { name: 'Sidebar', exact: true })
}

/** Open the Settings mode, then one of its sections when named. */
export async function openSettings(page: Page, section?: string) {
  const settingsNav = page.getByRole('navigation', { name: 'Settings sections' })
  if (!section || !await settingsNav.isVisible()) {
    const trigger = sidebar(page).getByRole('link', { name: 'Settings', exact: true }).or(page.getByRole('navigation', { name: 'Quick navigation' }).getByRole('link', { name: 'Settings', exact: true })).or(page.getByRole('button', { name: 'Back to settings', exact: true }))
    await trigger.first().click()
  }

  if (section)
    await settingsNav.getByRole('link', { name: section, exact: true }).click()
}

/** The account menu at the foot of the sidebar, or beside the installation on phones. */
export async function openAccountMenu(page: Page) {
  const account = page.getByRole('button', { name: 'Account', exact: true })
  if (!await account.isVisible()) {
    const fil = page.getByRole('navigation', { name: 'Quick navigation' }).getByRole('link', { name: 'Fil', exact: true })
    if (await fil.isVisible())
      await fil.click()
  }

  await account.click()
  return page.getByRole('menu', { name: 'Account' })
}

export async function signOutFromMenu(page: Page) {
  await (await openAccountMenu(page)).getByRole('menuitem', { name: 'Sign out' }).click()
}

/** The installation's Connection sheet: switching, its route and the installation settings. */
export async function openConnection(page: Page) {
  await page.locator('.installation-header button[aria-haspopup="dialog"]').filter({ visible: true }).click()
  return page.getByRole('dialog', { name: 'Connection' })
}
