import { expect, it } from 'vitest'
import { settingsSectionId } from '../src/settings-sections'

it.each([
  ['account', '#appearance', 'appearance'],
  ['installation', '#people', 'people'],
  ['account', '', undefined],
  ['account', '#people', undefined],
  ['account', '#constructor', undefined],
  ['sensitive', '#people', undefined],
])('reads the section of the %s page from %j', (page, hash, section) => {
  expect(settingsSectionId(page, hash)).toBe(section)
})
