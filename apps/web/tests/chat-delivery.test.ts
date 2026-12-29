import type { ChatDetail, ChatMessage, ChatWakeup } from '../../../packages/contracts/chats'
import type { ConversationExecution } from '../../../packages/contracts/contracts'
import type { TimelineEntry } from '../../../packages/contracts/live'
import { describe, expect, it } from 'vitest'
import {
  chatDelivery,
  chatWaitNotice,
  failureReason,
  optimisticMessage,
  restoredComposer,
  resumesOnSend,
  returnedMessages,
  scheduledWakeup,
  shownWaitNotice,
} from '../src/chat-delivery'
import { secretDraft } from '../src/secret-draft'
import { chat as chatFixture } from './chat-fixture'

function message(id: string, overrides: Partial<ChatMessage> = {}): ChatMessage {
  return {
    revision: '',
    provider: '',
    reasoning: '',
    speed: '',
    attachments: [],
    id,
    chatId: 'chat',
    text: id,
    status: 'queued',
    mode: 'queue',
    model: '',
    createdAt: 1,
    ...overrides,
  }
}

function chat(messages: ChatMessage[], execution: Partial<ConversationExecution> | null = null, paused = false): ChatDetail {
  return chatFixture('chat', {
    title: 'Chat',
    agentId: 'agent',
    agentName: 'Agent',
    paused,
    status: execution?.status ?? 'idle',
    messages,
    execution: execution as ConversationExecution | null,
  })
}

function wakeup(): ChatWakeup {
  return {
    id: 'wake',
    messageId: 'first',
    seconds: 420,
    reason: 'Wait for CI',
    createdAt: 1,
    wakeAt: 420001,
  }
}

const running = {
  chatId: 'chat',
  status: 'running' as const,
  chatExecution: {
    attachments: [],
    messageId: 'first',
    text: 'first',
    recovery: false,
  },
}

