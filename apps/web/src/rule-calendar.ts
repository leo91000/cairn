import type { HookRuleOccurrence } from '../../../packages/contracts/generated/typescript/HookRuleOccurrence'
import type { HookRuleRun } from '../../../packages/contracts/generated/typescript/HookRuleRun'

/** What a calendar entry says at a glance: what most deserves a look among the runs it gathers. */
export type RunState = 'failed' | 'working' | 'stopped' | 'skipped' | 'done' | 'next'

export interface CalendarEntry {
  key: string
  ruleId: string
  /** The first of its runs. */
  at: number
  count: number
  state: RunState
  /** How many of its runs are in that state. */
  stateCount: number
}

export interface PlacedEntry extends CalendarEntry {
  /** Distance from the top of the grid, in pixels. */
  top: number
  /** Moved down by its neighbours, so its place no longer tells its time. */
  shifted: boolean
}

export interface CalendarDay {
  date: Date
  entries: PlacedEntry[]
  /** Rules that ran, or will run, all day long: one line each instead of a wall of entries. */
  often: CalendarEntry[]
}

export const HOUR_HEIGHT = 40
export const ENTRY_HEIGHT = 34
const ENTRY_GAP = 3
/** Past this many separate hours in a day, a rule moves to the line of frequent ones. */
const OFTEN = 4

/** Local midnight at the start of the week of a date. */
export function startOfWeek(date: Date, offset = 0) {
  return nextDay(date, offset * 7 - (date.getDay() + 6) % 7)
}

/** The first moment of the next day. It can be 23 or 25 hours away, and later than midnight where clocks change then. */
export function nextDay(day: Date, count = 1) {
  const next = new Date(day)
  next.setHours(12)
  next.setDate(next.getDate() + count)
  next.setHours(0, 0, 0, 0)
  return next
}

export function runState({ status, skipped }: Pick<HookRuleRun, 'status' | 'skipped'>): RunState {
  if (status === 'completed')
    return skipped ? 'skipped' : 'done'
  return status === 'failed' || status === 'stopped' ? status : 'working'
}

const severity: RunState[] = ['failed', 'working', 'next', 'stopped', 'done', 'skipped']

function gather(key: string, all: Array<{ ruleId: string, at: number, state: RunState }>): CalendarEntry {
  // Beside real runs, a skipped launch is not one of them.
  const real = all.filter(moment => moment.state !== 'skipped')
  const moments = real.length ? real : all
  const state = severity.find(entry => moments.some(moment => moment.state === entry))!
  return {
    key,
    ruleId: moments[0]!.ruleId,
    at: moments[0]!.at,
    count: moments.length,
    state,
    stateCount: moments.filter(moment => moment.state === state).length,
  }
}

function minutes(at: number) {
  const date = new Date(at)
  return date.getHours() * 60 + date.getMinutes()
}

/** Seven days of runs, those of a rule within one hour gathered together. */
export function calendarWeek(monday: Date, runs: HookRuleRun[], upcoming: HookRuleOccurrence[]) {
  const moments = [
    ...runs.map(run => ({ ruleId: run.ruleId, at: run.createdAt, state: runState(run) })),
    ...upcoming.map(run => ({ ruleId: run.ruleId, at: run.at, state: 'next' as const })),
  ].sort((a, b) => a.at - b.at)

  const days = Array.from({ length: 7 }, (_, index) => {
    const date = nextDay(monday, index)
    const end = nextDay(date).getTime()
    const today = moments.filter(moment => moment.at >= date.getTime() && moment.at < end)
    const entries: CalendarEntry[] = []
    const often: CalendarEntry[] = []

    for (const ruleId of new Set(today.map(moment => moment.ruleId))) {
      const own = today.filter(moment => moment.ruleId === ruleId)
      // What already ran stays apart from what is still to come in the same hour.
      const hours = Map.groupBy(own, moment => `${ruleId}:${date.getTime()}:${new Date(moment.at).getHours()}:${moment.state === 'next'}`)
      if (new Set(own.map(moment => new Date(moment.at).getHours())).size > OFTEN)
        often.push(...[...Map.groupBy(own, moment => `${ruleId}:${date.getTime()}:${moment.state === 'next'}`)].map(([key, group]) => gather(key, group)))
      else
        entries.push(...[...hours].map(([key, group]) => gather(key, group)))
    }

    return { date, entries: entries.sort((a, b) => a.at - b.at || a.key.localeCompare(b.key)), often }
  })

  const times = days.flatMap(day => day.entries.map(entry => minutes(entry.at)))
  const first = Math.min(7, Math.floor(Math.min(...times, 24 * 60) / 60))
  const last = Math.max(21, Math.ceil((Math.max(...times, 0) + 1) / 60))
  let height = (last - first) * HOUR_HEIGHT

  const placed: CalendarDay[] = days.map((day) => {
    let free = 0
    return {
      ...day,
      entries: day.entries.map((entry) => {
        const own = (minutes(entry.at) / 60 - first) * HOUR_HEIGHT
        const top = Math.max(own, free)
        free = top + ENTRY_HEIGHT + ENTRY_GAP
        height = Math.max(height, free)
        return { ...entry, top, shifted: top - own > HOUR_HEIGHT / 2 }
      }),
    }
  })

  return {
    days: placed,
    first,
    last,
    height,
  }
}

/** Where a moment of the day falls in the grid, or nothing when its hours are not shown. */
export function calendarOffset(at: number, first: number, last: number) {
  const hour = minutes(at) / 60
  return hour < first || hour > last ? undefined : (hour - first) * HOUR_HEIGHT
}

/** The runs of the last days, today included, one count per local day. Skipped launches are not runs. */
export function dailyRuns(runs: HookRuleRun[], now: number, count = 30) {
  const today = new Date(now)
  today.setHours(0, 0, 0, 0)
  return Array.from({ length: count }, (_, index) => {
    const date = nextDay(today, index - count + 1)
    const end = nextDay(date).getTime()
    const own = runs.filter(run => !run.skipped && run.createdAt >= date.getTime() && run.createdAt < end)
    return { date, total: own.length, failed: own.filter(run => run.status === 'failed').length }
  })
}

/** "40 s", "6 min" or "2 h": how long a run took. */
export function duration(milliseconds: number) {
  const seconds = Math.max(1, Math.round(milliseconds / 1000))
  if (seconds < 60)
    return `${seconds} s`
  if (seconds < 3570)
    return `${Math.round(seconds / 60)} min`
  const hours = Math.round(seconds / 360) / 10
  return `${hours} h`
}
