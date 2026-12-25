import type { HookRuleSummary } from '../../../packages/contracts/generated/typescript/HookRuleSummary'
import { describe, expect, it } from 'vitest'
import {
  agendaWeek,
  recurrence,
  ruleAgenda,
  scheduleSentence,
} from '../src/rule-agenda'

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

  it('says when a schedule runs, and names its time zone when it is not the reader\'s', () => {
    const say = (cron: string, zone = 'Europe/Paris') => scheduleSentence({ type: 'clock', cron, timezone: 'Europe/Paris' }, zone)
    expect(say('0 9 * * *')).toBe('Every day at 9:00')
    expect(say('30 8 * * 1-5')).toBe('Weekdays at 8:30')
    expect(say('0 17 * * FRI')).toBe('Every Friday at 17:00')
    expect(say('*/15 * * * *')).toBe('Every 15 minutes')
    expect(say('* * * * *')).toBe('Every minute')
    expect(say('5 * * * *')).toBe('Every hour at :05')
    expect(say('5 * * * *', 'Asia/Kolkata')).toBe('Every hour at :05 (Europe/Paris)')
    // These start again with the hour, so their gaps are not equal.
    expect(say('*/45 * * * *')).toBe('On a schedule: */45 * * * *')
    expect(say('*/7 * * * *')).toBe('On a schedule: */7 * * * *')
    expect(say('0 9 1 * *')).toBe('On a schedule: 0 9 1 * *')
    expect(say('0 9 * * *', 'UTC')).toBe('Every day at 9:00 (Europe/Paris)')
    expect(scheduleSentence({ type: 'clock', at: new Date(2026, 11, 24, 9, 5).getTime(), timezone: 'UTC' })).toBe('Once, 24 Dec at 9:05')
  })
})