describe('chat delivery presentation', () => {
  it('shows the durable wakeup only while the completed conversation waits', () => {
    const detail = chat([], { status: 'succeeded' })
    detail.wakeup = wakeup()
    expect(scheduledWakeup(detail)).toBe(detail.wakeup)
    expect(chatDelivery(detail, []).sending).toEqual([])
    for (const status of ['running', 'queued', 'failed'] as const)
      expect(scheduledWakeup({ ...detail, execution: { ...detail.execution!, status } })).toBeNull()
    expect(scheduledWakeup({ ...detail, paused: true })).toBeNull()
    expect(scheduledWakeup({ ...detail, lifecycle: 'deleted' })).toBeNull()
    expect(scheduledWakeup({ ...detail, wakeup: null })).toBeNull()
  })
  it('keeps follow-ups queued behind a scheduled wait', () => {
    const detail = chat([message('next')], { ...running, status: 'succeeded' })
    detail.wakeup = wakeup()
    expect(chatDelivery(detail, [])).toEqual({ sending: [], queued: [detail.messages[0]] })
    expect(chatDelivery({ ...detail, wakeup: null }, []).sending[0].message.id).toBe('next')
  })
  it('keeps follow-ups editable while a stopped wait still owns the queue', () => {
    const detail = chat([message('next')], { ...running, status: 'cancelled' })
    detail.wakeup = wakeup()
    for (const state of ['stopping', 'environment_lost'] as const) {
      const waitResume = {
        wakeupId: detail.wakeup.id,
        state,
        idleSince: 1,
        requestedAt: 2,
      }
      expect(chatDelivery({ ...detail, waitResume }, [])).toEqual({ sending: [], queued: detail.messages })
      expect(chatDelivery({ ...detail, waitResume: { ...waitResume, wakeupId: 'other' } }, []).sending[0].message.id).toBe('next')
    }
  })
  it('explains a required Claude reconnection without claiming the queued agent has started', () => {
    const detail = chat([message('first', { status: 'sending' })], {
      ...running,
      status: 'queued',
      accountWaitReason: 'Reconnect your Claude Code account in Connections to continue.',
      accountRequired: 'claude',
    })
    expect(chatWaitNotice(detail.execution)).toEqual({ account: 'Claude Code', message: 'Reconnect your Claude Code account in Connections to continue. Your message is saved and will be sent then.' })
    expect(chatDelivery(detail, []).sending[0]).toMatchObject({ label: 'Waiting for a Claude Code account', held: true })
    detail.execution!.status = 'running'
    expect(chatWaitNotice(detail.execution)).toBeNull()
    expect(chatDelivery(detail, []).sending[0]).toEqual({ message: detail.messages[0], label: '' })
  })
  it('preserves other waiting reasons without offering an unrelated reconnection', () => {
    const detail = chat([message('first')], { ...running, status: 'queued', accountWaitReason: 'Waiting for the previous execution to stop before recovery.' })
    expect(chatWaitNotice(detail.execution)).toEqual({ account: null, message: detail.execution!.accountWaitReason })
    expect(chatDelivery(detail, []).sending[0]).toEqual({ message: detail.messages[0], label: '', held: true })
    expect(chatWaitNotice({ ...detail.execution!, accountWaitReason: '' })).toBeNull()
  })
  it('puts the first idle send in the transcript while later messages wait', () => {
    const result = chatDelivery(chat([message('first'), message('next')]), [])
    expect(result.sending.map(item => [item.message.id, item.label])).toEqual([['first', '']])
    expect(result.queued.map(item => item.id)).toEqual(['next'])
  })
  it('keeps a dispatched initial message out of the queue while starting the agent', () => {
    const result = chatDelivery(chat([message('first', { status: 'sending' }), message('next')], running), [])
    expect(result.sending[0].label).toBe('')
    expect(result.queued.map(item => item.id)).toEqual(['next'])
  })
  it('keeps normal follow-ups queued but shows steering delivery in the transcript', () => {
    const result = chatDelivery(chat([message('first', { status: 'delivered' }), message('next'), message('steer', { mode: 'steer', status: 'sending' })], running), [])
    expect(result.sending.map(item => [item.message.id, item.label])).toEqual([['steer', 'Waiting for the agent']])
    expect(result.queued.map(item => item.id)).toEqual(['next'])
  })
  it('does not re-add a send resolved on another device while disconnected', () => {
    for (const status of ['queued', 'sending'] as const) {
      const outgoing = message('s')
      const pending = optimisticMessage(outgoing, chat([message('s', { status })], running))
      expect(pending).toBeNull()
      expect(chatDelivery(chat([], running), [], pending).sending).toEqual([])
    }
  })
  it('retires a local send even when reconnect skips every intermediate row', () => {
    const outgoing = message('s')
    const snapshot = chat([], running)
    expect(optimisticMessage(outgoing, snapshot)).toBe(outgoing)
    const resolved = { ...snapshot, resolvedDeliveryIds: [outgoing.id] }
    expect(optimisticMessage(outgoing, resolved)).toBeNull()
    expect(chatDelivery(resolved, [], outgoing).sending).toEqual([])
  })
  it('leaves a change of coding agent, which stops the turn, to its own card', () => {
    const moving = chat([], { ...running, status: 'queued', cancelRequestedAt: 1 })
    expect(shownWaitNotice(moving)?.message).toContain('Stop requested')
    expect(shownWaitNotice({ ...moving, codingAgentSwitch: { provider: 'claude', error: null, automatic: true } })).toBeNull()
  })
  it('shows Stop even while waiting to fence a disconnected node', () => {
    const stopping = chat([], {
      ...running,
      status: 'queued',
      recoveryPending: true,
      cancelRequestedAt: 1,
    }).execution!
    expect(chatWaitNotice({ ...stopping, nodeState: 'waiting-for-node' })?.message).toContain('Stop requested')
    expect(chatWaitNotice({ ...stopping, accountWaitReason: 'Cairn will retry automatically.' })?.message).toContain('Stop requested')
  })
  it('explains a pending steer until the agent acknowledges it', () => {
    const steer = message('s', { mode: 'steer', status: 'sending' })
    const detail = chat([steer], { ...running, provider: 'claude' })
    expect(chatDelivery(detail, []).sending[0].label).toBe('Waiting for Claude Code')
    expect(chatDelivery(detail, [], null, true).sending[0].label).toContain('subagent')
    expect(chatDelivery(detail, [{ content: { kind: 'userMessage', messageId: 's' } } as TimelineEntry]).sending).toEqual([])
    const offline = { ...detail.execution!, status: 'queued', nodeState: 'waiting-for-node' } as const
    expect(chatWaitNotice(offline)?.message).toContain('automatically')
    const expired = chatWaitNotice({ ...offline, recoveryPending: true, accountWaitReason: 'Time limit reached.' })
    expect(expired?.message).toContain('Time limit reached.')
    expect(expired?.message).not.toContain('retry')
    expect(chatWaitNotice({ ...offline, recoveryPending: true, accountWaitReason: 'Waiting for the previous VM to stop.' })?.message).toContain('automatically')
  })
  it('does not present paused messages as an ongoing send', () => {
    const detail = chat([message('next')], null, true)
    expect(chatDelivery(detail, []).sending).toEqual([])
    expect(chatDelivery(detail, []).queued).toHaveLength(1)
  })
  it('starts the next turn with a message written after a failed or stopped one', () => {
    for (const status of ['failed', 'interrupted', 'cancelled'] as const)
      expect(chatDelivery(chat([message('next')], { status }), []).sending[0].message.id).toBe('next')
  })
  it('moves the next waiting follow-up into the transcript when the previous reply finishes', () => {
    expect(chatDelivery(chat([message('next')], { status: 'succeeded' }), []).sending[0].message.id).toBe('next')
  })
  it('shows an in-flight request before the server snapshot arrives and reconciles by id', () => {
    const outgoing = message('first')
    expect(chatDelivery(null, [], outgoing).sending).toHaveLength(1)
    expect(chatDelivery(chat([message('first', { status: 'sending' })], running), [], outgoing).sending).toHaveLength(1)
    const cards: TimelineEntry[] = [{
      id: 'user:1',
      chatId: 'chat',
      position: 1,
      revision: 1,
      source: 1,
      turn: 0,
      attempt: 0,
      createdAt: 1,
      updatedAt: 1,
      content: {
        kind: 'userMessage',
        text: 'first',
        messageId: 'first',
        sentAt: 1,
        attachments: [],
      },
    }]
    // Either arrival order (card or metadata first) keeps a single visible message.
    expect(chatDelivery(chat([message('first', { status: 'sending' })], running), cards, outgoing).sending).toEqual([])
    expect(chatDelivery(chat([message('first', { status: 'delivered' })], running), [], outgoing).sending).toHaveLength(1)
  })
  it('respects a server-side queue decision if another client started a reply first', () => {
    const outgoing = message('next')
    const result = chatDelivery(chat([outgoing], running), [], outgoing)
    expect(result.sending).toEqual([])
    expect(result.queued).toHaveLength(1)
  })
  it('does not skip an earlier pending question answer when choosing the next send', () => {
    const answer = message('answer', { questionId: 'question' })
    const result = chatDelivery(chat([answer, message('next')]), [])
    expect(result.sending).toEqual([])
    expect(result.queued.map(item => item.id)).toEqual(['next'])
  })
  it('keeps a paused answer waiting with its queue actions', () => {
    const answer = message('answer', { questionId: 'question', mode: 'steer' })
    const result = chatDelivery(chat([answer], null, true), [])
    expect(result.sending).toEqual([])
    expect(result.queued.map(item => item.id)).toEqual(['answer'])
  })
  it('leaves question answers in their dedicated UI, including private answers', () => {
    const answer = message('answer', {
      questionId: 'private',
      text: 'sensitive answer',
      mode: 'steer',
      status: 'sending',
    })
    expect(chatDelivery(chat([answer], running), [])).toEqual({ sending: [], queued: [] })
  })
})

