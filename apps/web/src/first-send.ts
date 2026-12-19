import { DURATION, EASE_SETTLE } from './motion'

/**
 * A sent message leaves from the composer. The first message of a new conversation shows the
 * conversation it opens rising from there to the top, where the reply then starts: the feed is
 * mounted again once the conversation's address is known and the rise continues where it was.
 * A later message flies alone from the composer to its place at the end of the conversation.
 * Mirrors the handoff in Android's ChatsScreen.kt and the flight in SendFlight.kt.
 */
export const RISE_MS = 520
export const FLIGHT_MS = DURATION.slow

/** A launch the feed has not shown within this delay belongs to a conversation left behind. */
const LAUNCH_EXPIRY_MS = 5000

let launch: {
  messageId: string
  top: number
  first: boolean
  at: number
  startedAt: number | null
} | null = null

/** Records where a sent message left from: the composer's top, in viewport coordinates. */
export function launchMessage(messageId: string, top: number, { first = false } = {}, now = Date.now()) {
  launch = {
    messageId,
    top,
    first,
    at: now,
    startedAt: null,
  }
}

export function launchFirstMessage(messageId: string, top: number, now = Date.now()) {
  launchMessage(messageId, top, { first: true }, now)
}

function motionOf(messageId: string, first: boolean, duration: number, now: number) {
  if (!launch || launch.messageId !== messageId || launch.first !== first || now - launch.at > LAUNCH_EXPIRY_MS)
    return null

  launch.startedAt ??= now
  const elapsed = now - launch.startedAt
  return elapsed < duration ? { top: launch.top, elapsed } : null
}

/** Where the first message left from and how far into its rise it is, or null once it has risen. */
export function riseOf(messageId: string, now = Date.now()) {
  return motionOf(messageId, true, RISE_MS, now)
}

/** Where a later message left from and how far into its flight it is, or null once it has landed. */
export function flightOf(messageId: string, now = Date.now()) {
  return motionOf(messageId, false, FLIGHT_MS, now)
}

/**
 * The message leaves the composer's top slightly smaller and settles in its place, its own corner
 * leading. It ends exactly at rest, so nothing remains applied once it has landed.
 */
export function flight(distance: number): { keyframes: Keyframe[], options: KeyframeAnimationOptions } {
  return {
    keyframes: [
      { transform: `translateY(${distance}px) scale(0.96)`, transformOrigin: '100% 100%' },
      { transform: 'none', transformOrigin: '100% 100%' },
    ],
    options: { duration: FLIGHT_MS, easing: EASE_SETTLE },
  }
}
