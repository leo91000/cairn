import type { ChatView } from '../../../packages/contracts/chats'
import { onScopeDispose, ref, watch } from 'vue'
import { getChat } from '../../../packages/contracts/generated/getChat'
import { ApiError, apiOnce, state } from './api'
import { documentLifetime } from './document-lifetime'
import {
  cacheScope,
  forgetHistory,
  readChatList,
  removeRunLogs,
  writeChatList,
} from './history-cache'
import { cacheSession, useLiveRun } from './use-live-run'
import { captureWorkspaceDraftScope, reconcileMissingConversationDrafts } from './workspace-drafts'

// Active conversations known to the shell: the Fil, search and badges.
export const chatList = ref<ChatView[]>([])
// A conversation's stream carries the list, which then needs no stream of its own: each
// tab keeps one live stream within its account's stream capacity.
export const chatListCarried = ref(false)
export const chatPlanEnabled = ref(false)
let known = false
// The list shown came from a server stream, not from storage.
let served = false

type DraftConfirmation
  = | 'resolved'
    | { kind: 'trash' | 'error', delay: number, retryAt: number }

interface DraftCheck {
  session: string
  signal: AbortSignal
  running: boolean
  queued?: ChatView[]
  timer?: ReturnType<typeof setTimeout>
  confirmations: Map<string, DraftConfirmation>
}

let draftCheck: DraftCheck | undefined
/** The server's list waiting to be saved: saving serializes it, at most every few seconds. */
let unsaved: { session: string, chats: ChatView[], planTurnsEnabled: boolean } | undefined
let saveTimer: ReturnType<typeof setTimeout> | undefined
let lastSaved: { chats: ChatView[], planTurnsEnabled: boolean } | undefined
// The server shares a list for up to a quarter second; this leaves ample margin.
const RECENT = 10_000
const SAVE_DELAY = 2000
const DRAFT_RETRY_DELAY = 1000
const MAX_DRAFT_RETRY_DELAY = 60_000
const MAX_TIMER_DELAY = 2_147_483_647

function clearDraftCheckTimer(check: DraftCheck | undefined) {
  if (!check || check.timer === undefined)
    return
  clearTimeout(check.timer)
  check.timer = undefined
}

function saveList() {
  saveTimer = undefined
  const list = unsaved
  unsaved = undefined
  lastSaved = list
  if (!list || !state.authenticated || state.signingOut || list.session !== cacheSession())
    return
  void cacheScope(list.session)
    .then(scope => writeChatList(scope, { chats: list.chats, planTurnsEnabled: list.planTurnsEnabled, savedAt: Date.now() }))
    .catch(() => {})
}

// A conversation that leaves the server's list was deleted or is no longer shared with this
// person: its saved copies go too, under the slug and the identifier it may be opened by, and
// the saved run logs, among which its earlier runs cannot be told apart.
function forgetRemoved(previous: ChatView[], chats: ChatView[], spareRecent = false) {
  const listed = new Set(chats.map(chat => chat.id))
  // A list another tab saved may hold a conversation created after the server list read here:
  // only one older than the newest the server lists, by the server's clock, is gone then. With
  // nothing listed, every saved conversation is gone.
  const newest = chats.length ? Math.max(...chats.map(chat => chat.createdAt)) : Number.POSITIVE_INFINITY
  const removed = previous.filter(chat => !listed.has(chat.id) && (!spareRecent || chat.createdAt < newest - RECENT))
  if (!removed.length)
    return
  void cacheScope(cacheSession()).then((scope) => {
    for (const chat of removed) {
      for (const key of new Set([chat.slug || chat.id, chat.id]))
        void forgetHistory(scope, `/chats/${key}/stream`)
    }

    void removeRunLogs(scope)
  }).catch(() => {})
}

function retryAfterTime(header: string | null, now: number) {
  if (!header)
    return 0

  const value = header.trim()
  return /^\d+$/.test(value) ? now + Number(value) * 1000 : Date.parse(value) || 0
}