describe('returned messages', () => {
  const returned = [
    message('plan', {
      status: 'cancelled',
      returnedTo: 'alice',
      plan: true,
      provider: 'claude',
      model: 'opus',
      reasoning: 'high',
      speed: 'priority',
      createdAt: 1,
    }),
    message('follow-up', { status: 'cancelled', returnedTo: 'alice', createdAt: 2 }),
  ]

  it('belong only to the person they went back to, once', () => {
    const detail = chat([...returned, message('other', { status: 'cancelled', returnedTo: 'bob' }), message('deleted', { status: 'cancelled' })], { status: 'failed' })
    expect(returnedMessages(detail, 'alice').map(item => item.id)).toEqual(['plan', 'follow-up'])
    expect(returnedMessages(detail, 'alice', new Set(['plan'])).map(item => item.id)).toEqual(['follow-up'])
    expect(returnedMessages(detail, '')).toEqual([])
  })

  it('come back ahead of the draft with their plan request and agent choices', () => {
    expect(restoredComposer(returned, ' my draft ')).toMatchObject({
      text: 'plan\n\nfollow-up\n\nmy draft',
      provider: 'claude',
      model: 'opus',
      reasoning: 'high',
      speed: 'priority',
      plan: true,
    })
    expect(restoredComposer(returned, 'plan\n\nfollow-up').text).toBe('plan\n\nfollow-up')
    // Only whole blocks count: a short message inside another word still comes back.
    expect(restoredComposer([message('ok', { text: 'ok' })], 'Tokens look wrong').text).toBe('ok\n\nTokens look wrong')
  })

  it('redacts individual returned messages once and keeps prior draft reviews independent', () => {
    const privacy = secretDraft(() => {})
    const partial = '-----BEGIN PRIVATE KEY-----'
    const example = 'ghp_0123456789abcdefghij'
    const items = [message('first', { text: partial }), message('second', { text: example })]
    privacy.draft.value = `draft ${example}`
    const restore = (messages: ChatMessage[]) => {
      privacy.draft.value = restoredComposer(messages, privacy.draft.value, undefined, privacy.returnedText).text
    }

    restore(items)
    const saved = privacy.draft.value
    expect(saved).toMatch(/^⟦hidden \d+⟧\n\n⟦hidden \d+⟧\n\ndraft ⟦hidden 1⟧$/)
    expect(privacy.detections.value).toHaveLength(3)
    privacy.restore(saved)
    restore(items)
    expect(privacy.draft.value).toBe(saved)
    expect(privacy.detections.value).toHaveLength(0)
    restore([message('third', { text: example })])
    expect(privacy.reviewItems.value).toHaveLength(4)
    expect(privacy.detections.value).toHaveLength(1)
  })

  it('restores a reused upload only once when both messages return together', () => {
    const shared = {
      id: 'shared',
      kind: 'file' as const,
      name: 'file.txt',
      mediaType: 'text/plain',
      chatId: 'chat',
      size: 2,
      digest: '',
      createdAt: 1,
    }
    const other = { ...shared, id: 'other' }
    const messages = [message('first', { attachments: [shared, other] }), message('second', { attachments: [{ ...shared }] })]
    expect(restoredComposer(messages, '').attachments).toEqual([shared, other])
  })

  it('recognize a whole multi-paragraph return on reload without matching partial paragraphs', () => {
    const text = 'First paragraph.\n\nSecond paragraph.'
    const messages = [returned[0]!, message('long', { text })]
    const saved = restoredComposer(messages, 'draft').text
    expect(saved).toBe(`plan\n\n${text}\n\ndraft`)
    expect(restoredComposer(messages, saved).text).toBe(saved)
    const partial = `${text} More detail.`
    expect(restoredComposer(messages.slice(1), partial).text).toBe(`${text}\n\n${partial}`)
  })

  it('bring a goal back as a command, ahead of everything else', () => {
    const goal = {
      objective: 'follow-up',
      status: 'paused',
      note: null,
      turns: 0,
      maxTurns: 50,
      createdAt: 1,
      updatedAt: 1,
    } as const
    expect(restoredComposer(returned, 'my draft', goal).text).toBe('/goal follow-up\n\nplan\n\nmy draft')
    expect(restoredComposer(returned.slice(1), '/goal follow-up', goal).text).toBe('/goal follow-up')
    expect(restoredComposer(returned.slice(1), '', { ...goal, objective: 'Another goal' }).text).toBe('follow-up')
  })

  it('let the next message resume only an empty queue paused by a Stop or failure', () => {
    for (const status of ['failed', 'interrupted', 'cancelled'] as const)
      expect(resumesOnSend(chat([], { status }, true), 0)).toBe(true)
    expect(resumesOnSend(chat([], { status: 'failed' }, true), 1)).toBe(false)
    expect(resumesOnSend(chat([], { status: 'succeeded' }, true), 0)).toBe(false)
    // A Stop still settling: the run has not ended yet.
    expect(resumesOnSend(chat([], { status: 'running', cancelRequestedAt: 1 }, true), 0)).toBe(true)
    // Its own message still starting may be held: Resume then replays it first.
    const starting = {
      status: 'running' as const,
      cancelRequestedAt: 1,
      chatExecution: {
        attachments: [],
        messageId: 'first',
        recovery: false,
        text: 'first',
      },
    }
    expect(resumesOnSend(chat([message('first', { status: 'sending' })], starting, true), 0)).toBe(false)
    // So does steering the stopping turn already claimed.
    expect(resumesOnSend(chat([message('steer', { status: 'sending', mode: 'steer' })], starting, true), 0)).toBe(false)
    expect(resumesOnSend(chat([], { status: 'failed' }, false), 0)).toBe(false)
  })
})

