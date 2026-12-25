export type RuleTab = 'overview' | 'history' | 'code' | 'versions'

const selectedTab = '[data-rule-detail-tabs] button[aria-pressed="true"]'

export interface RuleDetailFocus {
  ruleId: string
  element: HTMLElement
}

export function captureRuleDetailFocus(detail: HTMLElement | null, focused: Element | null, ruleId: string | undefined): RuleDetailFocus | undefined {
  if (!ruleId || !(focused instanceof HTMLElement) || !detail?.contains(focused))
    return

  return { ruleId, element: focused }
}

export function findRuleDetailFocus(detail: HTMLElement | null, focus: RuleDetailFocus | undefined, ruleId: string | undefined) {
  if (!focus || focus.ruleId !== ruleId)
    return

  if (detail?.contains(focus.element) && !focus.element.matches(':disabled'))
    return focus.element

  return detail?.querySelector<HTMLElement>(selectedTab)
}
