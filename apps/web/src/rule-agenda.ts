import type { HookRuleSummary } from '../../../packages/contracts/generated/typescript/HookRuleSummary'

export function ruleAgenda(rules: HookRuleSummary[]) {
  const clocks = rules.filter(rule => !rule.blocks.length && rule.trigger.type === 'clock')
  const upcoming = clocks.filter(rule => rule.nextRun != null).map(rule => ({
    rule,
    date: new Date(rule.nextRun!),
  })).sort((a, b) => a.date.getTime() - b.date.getTime())

  return {
    upcoming,
    undated: clocks.filter(rule => rule.nextRun == null),
    events: rules.filter(rule => !rule.blocks.length && rule.trigger.type !== 'clock'),
    stopped: rules.filter(rule => rule.blocks.length),
  }
}

// Calendar days can be 23 or 25 hours. Anchor at local noon before walking the week.
export function agendaWeek(date: Date, offset = 0) {
  const monday = new Date(date)
  monday.setHours(12, 0, 0, 0)
  monday.setDate(monday.getDate() - (monday.getDay() + 6) % 7 + offset * 7)
  return Array.from({ length: 7 }, (_, index) => {
    const day = new Date(monday)
    day.setDate(day.getDate() + index)
    return day
  })
}

export function recurrence(cron?: string | null) {
  if (!cron)
    return 'Once'

  const match = /^\d{1,2} \d{1,2} \* \* (\*|1-5|[0-7]|[A-Z]{3}|MON-FRI)$/.exec(cron.trim().toUpperCase().replace(/\s+/g, ' '))
  if (!match)
    return 'Recurring'
  const day = match[1]
  if (day === '*')
    return 'Daily'
  if (day === '1-5' || day === 'MON-FRI')
    return 'Weekdays'
  const names = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday']
  const weekday = names.find((name, i) => name.slice(0, 3).toUpperCase() === day || i === Number(day) % 7)
  return weekday ? `Every ${weekday}` : 'Recurring'
}

const clockTime = (hour: string, minute: string) => `${Number(hour)}:${minute.padStart(2, '0')}`

/** When a clock rule runs, in words: "Weekdays at 9:00". Its hours are those of its own time zone. */
export function scheduleSentence(trigger: Extract<HookRuleSummary['trigger'], { type: 'clock' }>, zone = new Intl.DateTimeFormat().resolvedOptions().timeZone) {
  const away = trigger.timezone === zone ? '' : ` (${trigger.timezone})`
  if (!trigger.cron) {
    if (trigger.at == null)
      return 'Once'
    const at = new Date(trigger.at)
    return `Once, ${at.toLocaleDateString('en-GB', { day: 'numeric', month: 'short' })} at ${clockTime(String(at.getHours()), String(at.getMinutes()))}`
  }

  const [minute, hour, day, month, weekday] = trigger.cron.trim().split(/\s+/)
  const any = day === '*' && month === '*' && weekday === '*'
  if (any && hour === '*') {
    const step = /^\*(?:\/(\d{1,2}))?$/.exec(minute!)
    // A step that does not divide the hour starts again at its beginning: its gaps are not equal.
    const every = Number(step?.[1] ?? 1)
    if (step && 60 % every === 0)
      return every === 1 ? 'Every minute' : every === 60 ? `Every hour at :00${away}` : `Every ${every} minutes`
    if (/^\d{1,2}$/.test(minute!))
      return `Every hour at :${minute!.padStart(2, '0')}${away}`
  }

  const repeats = recurrence(trigger.cron)
  if (repeats !== 'Recurring')
    return `${repeats === 'Daily' ? 'Every day' : repeats} at ${clockTime(hour!, minute!)}${away}`
  return `On a schedule: ${trigger.cron}${away}`
}
