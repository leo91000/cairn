import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { captureRuleDetailFocus, findRuleDetailFocus } from '../src/rule-detail-focus'

afterEach(() => vi.unstubAllGlobals())

const ruleId = 'displayed-rule'

it.each([
  ['tab', '[data-rule-detail-tabs] button[value="versions"]'],
  ['action', '[data-rule-detail-control="edit"]'],
])('transfers focus to the matching rule detail %s', (kind, selector) => {
  vi.stubGlobal('CSS', { escape: (value: string) => value })
  const source = { contains: vi.fn().mockReturnValue(true) } as unknown as HTMLElement
  const focused = {
    closest: () => kind === 'tab' ? { value: 'versions' } : null,
    getAttribute: () => kind === 'action' ? 'edit' : null,
  } as unknown as Element
  const counterpart = { matches: vi.fn().mockReturnValue(false) }
  const destination = {
    querySelector: vi.fn(value => value === selector ? counterpart : null),
  } as unknown as HTMLElement

  const captured = captureRuleDetailFocus(source, focused, ruleId)
  expect(captured).toEqual({ ruleId, selector })
  expect(findRuleDetailFocus(destination, captured, ruleId)).toBe(counterpart)
})

it('uses the selected tab when the sheet control is gone and ignores focus outside the detail', () => {
  const source = { contains: vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true) } as unknown as HTMLElement
  const focused = { closest: () => null, getAttribute: () => null } as unknown as Element
  const selectedTab = { matches: vi.fn().mockReturnValue(false) }
  const destination = {
    querySelector: vi.fn(selector => selector === '[data-rule-detail-tabs] button[aria-pressed="true"]' ? selectedTab : null),
  } as unknown as HTMLElement

  expect(captureRuleDetailFocus(source, focused, ruleId)).toBeUndefined()
  const captured = captureRuleDetailFocus(source, focused, ruleId)
  expect(captured).toEqual({ ruleId, selector: '[data-rule-detail-tabs] button[aria-pressed="true"]' })
  expect(findRuleDetailFocus(destination, captured, ruleId)).toBe(selectedTab)
  expect(findRuleDetailFocus(destination, captured, 'different-rule')).toBeUndefined()
})
