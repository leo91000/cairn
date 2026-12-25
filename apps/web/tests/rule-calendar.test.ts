import type { HookRuleRun } from '../../../packages/contracts/generated/typescript/HookRuleRun'
import { describe, expect, it } from 'vitest'
import {
  calendarOffset,
  calendarWeek,
  dailyRuns,
  ENTRY_HEIGHT,
  HOUR_HEIGHT,
  nextDay,
  startOfWeek,
} from '../src/rule-calendar'
import { duration } from '../src/time'

const monday = new Date(2026, 11, 21)
const at = (day: number, hour: number, minute = 0) => new Date(2026, 11, day, hour, minute).getTime()
let count = 0

function run(ruleId: string, createdAt: number, status: HookRuleRun['status'] = 'completed'): HookRuleRun {
  return {
    id: `run-${count++}`,
    ruleId,
    status,
    createdAt,
    finishedAt: createdAt + 1000,
    skipped: false,
  }
}

describe('rule calendar', () => {
  it('starts a week on Monday at local midnight, whatever the day', () => {
    expect(startOfWeek(new Date(2026, 11, 27, 23, 59))).toEqual(monday)
    expect(startOfWeek(monday)).toEqual(monday)
    expect(startOfWeek(new Date(2026, 11, 27), 1)).toEqual(new Date(2026, 11, 28))
    expect(nextDay(monday, 7)).toEqual(startOfWeek(monday, 1))
  })

  it('places runs and coming occurrences on their day and hour', () => {
    const { days, first } = calendarWeek(monday, [run('audit', at(21, 9)), run('backup', at(27, 22))], [{ ruleId: 'triage', at: at(25, 8) }])
    expect(days).toHaveLength(7)
    expect(days[0]!.entries).toMatchObject([{
      ruleId: 'audit',
      state: 'done',
      count: 1,
      top: (9 - first) * HOUR_HEIGHT,
      shifted: false,
    }])
    expect(days[4]!.entries).toMatchObject([{ ruleId: 'triage', state: 'next' }])
    expect(days[6]!.entries).toMatchObject([{ ruleId: 'backup' }])
    expect(days[1]!.entries).toEqual([])
  })

  it('gathers the runs of a rule in one hour and shows the state that needs a look', () => {
    const { days } = calendarWeek(monday, [run('review', at(21, 10)), run('review', at(21, 10, 20), 'failed'), run('review', at(21, 10, 40))], [])
    expect(days[0]!.entries).toMatchObject([{
      ruleId: 'review',
      count: 3,
      state: 'failed',
      at: at(21, 10),
    }])
  })

  it('counts the runs that are in the state it shows', () => {
    const { days } = calendarWeek(monday, [run('queue', at(21, 10), 'failed'), run('queue', at(21, 10, 15)), run('queue', at(21, 10, 30))], [])
    expect(days[0]!.entries).toMatchObject([{ count: 3, state: 'failed', stateCount: 1 }])
  })

  it('never shows a skipped launch as a run that ended well', () => {
    const skipped = (moment: number) => ({ ...run('queue', moment), skipped: true })
    const { days } = calendarWeek(monday, [run('queue', at(21, 10)), skipped(at(21, 10, 15)), skipped(at(21, 14))], [])
    expect(days[0]!.entries).toMatchObject([{ count: 1, state: 'done' }, { count: 1, state: 'skipped' }])
    expect(dailyRuns([run('queue', at(21, 10)), skipped(at(21, 14))], at(21, 20), 1)).toMatchObject([{ total: 1, failed: 0 }])
  })

  it('keeps every day on its own date where clocks move forward at midnight', () => {
    const zone = process.env.TZ
    process.env.TZ = 'Africa/Cairo'
    try {
      // Friday 24 April 2026 starts at 01:00 there.
      expect(new Date(2026, 3, 24).getHours()).toBe(1)
      const friday = new Date(2026, 3, 24, 10)
      const start = startOfWeek(friday)
      expect(start).toEqual(new Date(2026, 3, 20))
      const nightly = Array.from({ length: 7 }, (_, index) => run('nightly', new Date(2026, 3, 20 + index, 1, 5).getTime()))
      const { days } = calendarWeek(start, nightly, [])
      expect(days.map(day => day.date.getDate())).toEqual([20, 21, 22, 23, 24, 25, 26])
      expect(days.map(day => day.entries.map(entry => entry.at))).toEqual(nightly.map(entry => [entry.createdAt]))
      const early = run('early', new Date(2026, 3, 25, 0, 5).getTime())
      expect(calendarWeek(start, [early], []).days.map(day => day.entries.length)).toEqual([0, 0, 0, 0, 0, 1, 0])
      expect(dailyRuns([early], new Date(2026, 3, 26, 10).getTime(), 4).map(day => day.total)).toEqual([0, 0, 1, 0])
      expect(dailyRuns(nightly.slice(3, 5), friday.getTime(), 3).map(day => day.total)).toEqual([0, 1, 1])
    }
    finally {
      if (zone == null)
        delete process.env.TZ
      else
        process.env.TZ = zone
    }
  })

  it('keeps what ran apart from what is planned in the same hour', () => {
    const { days } = calendarWeek(monday, [run('queue', at(21, 10))], [{ ruleId: 'queue', at: at(21, 10, 45) }])
    expect(days[0]!.entries.map(entry => entry.state)).toEqual(['done', 'next'])
  })

  it('moves a rule that runs all day long to its own line', () => {
    const runs = Array.from({ length: 24 }, (_, hour) => run('queue', at(22, hour)))
    const { days } = calendarWeek(monday, runs, [])
    expect(days[1]!.entries).toEqual([])
    expect(days[1]!.often).toMatchObject([{ ruleId: 'queue', count: 24, state: 'done' }])

    // On the day itself, what is still to come does not hide how the rest ended.
    const ahead = Array.from({ length: 12 }, (_, hour) => ({ ruleId: 'queue', at: at(22, hour + 12) }))
    const today = calendarWeek(monday, runs.slice(0, 12), ahead).days[1]!
    expect(today.often).toMatchObject([{ count: 12, state: 'done' }, { count: 12, state: 'next' }])
  })

  it('stacks entries of one moment without covering any, and says when the place no longer tells the time', () => {
    const { days, height } = calendarWeek(monday, ['a', 'b', 'c'].map(rule => run(rule, at(21, 20, 50))), [])
    const [a, b, c] = days[0]!.entries
    expect(b!.top - a!.top).toBeGreaterThanOrEqual(ENTRY_HEIGHT)
    expect(c!.top - b!.top).toBeGreaterThanOrEqual(ENTRY_HEIGHT)
    expect([a!.shifted, b!.shifted, c!.shifted]).toEqual([false, true, true])
    expect(height).toBeGreaterThanOrEqual(c!.top + ENTRY_HEIGHT)
  })

  it('shows early and late hours only when something runs then', () => {
    expect(calendarWeek(monday, [], [])).toMatchObject({ first: 7, last: 21 })
    expect(calendarWeek(monday, [run('a', at(21, 2)), run('b', at(21, 23, 30))], [])).toMatchObject({ first: 2, last: 24 })
    expect(calendarOffset(at(21, 3), 7, 21)).toBeUndefined()
    expect(calendarOffset(at(21, 8, 30), 7, 21)).toBe(1.5 * HOUR_HEIGHT)
  })

  it('counts runs a day, today included', () => {
    const days = dailyRuns([run('a', at(23, 1)), run('a', at(23, 2), 'failed'), run('a', at(20, 2))], at(23, 12), 3)
    expect(days.map(day => [day.total, day.failed])).toEqual([[0, 0], [0, 0], [2, 1]])
  })

  it('says a duration in the unit that fits', () => {
    expect([10, 40_000, 360_000, 3_580_000, 9_000_000].map(duration)).toEqual(['1 s', '40 s', '6 min', '1 h', '2.5 h'])
  })
})
