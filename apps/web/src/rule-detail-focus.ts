const tabGroup = '[data-rule-detail-tabs]'
const selectedTab = `${tabGroup} button[aria-pressed="true"]`
const detailControl = 'data-rule-detail-control'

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

  const control = focused.closest(`[${detailControl}]`)
  const key = control && detail.contains(control) ? control.getAttribute(detailControl) : null
  return { ruleId, selector: key ? `[${detailControl}="${CSS.escape(key)}"]` : selectedTab }
}

export function findRuleDetailFocus(detail: HTMLElement | null, focus: RuleDetailFocus | undefined, ruleId: string | undefined) {
  if (!focus || focus.ruleId !== ruleId)
    return

  const matching = detail?.querySelector<HTMLElement>(focus.selector)
  if (matching && !matching.matches(':disabled'))
    return matching

  return detail?.querySelector<HTMLElement>(selectedTab)
}
