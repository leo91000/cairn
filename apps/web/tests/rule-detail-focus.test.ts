import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { captureRuleDetailFocus, findRuleDetailFocus } from '../src/rule-detail-focus'

class Control {
  matches = vi.fn().mockReturnValue(false)
}

afterEach(() => vi.unstubAllGlobals())

const ruleId = 'displayed-rule'

it('restores the same graph control among several version graphs', () => {
  vi.stubGlobal('HTMLElement', Control)
  const zoomIn = new Control() as unknown as HTMLElement
  const detail = {
    contains: (element: Element) => element === zoomIn,
    querySelector: vi.fn(),
  } as unknown as HTMLElement

  const focus = captureRuleDetailFocus(detail, zoomIn, ruleId)
  expect(findRuleDetailFocus(detail, focus, ruleId)).toBe(zoomIn)
  expect(detail.querySelector).not.toHaveBeenCalled()
  expect(findRuleDetailFocus(detail, focus, 'different-rule')).toBeUndefined()
  expect(captureRuleDetailFocus(detail, new Control() as unknown as HTMLElement, ruleId)).toBeUndefined()
})

it.each(['removed', 'disabled'])('falls back to the selected tab when the focused control is %s', (state) => {
  vi.stubGlobal('HTMLElement', Control)
  const control = new Control()
  const element = control as unknown as HTMLElement
  const selectedTab = new Control()
  const detail = {
    contains: vi.fn().mockReturnValue(true),
    querySelector: vi.fn().mockReturnValue(selectedTab),
  } as unknown as HTMLElement

  const focus = captureRuleDetailFocus(detail, element, ruleId)
  vi.mocked(detail.contains).mockReturnValue(state !== 'removed')
  control.matches.mockImplementation(selector => state === 'disabled' && selector === ':disabled')
  expect(findRuleDetailFocus(detail, focus, ruleId)).toBe(selectedTab)
  expect(detail.querySelector).toHaveBeenCalledWith('[data-rule-detail-tabs] button[aria-pressed="true"]')
})
