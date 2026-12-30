import type { ConversationSnoozeAction } from '../../../packages/contracts/generated/typescript/ConversationSnoozeAction'
import type { SnoozeTrigger } from '../../../packages/contracts/generated/typescript/SnoozeTrigger'
import { watch } from 'vue'
import { snoozeChat } from '../../../packages/contracts/generated/snoozeChat'
import { analytics } from './analytics'
import { api, notify, state } from './api'
import { clearLocalRead } from './reads'

let generation = 0
watch(() => [state.accountId, state.installationId, state.authenticated, state.signingOut], () => {
  generation++
}, { flush: 'sync' })

async function send(chatId: string, action: ConversationSnoozeAction) {
  const current = generation
  try {
    const { snoozedUntil } = await snoozeChat(api, { chatId, action })
    if (current !== generation)
      return false

    if (action.kind === 'restore') {
      clearLocalRead(chatId)
      analytics.track('conversation_unsnoozed')
      notify('Back in For you')
    }
    else if (snoozedUntil === action.until) {
      analytics.track('conversation_snoozed', { trigger: action.kind === 'wait' ? action.trigger : 'activity' })
      const date = new Date(snoozedUntil).toLocaleString([], { weekday: 'short', hour: '2-digit', minute: '2-digit' })
      notify(`Snoozed until ${date}`)
    }
    else {
      notify('The conversation changed. Snooze its latest activity.')
      return false
    }

    return true
  }
  catch (error) {
    if (current === generation)
      notify((error as Error).message)
    return false
  }
}

export function snoozeConversation(chatId: string, finishedAt: number, until: number, trigger?: SnoozeTrigger) {
  return send(chatId, trigger
    ? {
        kind: 'wait',
        trigger,
        finishedAt,
        until,
      }
    : { kind: 'snooze', finishedAt, until })
}

export function restoreConversation(chatId: string, finishedAt: number, until: number | undefined, trigger?: SnoozeTrigger) {
  if (!until) {
    notify('The reminder changed. Review it before restoring.')
    return Promise.resolve(false)
  }

  return send(chatId, {
    kind: 'restore',
    finishedAt,
    until,
    trigger,
  })
}
