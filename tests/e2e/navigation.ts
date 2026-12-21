import type { Locator, Page } from '@playwright/test'
import { expect } from '@playwright/test'

// A stationary scrollbar is only useful if the floating panel leaves it reachable.
export async function expectClearScrollEdge(scroller: Locator) {
  await expect.poll(() => scroller.evaluate((el) => {
    const rect = el.getBoundingClientRect()
    return el.contains(document.elementFromPoint(rect.right - 4, rect.top + rect.height / 2))
  })).toBe(true)
}

export async function expectNewConversationFocusHandoff(page: Page, field: Locator) {
  const editor = page.url()
  await expect(field).toBeFocused()
  const discard = page.getByRole('dialog', { name: /^Discard/ })

  async function openNewConversation() {
    await page.keyboard.press('Control+k')
    const palette = page.getByRole('dialog', { name: 'Search and commands' })
    await palette.getByRole('combobox').fill('new conversation')
    await expect(palette.getByRole('option', { selected: true })).toContainText('New conversation')
    await page.keyboard.press('Enter')
    await expect(discard).toBeVisible()
  }

  await openNewConversation()
  await page.keyboard.press('Escape')
  await expect(discard).toBeHidden()
  await expect(page).toHaveURL(editor)
  await expect(field).toBeFocused()

  await openNewConversation()
  await discard.getByRole('button', { name: 'Keep editing', exact: true }).press('Enter')
  await expect(discard).toBeHidden()
  await expect(page).toHaveURL(editor)
  await expect(field).toBeFocused()

  await openNewConversation()
  await discard.getByRole('button', { name: 'Discard changes', exact: true }).press('Enter')
  await expect(page).toHaveURL(/\/chats$/)
  await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeFocused()
}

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
  const account = page.getByRole('button', { name: /^Account(?::|$)/ })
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
