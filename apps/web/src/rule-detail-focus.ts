const tabGroup = '[data-rule-detail-tabs]'
const selectedTab = `${tabGroup} button[aria-pressed="true"]`

export interface RuleDetailFocus {
  ruleId: string
  selector: string
}

export function captureRuleDetailFocus(detail: HTMLElement | null, focused: Element | null, ruleId: string | undefined): RuleDetailFocus | undefined {
  if (!ruleId || !focused || !detail?.contains(focused))
    return

  const tab = focused.closest<HTMLButtonElement>(`${tabGroup} button[value]`)
  if (tab)
    return { ruleId, selector: `${tabGroup} button[value="${CSS.escape(tab.value)}"]` }

  const control = focused.getAttribute('data-rule-detail-control')
  return { ruleId, selector: control ? `[data-rule-detail-control="${CSS.escape(control)}"]` : selectedTab }
}

export function findRuleDetailFocus(detail: HTMLElement | null, focus: RuleDetailFocus | undefined, ruleId: string | undefined) {
  if (!focus || focus.ruleId !== ruleId)
    return

  const matching = detail?.querySelector<HTMLElement>(focus.selector)
  if (matching && !matching.matches(':disabled'))
    return matching

  return detail?.querySelector<HTMLElement>(selectedTab)
}
