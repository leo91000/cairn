/** A full date and time, or a dash when there is none. */
export function date(value: number | null | undefined) {
  return value
    ? new Intl.DateTimeFormat(undefined, {
        dateStyle: 'medium',
        timeStyle: 'short',
      }).format(value)
    : '—'
}

/** "just now", "4 min ago", "3 h ago", then the date. Android's `relativeStamp`. */
export function relativeTime(at: number, now = Date.now()) {
  const seconds = Math.round((now - at) / 1000)
  if (seconds < 45)
    return 'just now'
  if (seconds < 3600)
    return `${Math.round(seconds / 60)} min ago`
  if (seconds < 86400)
    return `${Math.round(seconds / 3600)} h ago`
  return new Date(at).toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
}

/** Compact age for lists: "now", "4m", "3h", "2d", then the date. */
export function shortAge(at: number, now = Date.now()) {
  const seconds = Math.max(0, Math.round((now - at) / 1000))
  if (seconds < 45)
    return 'now'
  if (seconds < 3600)
    return `${Math.round(seconds / 60)}m`
  if (seconds < 86400)
    return `${Math.round(seconds / 3600)}h`
  if (seconds < 7 * 86400)
    return `${Math.round(seconds / 86400)}d`
  return new Date(at).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
}

/** Seconds precision for the live indicator: "45s", "2m 04s", "1h 05". */
export function liveElapsed(start: number | null, now = Date.now()) {
  if (!start || start <= 0)
    return ''
  const seconds = Math.floor(Math.max(0, now - start) / 1000)
  if (seconds < 60)
    return `${seconds}s`
  if (seconds < 3600)
    return `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, '0')}s`
  return `${Math.floor(seconds / 3600)}h ${String(Math.floor((seconds % 3600) / 60)).padStart(2, '0')}`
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

/** Time left before a deadline, rounded up so it never reads zero early. */
export function timeLeft(ms: number) {
  const seconds = Math.ceil(ms / 1000)
  if (seconds <= 0)
    return 'any moment'
  if (seconds < 60)
    return `${seconds} s`
  const minutes = Math.ceil(seconds / 60)
  if (minutes < 60)
    return `${minutes} min`
  const hours = Math.floor(minutes / 60)
  if (hours < 24)
    return minutes % 60 ? `${hours} h ${String(minutes % 60).padStart(2, '0')}` : `${hours} h`
  return `${Math.round(hours / 24)} d`
}

/** How long a finished wait lasted. */
export function waited(ms: number) {
  const minutes = Math.round(ms / 60000)
  return minutes < 1 ? 'under a minute' : timeLeft(minutes * 60000)
}

const time = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' })
const weekday = new Intl.DateTimeFormat('en', { weekday: 'short' })
const dayOfMonth = new Intl.DateTimeFormat('en', { day: 'numeric', month: 'short' })

/** When something comes up: "14:30" today, "Tue 14:30" within the week, otherwise "3 Nov 14:30" (also for an earlier day). */
export function upcomingTime(at: number, now = Date.now()) {
  const target = new Date(at)
  if (target.toDateString() === new Date(now).toDateString())
    return time.format(target)
  const thisWeek = at > now && at - now < 6 * 86_400_000
  return `${thisWeek ? weekday.format(target) : dayOfMonth.format(target)} ${time.format(target)}`
}