async function checkConversationDrafts(chats: ChatView[]) {
  if (!state.authenticated || state.signingOut || !state.csrf)
    return

  const session = cacheSession()
  const { signal } = documentLifetime.value
  if (draftCheck?.session !== session || draftCheck.signal !== signal) {
    clearDraftCheckTimer(draftCheck)
    const nextCheck: DraftCheck = {
      session,
      signal,
      running: false,
      confirmations: new Map(),
    }
    signal.addEventListener('abort', () => clearDraftCheckTimer(nextCheck), { once: true })
    draftCheck = nextCheck
  }

  const check = draftCheck
  if (check.running) {
    check.queued = chats
    return
  }

  clearDraftCheckTimer(check)

  for (const { id, slug } of chats) {
    check.confirmations.delete(id)
    if (slug)
      check.confirmations.delete(slug)
  }

  const scope = captureWorkspaceDraftScope(state.accountId, state.installationId, state.installationSlug)
  const current = () => draftCheck === check && !signal.aborted && state.authenticated && !state.signingOut && state.accountId === scope.accountId && cacheSession() === session
  const seen = new Set<string>()
  check.running = true
  try {
    await reconcileMissingConversationDrafts(scope, chats, async (id) => {
      seen.add(id)
      const previous = check.confirmations.get(id)
      if (!current() || previous === 'resolved' || (previous && previous.retryAt > Date.now()))
        return false

      try {
        const chat = await getChat((path, options) => apiOnce(path, { ...options, signal }), { chatId: id })
        if (chat?.lifecycle === 'purging') {
          check.confirmations.set(id, 'resolved')
          return true
        }

        if (chat?.lifecycle === 'trash') {
          const now = Date.now()
          const purgeAt = typeof chat.purgeAt === 'number' ? chat.purgeAt : 0
          if (purgeAt > now) {
            check.confirmations.set(id, { kind: 'trash', delay: 0, retryAt: Math.min(purgeAt, now + MAX_DRAFT_RETRY_DELAY) })
          }
          else {
            const delay = previous?.kind === 'trash' && previous.delay > 0
              ? Math.min(previous.delay * 2, MAX_DRAFT_RETRY_DELAY)
              : DRAFT_RETRY_DELAY
            check.confirmations.set(id, { kind: 'trash', delay, retryAt: now + delay })
          }

          return false
        }

        check.confirmations.set(id, 'resolved')
        return false
      }
      catch (error) {
        if (!current())
          return false

        // The active list omits trash. The detail route resolves UUIDs and
        // slugs across lifecycle states, and reports a missing record explicitly.
        if (error instanceof ApiError && error.status === 404 && error.message === 'Chat not found') {
          check.confirmations.set(id, 'resolved')
          return true
        }

        const now = Date.now()
        const delay = previous?.kind === 'error'
          ? Math.min(previous.delay * 2, MAX_DRAFT_RETRY_DELAY)
          : DRAFT_RETRY_DELAY
        const retryAfter = error instanceof ApiError ? retryAfterTime(error.retryAfter, now) : 0
        check.confirmations.set(id, { kind: 'error', delay, retryAt: Math.max(now + delay, retryAfter) })
        return false
      }
    }, signal)

    if (current()) {
      for (const id of [...check.confirmations.keys()]) {
        if (!seen.has(id))
          check.confirmations.delete(id)
      }
    }
  }
  finally {
    check.running = false
    const queued = check.queued
    check.queued = undefined
    if (queued && current()) {
      void checkConversationDrafts(queued)
    }
    else if (current()) {
      let nextRetryAt: number | undefined
      for (const confirmation of check.confirmations.values()) {
        if (confirmation !== 'resolved' && (nextRetryAt === undefined || confirmation.retryAt < nextRetryAt))
          nextRetryAt = confirmation.retryAt
      }

      if (nextRetryAt !== undefined) {
        const wait = Math.min(Math.max(0, nextRetryAt - Date.now()), MAX_TIMER_DELAY)
        check.timer = setTimeout(() => {
          check.timer = undefined
          if (current())
            void checkConversationDrafts(chatList.value)
        }, wait)
      }
    }
  }
}

/** Shows a list from a stream; a saved one only until the server's list arrives. */
export function publishChats(chats: ChatView[], options: { saved?: boolean, planTurnsEnabled?: boolean } = {}) {
  if (options.saved && known)
    return
  // The first server list may follow a saved one, perhaps saved by another tab.
  if (!options.saved && known)
    forgetRemoved(chatList.value, chats, !served)
  served ||= !options.saved
  chatList.value = chats
  chatPlanEnabled.value = options.planTurnsEnabled === true
  known = true
  if (!options.saved)
    void checkConversationDrafts(chats)
  // A snapshot that keeps the same list and Plan setting saves nothing again.
  const planTurnsEnabled = options.planTurnsEnabled === true
  const pending = unsaved ?? lastSaved
  if (options.saved || (chats === pending?.chats && planTurnsEnabled === pending.planTurnsEnabled))
    return
  unsaved = { session: cacheSession(), chats, planTurnsEnabled }
  saveTimer ??= setTimeout(saveList, SAVE_DELAY)
}

function reset() {
  chatList.value = []
  chatPlanEnabled.value = false
  known = false
  served = false
  clearDraftCheckTimer(draftCheck)
  draftCheck = undefined
  unsaved = undefined
  lastSaved = undefined
  clearTimeout(saveTimer)
  saveTimer = undefined
}

// The list saved last shows at once; any list from a stream replaces it.
async function restoreList() {
  const session = cacheSession()
  const saved = await readChatList(await cacheScope(session)).catch(() => undefined)
  if (!saved || session !== cacheSession() || !state.authenticated || state.signingOut)
    return
  // The server's list may have arrived first: what left it since the save goes too.
  if (served)
    forgetRemoved(saved.chats, chatList.value, true)
  else
    publishChats(saved.chats, { saved: true, planTurnsEnabled: saved.planTurnsEnabled })
}

/**
 * Follows the conversation list for as long as the shell is open, as Android does: on its
 * own stream, unless the open conversation's stream carries it.
 */
export function useChatList() {
  // The list is saved apart, so this stream saves nothing of its own.
  const live = useLiveRun(() => chatListCarried.value ? undefined : '/chats/stream', { save: false })
  watch(live.snapshot, (value) => {
    if (value?.chats)
      publishChats(value.chats, { saved: live.restored.value, planTurnsEnabled: value.planTurnsEnabled })
  }, { immediate: true })
  watch(() => state.authenticated && !state.signingOut && state.csrf ? cacheSession() : undefined, (session, previous) => {
    // Another installation or session starts from its own lists: comparing them with the
    // previous one's would forget conversations that were never removed.
    if (previous && session !== previous)
      reset()
    if (session)
      void restoreList()
  }, { immediate: true })
  watch(() => state.authenticated, (signedIn) => {
    if (!signedIn)
      reset()
  })
  const leaving = () => {
    if (saveTimer === undefined)
      return
    clearTimeout(saveTimer)
    saveList()
  }

  const hidden = () => document.hidden && leaving()

  window.addEventListener('pagehide', leaving)
  document.addEventListener('visibilitychange', hidden)
  onScopeDispose(() => {
    window.removeEventListener('pagehide', leaving)
    document.removeEventListener('visibilitychange', hidden)
  })
  watch(() => state.installationId, () => {
    chatPlanEnabled.value = false
  }, { immediate: true, flush: 'sync' })
  return chatList
}
