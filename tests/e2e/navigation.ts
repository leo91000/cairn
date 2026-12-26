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

const railSections = ['Agents', 'Projects', 'Skills', 'Connections', 'Machines']

/** The link to a section: beside the rail on wide screens, in the Settings screen on phones. */
export function sectionLink(page: Page, section: string) {
  const inSettings = page.getByRole('navigation', { name: 'Settings sections' })
  const link = { name: section, exact: true }
  if (!railSections.includes(section))
    return inSettings.getByRole('link', link)
  const beside = section === 'Agents' ? 'Workspace navigation' : 'Space sections'
  return inSettings.or(page.getByRole('navigation', { name: beside })).getByRole('link', link)
}

/** Open one section, going through the rail's Space or the Settings when its list is not shown yet. */
export async function openSettings(page: Page, section?: string) {
  const rail = page.getByRole('navigation', { name: 'Workspace navigation' })
  if (section && railSections.includes(section) && await rail.isVisible()) {
    if (section !== 'Agents' && !await sectionLink(page, section).isVisible())
      await rail.getByRole('link', { name: 'Space', exact: true }).click()
    await sectionLink(page, section).click()
    return
  }

  const settingsNav = page.getByRole('navigation', { name: 'Settings sections' })
  if (!section || !await settingsNav.isVisible()) {
    const trigger = sidebar(page).getByRole('link', { name: 'Settings', exact: true }).or(page.getByRole('navigation', { name: 'Quick navigation' }).getByRole('link', { name: 'Settings', exact: true })).or(page.getByRole('button', { name: 'Back to settings', exact: true }))
    await trigger.first().click()
  }

  if (section)
    await settingsNav.getByRole('link', { name: section, exact: true }).click()
}

/** Who works and where, chosen before the first message: inside the composer on wide screens, above it on phones. */
export async function chooseTarget(page: Page, kind: 'Agent' | 'Project', name: string) {
  const phone = page.getByRole('group', { name: kind, exact: true }).getByRole('radio', { name, exact: true })
  const menu = page.getByRole('button', { name: new RegExp(`^${kind}: `) })
  await expect(phone.or(menu)).toBeVisible()
  if (await phone.isVisible()) {
    await phone.click()
    return
  }

  await menu.click()
  await page.getByRole('menu', { name: kind, exact: true }).getByRole('menuitemradio', { name, exact: true }).click()
}

export async function expectTarget(page: Page, kind: 'Agent' | 'Project', name: string) {
  const phone = page.getByRole('group', { name: kind, exact: true }).getByRole('radio', { name, exact: true, checked: true })
  await expect(phone.or(page.getByRole('button', { name: `${kind}: ${name}`, exact: true }))).toBeVisible()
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

/** Leaves an agent's page for the list of all agents: from the rail, or the page's own arrow on phones. */
export async function openAllAgents(page: Page) {
  const rail = page.getByRole('navigation', { name: 'Workspace navigation' }).getByRole('link', { name: 'Agents', exact: true })
  await rail.or(page.getByRole('link', { name: 'Back to agents', exact: true })).filter({ visible: true }).click()
}