describe('failure reasons', () => {
  const reason = 'Process exited with status 1.'
  it('ask to resume a queue that holds messages behind a pause', () => {
    const held = chat([message('held')], { status: 'failed' }, true)
    expect(failureReason(held, reason)).toBe('Process exited with status 1. Resume the queue to continue.')
    expect(failureReason(held, 'The response stopped before finishing. Send a message to continue.')).toBe('The response stopped before finishing. Resume the queue to continue.')
    expect(failureReason(chat([], { status: 'failed' }, true), reason)).toBe(reason)
    expect(failureReason(chat([message('next')], { status: 'failed' }), reason)).toBe(reason)
    // Someone without access to the agent is told nothing to do.
    expect(failureReason(held, reason, true)).toBe(reason)
  })
})

it('holds the first message through disk admission retries without hiding a stop or account wait', () => {
  const diskWait = { checking: false, nodeName: 'Titan', shortfallGb: '2.15' }
  const run = chat([], {
    status: 'queued',
    diskWait,
    chatExecution: {
      messageId: 'm',
      attachments: [],
      text: '',
      recovery: false,
    },
  }).execution!
  expect(chatWaitNotice({ ...run, diskWait: { ...diskWait, checking: true } })?.message).toBe('Checking disk space…')
  for (const status of ['queued', 'running', 'queued'] as const) {
    const current = { ...run, status }
    expect(chatWaitNotice(current)?.message).toBe('Waiting for disk space')
    expect(chatDelivery(chat([message('m')], current), []).sending[0]?.held).toBe(true)
  }

  expect(chatWaitNotice({ ...run, status: 'running', diskWait: undefined })).toBeNull()
  expect(chatWaitNotice({ ...run, status: 'failed' })).toBeNull()
  expect(chatWaitNotice({ ...run, cancelRequestedAt: 1 })?.message).toContain('Stop requested')
  expect(chatWaitNotice({ ...run, accountRequired: 'codex', accountWaitReason: 'Connect.' })?.account).toBe('Codex')
})
