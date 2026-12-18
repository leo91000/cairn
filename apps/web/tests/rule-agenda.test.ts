import type { HookRuleSummary } from '../../../packages/contracts/generated/typescript/HookRuleSummary'
import { describe, expect, it } from 'vitest'
import { agendaWeek, recurrence, ruleAgenda } from '../src/rule-agenda'

describe('rule agenda', () => {
  it('uses the server next run and never puts a stopped clock on the calendar', () => {
    const clock = { trigger: { type: 'clock' }, blocks: [] } as unknown as HookRuleSummary
    const event = { trigger: { type: 'plugin' }, blocks: [] } as unknown as HookRuleSummary
    const later = { ...clock, nextRun: 2000 }
    const earlier = { ...clock, nextRun: 1000 }
    const stopped = { ...clock, nextRun: 0, blocks: [{ kind: 'budgetExhausted' as const, reason: 'Limit' }] }
    const agenda = ruleAgenda([later, event, clock, earlier, stopped])
    expect(agenda.upcoming.map(item => item.rule)).toEqual([earlier, later])
    expect(agenda.events).toEqual([event])
    expect(agenda.undated).toEqual([clock])
    expect(agenda.stopped).toEqual([stopped])
  })

  it('keeps Monday through Sunday across month and year boundaries', () => {
    const week = agendaWeek(new Date(2027, 0, 3, 23, 55))
    expect(week.map(day => day.getDate())).toEqual([28, 29, 30, 31, 1, 2, 3])
    expect(agendaWeek(week[0], 1)[0].getDate()).toBe(4)
    expect(agendaWeek(week[0], -1)[0].getDate()).toBe(21)
  })

  it('summarizes familiar schedules without guessing at complex expressions', () => {
    expect(recurrence(null)).toBe('Once')
    expect(recurrence('0 9 * * *')).toBe('Daily')
    expect(recurrence('0 9 * * 1')).toBe('Every Monday')
    expect(recurrence('0 9 * * THU')).toBe('Every Thursday')
    expect(recurrence('0 9 * * 1-5')).toBe('Weekdays')
    expect(recurrence('0 9 1 * 1')).toBe('Recurring')
  })
})
