/**
 * The first message of a new conversation leaves from the composer. The conversation it opens
 * shows that message rising from there to the top, where the reply then starts. The feed is
 * mounted again once the conversation's address is known: the rise continues where it was.
 * Mirrors the handoff in Android's ChatsScreen.kt.
 */
export const RISE_MS = 520

let launch: {
  messageId: string
  top: number
  at: number
  startedAt: number | null
} | null = null

export function launchFirstMessage(messageId: string, top: number, now = Date.now()) {
  launch = {
    messageId,
    top,
    at: now,
    startedAt: null,
  }
}

/** Where the message left from and how far into its rise it is, or null once it has risen. */
export function riseOf(messageId: string, now = Date.now()) {
  if (!launch || launch.messageId !== messageId || now - launch.at > 5000)
    return null
  launch.startedAt ??= now
  const elapsed = now - launch.startedAt
  return elapsed < RISE_MS ? { top: launch.top, elapsed } : null
}
