const tabGroup = '[data-rule-detail-tabs]'
const selectedTab = `${tabGroup} button[aria-pressed="true"]`

export function captureRuleDetailFocus(detail: HTMLElement | null, focused: Element | null) {
  if (!focused || !detail?.contains(focused))
    return

  const tab = focused.closest<HTMLButtonElement>(`${tabGroup} button[value]`)
  if (tab)
    return `${tabGroup} button[value="${CSS.escape(tab.value)}"]`

  const control = focused.getAttribute('data-rule-detail-control')
  return control ? `[data-rule-detail-control="${CSS.escape(control)}"]` : selectedTab
}

export function findRuleDetailFocus(detail: HTMLElement | null, selector: string) {
  const matching = detail?.querySelector<HTMLElement>(selector)
  if (matching && !matching.matches(':disabled'))
    return matching

  return detail?.querySelector<HTMLElement>(selectedTab)
}
