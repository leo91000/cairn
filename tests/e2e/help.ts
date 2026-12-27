import type { Locator, Page } from '@playwright/test'
import { expect } from '@playwright/test'

/** Presses the "i" of a setting, reads its explanation, then closes it so that it covers nothing. */
export async function expectHelp(scope: Page | Locator, about: string, text: string | RegExp) {
  const button = scope.getByRole('button', { name: `About ${about}`, exact: true })
  const explanation = button.locator('xpath=following-sibling::*')
  await expect(explanation).toBeHidden()
  await button.click()
  await expect(explanation).toBeVisible()
  await expect(explanation).toContainText(text)
  await button.click()
  await expect(explanation).toBeHidden()
}
