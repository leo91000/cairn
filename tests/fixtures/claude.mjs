#!/usr/bin/env node
// Synthetic official-CLI protocol fixture. Never connects to a model provider.
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import {
  appendFileSync,
  closeSync,
  constants,
  existsSync,
  mkdirSync,
  openSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
  writeSync,
} from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { askCairn } from './cairn-questions.mjs'

const home = process.env.CLAUDE_CONFIG_DIR
if (!home)
  throw new Error('Missing isolated fixture home')
mkdirSync(home, { recursive: true })
// The release the init event reports: side questions were qualified on 2.1.308.
const version = existsSync(path.join(home, 'fixture-claude-2.1.280')) ? '2.1.280' : '2.1.308'
const auth = path.join(process.env.CLAUDE_SECURESTORAGE_CONFIG_DIR || home, '.credentials.json')
const args = process.argv.slice(2)
const out = value => process.stdout.write(`${JSON.stringify(value)}\n`)
const lines = createInterface({ input: process.stdin })
if (args[0] === 'auth') {
  if (args[1] === 'status') {
    let email = 'claude-fixture@example.test'
    try {
      email = JSON.parse(readFileSync(auth, 'utf8')).fixtureEmail ?? email
    }
    catch {}

    out({
      loggedIn: existsSync(auth),
      email,
      subscriptionType: 'max',
      authMethod: 'oauth_token',
      accessToken: 'never-return-this-secret',
    })
    process.exit(existsSync(auth) ? 0 : 1)
  }

  if (args[1] === 'logout') {
    rmSync(auth, { force: true })
    process.exit(0)
  }

  process.stdout.write('Open https://claude.com/oauth/authorize?fixture=1\nPaste code here if prompted > ')
  lines.on('line', (code) => {
    // `fixture-code:<email>` signs in another synthetic identity.
    const match = /^fixture-code(?::(.+))?$/.exec(code)
    if (!match) {
      process.stderr.write('never-return-this-secret')
      process.exit(1)
    }

    writeFileSync(auth, 'connected')
    writeFileSync(path.join(home, '.credentials.json'), JSON.stringify({
      fixtureEmail: match[1],
      claudeAiOauth: {
        accessToken: 'fixture-access',
        refreshToken: 'fixture-refresh',
        expiresAt: Date.now() + 3600000,
        scopes: ['user:profile', 'user:inference'],
        subscriptionType: 'max',
      },
    }))
    process.exit(0)
  })
}
else {
  if (!existsSync(auth) && !args.includes('--no-session-persistence')) {
    out({
      type: 'result',
      subtype: 'error_during_execution',
      is_error: true,
      result: 'Not logged in',
    })
    process.exit(1)
  }

  // Like Claude Code 2.1.358: a start it refuses ends with a result that carries its
  // cause in `errors`, without a `result` text or an init event. It does not read its
  // input meanwhile, so messages larger than the pipe are still being written.
  const startupFailure = path.join(home, 'fixture-startup-failure.json')
  if (existsSync(startupFailure)) {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 200)
    const { fixtureStderr = '', ...result } = JSON.parse(readFileSync(startupFailure, 'utf8'))
    writeSync(2, fixtureStderr)
    out(result)
    process.exit(1)
  }

  const session = '70f5e7a1-8d65-4f5f-a545-af6ee8c0e1ab'
  const log = path.join(home, 'invocations.jsonl')
  const seenFile = path.join(home, 'seen-message-ids.json')
  const seen = new Set(args.includes('--resume') && existsSync(seenFile) ? JSON.parse(readFileSync(seenFile, 'utf8')) : [])
  const instructionsFile = args.indexOf('--append-system-prompt-file')
  const instructions = instructionsFile >= 0
    ? readFileSync(args[instructionsFile + 1], 'utf8')
    : args[args.indexOf('--append-system-prompt') + 1]
  const instructionsMode = instructionsFile >= 0
    ? statSync(args[instructionsFile + 1]).mode & 0o777
    : undefined
  const backgroundTasksDisabled = process.env.CLAUDE_CODE_DISABLE_BACKGROUND_TASKS
  appendFileSync(log, `${JSON.stringify({
    args,
    instructions,
    instructionsMode,
    backgroundTasksDisabled,
  })}\n`)
  out({
    type: 'system',
    subtype: 'init',
    session_id: session,
    claude_code_version: version,
  })
  let question
  let planRequests
  let planCorrelation
  let planReceiptChildren = false
  let pendingProposalSteer
  let serial = 0
  const sides = new Map()
  let hanging = false
  // The first message of a reply that keeps working until a steering message arrives.
  let working
  let blockedControlTurn
  let sideCompaction
  // Like Claude Code 2.1.280: the last response's prompt (cached or not) is the context,
  // and a local estimate stands in before the first response or after `/compact`.
  let lastUsage = null
  // The transcript's local estimate shrinks once compacted.
  let estimate = 18000
  let compacted = false
  const contextReport = () => ({
    totalTokens: lastUsage ? lastUsage.input_tokens + lastUsage.cache_creation_input_tokens + lastUsage.cache_read_input_tokens : estimate,
    maxTokens: 200000,
    rawMaxTokens: 200000,
    percentage: 9,
    apiUsage: lastUsage,
  })
  const complete = (text = 'Claude fixture completed', thinking = false, correlation = {}) => {
    const id = `assistant-${process.pid}-${++serial}`
    lastUsage = {
      input_tokens: 200 * serial,
      cache_creation_input_tokens: 2000,
      cache_read_input_tokens: 40000,
      output_tokens: 7,
    }
    const usage = { ...lastUsage, output_tokens: 1 }
    out({ type: 'stream_event', event: { type: 'message_start', message: { id } } })
    // Like Claude Code, stream real block indexes but emit one assistant event per block.
    if (thinking) {
      out({ type: 'stream_event', event: { type: 'content_block_start', index: 0, content_block: { type: 'thinking', thinking: '' } } })
      out({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'thinking_delta', thinking: 'Fixture' } } })
      out({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'thinking_delta', thinking: ' reasoning' } } })
      out({ type: 'assistant', message: { id, content: [{ type: 'thinking', thinking: 'Fixture reasoning' }], usage } })
    }

    const index = thinking ? 1 : 0
    out({ type: 'stream_event', event: { type: 'content_block_start', index, content_block: { type: 'text', text: '' } } })
    out({ type: 'stream_event', event: { type: 'content_block_delta', index, delta: { type: 'text_delta', text } } })
    out({ type: 'assistant', message: { id, content: [{ type: 'text', text }], usage } })
    out({
      type: 'result',
      subtype: 'success',
      is_error: false,
      result: text,
      session_id: session,
      ...correlation,
    })
  }

  const completeProposalAfterSteer = () => {
    if (!pendingProposalSteer?.controlAnswered || !pendingProposalSteer.steeringUuid || pendingProposalSteer.completed)
      return

    pendingProposalSteer.completed = true
    out({
      type: 'user',
      message: {
        role: 'user',
        content: [{
          type: 'tool_result',
          tool_use_id: 'proposal-exit-tool',
          content: 'Stay in plan mode',
          is_error: true,
        }],
      },
    })
    complete('Plan ready for review', false, {
      user_message_uuids: [pendingProposalSteer.initialUuid, pendingProposalSteer.steeringUuid],
    })
  }

  // Linux adapter regression: an open control pipe that cannot accept a frame.
  // Its final main result uses a separate file gate, independent of that pipe.
  const blockSideControl = () => {
    const reader = openSync('/proc/self/fd/0', constants.O_RDONLY | constants.O_NONBLOCK)
    const writer = openSync('/proc/self/fd/0', constants.O_WRONLY | constants.O_NONBLOCK)
    process.once('exit', () => closeSync(reader))
    lines.close()
    process.stdin.destroy()
    setImmediate(() => {
      let filled = 0
      for (const size of [4096, 1]) {
        const bytes = Buffer.alloc(size, 'x')
        for (;;) {
          try {
            filled += writeSync(writer, bytes)
          }
          catch (error) {
            if (error.code !== 'EAGAIN')
              throw error
            break
          }
        }
      }

      writeFileSync(path.join(home, 'control-pipe-full'), String(filled))
      out({ type: 'assistant', message: { id: 'side-control-full', content: [{ type: 'text', text: 'Fixture control pipe full' }] } })
      let released = false
      // Keep the unread pipe open after the result until the adapter stops us.
      setInterval(() => {
        if (released || !existsSync(path.join(home, 'release-main-result')))
          return
        released = true
        closeSync(writer)
        complete('Main finished with a full control pipe', false, { user_message_uuid: blockedControlTurn })
      }, 10)
    })
  }

  lines.on('line', (line) => {
    const value = JSON.parse(line)
    if (value.type === 'user')
      appendFileSync(path.join(home, 'user-messages.jsonl'), `${JSON.stringify(value)}\n`)
    if (value.type === 'control_cancel_request') {
      appendFileSync(path.join(home, 'side-cancellations.jsonl'), `${JSON.stringify(value)}\n`)
      if (sides.has(value.request_id)) {
        const pending = sides.get(value.request_id)
        if (pending)
          clearTimeout(pending)
        sides.delete(value.request_id)
        out({ type: 'control_response', response: { subtype: 'error', request_id: value.request_id, error: 'Side question cancelled' } })
      }

      return
    }

    if (value.type === 'control_request' && value.request.subtype === 'side_question') {
      if (sideCompaction?.active)
        writeFileSync(path.join(home, 'side-during-compaction'), 'received a native side request while compacting')
      // Like Claude Code 2.1.308: answered beside the turn, never written to the transcript.
      appendFileSync(path.join(home, 'side-questions.jsonl'), `${JSON.stringify(value)}\n`)
      out({
        type: 'system',
        subtype: 'control_request_progress',
        request_id: value.request_id,
        status: 'started',
      })
      const asked = value.request.question
      if (asked.includes('fixture:side-fill-control')) {
        sides.set(value.request_id, null)
        if (sides.size === 3)
          blockSideControl()
        return
      }

      // Withdrawal journeys control completion through cancellation, not a timer.
      if (asked.includes('fixture:side-pending')) {
        sides.set(value.request_id, null)
        return
      }

      const delay = asked.includes('fixture:side-slow') ? 3000 : 200
      if (asked.includes('fixture:side-close-input'))
        process.stdin.destroy()
      sides.set(value.request_id, setTimeout(() => {
        sides.delete(value.request_id)
        if (asked.includes('fixture:side-huge-error')) {
          out({ type: 'control_response', response: { subtype: 'error', request_id: value.request_id, error: `${'x'.repeat(998)}SECRET_TOKEN_${'\u0001'.repeat(350000)}` } })
          return
        }

        // Claude Code 2.1.308 denies tools and returns its own explanation as a synthetic answer.
        const response = asked.includes('fixture:side-fail')
          ? { response: null, synthetic: false }
          : asked.includes('fixture:side-tool')
            ? { response: '(The model tried to call Bash instead of answering directly. Try rephrasing or ask in the main conversation.)', synthetic: true }
            : asked.includes('fixture:side-secret')
              ? { response: '(fixture-secret)', synthetic: true }
              : asked.includes('fixture:side-huge-answer')
                ? { response: `${'x'.repeat(19998)}SECRET_TOKEN_${'\u0001'.repeat(350000)}`, synthetic: false }
                : { response: `Side answer: ${asked}`, synthetic: false }
        out({ type: 'control_response', response: { subtype: 'success', request_id: value.request_id, response } })
      }, delay))
      return
    }

    if (value.type === 'control_request') {
      if (value.request.subtype === 'get_context_usage') {
        appendFileSync(path.join(home, 'context-requests.jsonl'), `${JSON.stringify(value.request)}\n`)
        if (compacted && existsSync(path.join(home, 'fixture-context-unanswered')))
          return
        out({ type: 'control_response', response: { subtype: 'success', request_id: value.request_id, response: contextReport() } })
        return
      }

      if (value.request.subtype === 'get_usage') {
        appendFileSync(path.join(home, 'usage-requests.jsonl'), `${JSON.stringify(value.request)}\n`)
        const custom = path.join(home, 'fixture-usage.json')
        const response = existsSync(custom)
          ? JSON.parse(readFileSync(custom, 'utf8'))
          : {
              rate_limits_available: true,
              rate_limits: {
                five_hour: { utilization: 25, resets_at: '2030-01-01T12:00:00Z' },
                seven_day: { utilization: 60, resets_at: '2030-01-07T12:00:00Z' },
                seven_day_sonnet: { utilization: 10, resets_at: '2030-01-07T12:00:00Z' },
              },
              accessToken: 'never-return-this-secret',
            }
        if (response.fixtureError)
          out({ type: 'control_response', response: { subtype: 'error', request_id: value.request_id, error: 'never-return-this-secret' } })
        else
          out({ type: 'control_response', response: { subtype: 'success', request_id: value.request_id, response } })
        return
      }

      out({
        type: 'control_response',
        response: {
          subtype: 'success',
          request_id: value.request_id,
          response: {
            models: [{
              value: 'sonnet',
              resolvedModel: 'claude-sonnet-fixture',
              displayName: 'Sonnet',
              description: 'Balanced Claude model',
              supportedEffortLevels: ['low', 'medium', 'high'],
            }, {
              value: 'opus',
              resolvedModel: 'claude-opus-fixture',
              displayName: 'Opus',
              description: 'Deep reasoning',
              supportedEffortLevels: ['low', 'medium', 'high', 'max'],
            }, {
              value: 'default',
              resolvedModel: 'claude-opus-fixture[1m]',
              displayName: 'Default (recommended)',
              description: 'Opus with 1M context · Best for everyday tasks',
              supportedEffortLevels: ['low', 'medium', 'high'],
            }],
          },
        },
      })
      // Like the official CLI, cache the account catalog with each model's default effort just
      // after answering.
      setTimeout(() => {
        mkdirSync(path.join(home, 'cache/model-catalog'), { recursive: true })
        writeFileSync(path.join(home, 'cache/model-catalog/fixture.json'), JSON.stringify({
          version: 2,
          fetchedAt: Date.now(),
          catalog: {
            config: {
              models: [
                { id: 'claude-sonnet-fixture', name: 'Sonnet Fixture', thinking: { effort_options: [{ id: 'low' }, { id: 'medium' }, { id: 'high', badge: { message: 'Default' } }] } },
                { id: 'claude-opus-fixture', name: 'Opus Fixture', thinking: { effort_options: [{ id: 'low' }, { id: 'medium', badge: { message: 'Default' } }, { id: 'high' }, { id: 'max' }] } },
              ],
            },
          },
        }))
      }, 300)
      return
    }

    if (value.type === 'control_response') {
      const requestId = value.response.request_id
      if (pendingProposalSteer && requestId === 'proposal-exit') {
        pendingProposalSteer.controlAnswered = true
        completeProposalAfterSteer()
        return
      }

      if (planRequests?.has(requestId)) {
        appendFileSync(path.join(home, 'plan-responses.jsonl'), `${JSON.stringify({ id: requestId, ...value.response.response })}\n`)
        planRequests.delete(requestId)
        if (planRequests.size === 0) {
          const response = JSON.parse(readFileSync(path.join(home, 'plan-responses.jsonl'), 'utf8').trim().split('\n').find(line => line.includes('"exit-plan"')))
          out({
            type: 'user',
            message: {
              role: 'user',
              content: [{
                type: 'tool_result',
                tool_use_id: 'exit-plan-tool',
                content: response.message,
                is_error: true,
              }],
            },
          })
          if (planReceiptChildren) {
            // A valid plan-only completion has no ordinary assistant summary.
            out({
              type: 'result',
              subtype: 'success',
              is_error: false,
              result: '',
              session_id: session,
              ...planCorrelation,
            })
          }
          else {
            complete('Plan ready for review', false, planCorrelation)
          }
        }

        return
      }

      if (question) {
        writeFileSync(path.join(home, 'question-response.json'), JSON.stringify(value))
        complete('Question answered')
        question = false
      }

      return
    }

    if (value.type !== 'user')
      return
    const transcripts = path.join(home, 'projects', 'fixture')
    const transcribe = (entry) => {
      mkdirSync(transcripts, { recursive: true })
      appendFileSync(path.join(transcripts, `${session}.jsonl`), `${JSON.stringify({ ...entry, sessionId: session, isSidechain: false })}\n`)
    }

    // Like Claude Code 2.1.358: input taken during a turn is saved as an attachment,
    // and a resumed session does not recognize its UUID as a duplicate.
    if (hanging) {
      appendFileSync(path.join(home, 'inputs.jsonl'), `${JSON.stringify(value)}\n`)
      transcribe({
        type: 'attachment',
        uuid: randomUUID(),
        attachment: { type: 'queued_command', prompt: value.message.content, source_uuid: value.uuid },
      })
      out(value)
      return
    }

    // The real CLI replays duplicate UUIDs without starting a new model turn.
    if (seen.has(value.uuid)) {
      out(value)
      return
    }

    seen.add(value.uuid)
    writeFileSync(seenFile, JSON.stringify([...seen]))
    appendFileSync(path.join(home, 'inputs.jsonl'), `${JSON.stringify(value)}\n`)
    // Like Claude Code 2.1.358: the session transcript keeps the submitted UUID.
    transcribe(value)
    const prompt = value.message.content.filter(b => b.type === 'text').map(b => b.text).join('\n')
    const correlation = { user_message_uuid: value.uuid }
    if (prompt.startsWith('fixture:side-autocompact')) {
      sideCompaction = { failed: prompt.includes('failure'), active: true, uuids: [value.uuid] }
      out(value)
      out({
        type: 'system',
        subtype: 'status',
        status: 'compacting',
        session_id: session,
      })
      return
    }

    if (prompt === 'fixture:release-side-compaction' && sideCompaction?.active) {
      sideCompaction.uuids.push(value.uuid)
      out(value)
      if (sideCompaction.failed) {
        out({
          type: 'system',
          subtype: 'status',
          compact_result: 'failed',
          session_id: session,
        })
      }
      else {
        compacted = true
        out({
          type: 'system',
          subtype: 'compact_boundary',
          session_id: session,
          compact_metadata: { trigger: 'auto', pre_tokens: 167500, post_tokens: 9100 },
        })
      }

      sideCompaction.active = false
      // Keep the main turn open until a further steering message, so a deferred
      // side request can answer after the compaction finishes.
      return
    }

    if (prompt === 'fixture:finish-side-compaction' && sideCompaction && !sideCompaction.active) {
      complete('Finished after side compaction', false, { user_message_uuids: [...sideCompaction.uuids, value.uuid] })
      sideCompaction = undefined
      return
    }

    if (prompt.includes('fixture:close-before-side'))
      process.stdin.destroy()
    if (prompt.includes('fixture:side-block-control')) {
      blockedControlTurn = value.uuid
      blockSideControl()
      return
    }

    if (prompt.includes('fixture:side-block-after-asks')) {
      blockedControlTurn = value.uuid
      out({ type: 'assistant', message: { id: 'side-control-ready', content: [{ type: 'text', text: 'Fixture ready for side controls' }] } })
      return
    }

    if (working) {
      const first = working
      working = undefined
      complete('Finished after steering', false, { user_message_uuids: [first, value.uuid], user_message_uuid: value.uuid })
      return
    }

    if (prompt.includes('fixture:side-before-reply')) {
      working = value.uuid
      return
    }

    if (prompt === 'fixture:subagent-unprojected-tools' || prompt === 'fixture:wait-result:stopped') {
      out(value)
      const child = (id, content, parent) => {
        out({
          type: 'assistant',
          parent_tool_use_id: parent,
          message: {
            id: `agent-${id}`,
            content: [{
              type: 'tool_use',
              id,
              name: 'Agent',
              input: { description: id },
            }],
          },
        })
        out({
          type: 'system',
          subtype: 'task_started',
          task_id: `task-${id}`,
          tool_use_id: id,
          run_id: '001',
        })
        out({
          type: 'user',
          message: { content: [{ type: 'tool_result', tool_use_id: id, content: 'Launched' }] },
          tool_use_result: { status: 'async_launched' },
        })
        out({ type: 'assistant', parent_tool_use_id: id, message: { id: `work-${id}`, content: [content] } })
      }

      child('search-child', {
        type: 'server_tool_use',
        id: 'srvtoolu_child',
        name: 'web_search',
        input: {},
      })
      child('nested-child', {
        type: 'tool_use',
        id: 'nested-todo',
        name: 'TodoWrite',
        input: { todos: [] },
      }, 'search-child')
      child('todo-child', {
        type: 'tool_use',
        id: 'todo-call',
        name: 'TodoWrite',
        input: { todos: [] },
      })
      for (const id of ['search-child', 'todo-child']) {
        out({
          type: 'system',
          subtype: 'task_notification',
          task_id: `task-${id}`,
          tool_use_id: id,
          run_id: '001',
          status: 'stopped',
        })
        if (id === 'search-child') {
          out({
            type: 'system',
            subtype: 'task_progress',
            task_id: 'task-nested-child',
            tool_use_id: 'nested-child',
            run_id: '001',
            description: 'Late nested progress',
          })
        }
      }

      if (prompt === 'fixture:subagent-unprojected-tools') {
        complete('The children stopped', false, correlation)
        return
      }
    }

    if (prompt === 'fixture:foreground-child-tool-result') {
      out(value)
      const id = 'foreground-child'
      out({
        type: 'assistant',
        message: {
          id: 'foreground-start',
          content: [{
            type: 'tool_use',
            id,
            name: 'Agent',
            input: { description: 'Foreground child' },
          }],
        },
      })
      out({
        type: 'system',
        subtype: 'task_notification',
        task_id: 'foreground-task',
        tool_use_id: id,
        status: 'stopped',
      })
      out({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: id, content: 'Stopped' }] } })
      complete('The foreground call settled', false, correlation)
      return
    }

    if (prompt === 'fixture:replayed-reply') {
      out(value)
      const id = 'replayed-provider-message'
      const body = { type: 'text', text: 'Repeated reply block' }
      const frame = { type: 'assistant', message: { id, content: [body] } }
      out(frame)
      out(frame)
      out(frame)
      const distinct = {
        type: 'assistant',
        parent_tool_use_id: 'text-only-child',
        message: {
          id: 'two-provider-blocks',
          content: [
            { type: 'text', text: 'Identical but distinct' },
            { type: 'text', text: 'Identical but distinct' },
          ],
        },
      }
      out(distinct)
      out(distinct)
      const separate = {
        type: 'assistant',
        parent_tool_use_id: 'text-only-child',
        message: { id: 'separate-provider-blocks', content: [{ type: 'text', text: 'Separate identified blocks' }] },
      }
      const first = { ...separate, uuid: '10000000-0000-4000-8000-000000000001' }
      const second = { ...separate, uuid: '10000000-0000-4000-8000-000000000002' }
      out(first)
      out(second)
      out(first)
      out(second)
      const partial = 'replayed-partial-message'
      const stream = event => out({ type: 'stream_event', event })
      for (let attempt = 0; attempt < 3; attempt++) {
        stream({ type: 'message_start', message: { id: partial } })
        stream({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } })
        stream({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'Partial reply' } })
      }

      stream({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: ' continues' } })
      const tool = {
        type: 'tool_use',
        id: 'replayed-tool',
        name: 'Bash',
        input: {},
      }
      for (let attempt = 0; attempt < 3; attempt++) {
        stream({ type: 'message_start', message: { id: 'replayed-tool-message' } })
        stream({ type: 'content_block_start', index: 0, content_block: tool })
        stream({ type: 'content_block_stop', index: 0 })
        stream({ type: 'message_stop' })
      }

      complete('This different reply completes the turn', false, correlation)
      return
    }

    if (prompt === 'fixture:wait-steering') {
      question = value.uuid
      out(value)
      return
    }

    if (prompt.startsWith('fixture:wait-result:')) {
      const mode = prompt.split(':').at(-1)
      const name = mode === 'other' ? 'mcp__other__wait_for' : 'mcp__cairn_workspace__wait_for'
      const parent = mode === 'child' ? { parent_tool_use_id: 'agent' } : {}
      const call = {
        type: 'tool_use',
        id: 'wait',
        name,
        input: {},
      }
      const calls = [call]
      if (mode === 'child-ready') {
        calls.push({
          type: 'tool_use',
          id: 'worker',
          name: 'Agent',
          input: { description: 'Check build' },
        })
      }

      if (mode === 'parallel') {
        calls.push({
          type: 'tool_use',
          id: 'parallel',
          name: 'Bash',
          input: { command: 'echo done' },
        })
      }

      if (mode === 'server') {
        calls.push({
          type: 'server_tool_use',
          id: 'search',
          name: 'web_search',
          input: {},
        })
      }

      const replay = mode === 'replay' || mode === 'overlap'
      const remaining = mode === 'overlap' ? [{ task_id: 'second' }] : []
      if (mode === 'notification' || replay)
        out({ type: 'system', subtype: 'background_tasks_changed', tasks: [{ task_id: 'build' }, ...remaining] })
      if (mode === 'separate') {
        out({
          type: 'result',
          subtype: 'success',
          result: '',
          user_message_uuid: question,
        })
      }

      if (!['unacknowledged', 'stopped', 'during'].includes(mode))
        out(value)
      if (replay) {
        out({
          type: 'result',
          subtype: 'success',
          result: '',
          ...correlation,
        })
        out({ type: 'system', subtype: 'background_tasks_changed', tasks: remaining })
        out({ type: 'user', origin: { kind: 'task-notification' }, message: { content: [] } })
      }

      if (mode !== 'steered')
        out({ type: 'assistant', ...parent, message: { id: 'calls', content: calls } })
      if (mode === 'in-flight') {
        question = value.uuid
        return
      }

      if (mode === 'overlap')
        out({ type: 'system', subtype: 'background_tasks_changed', tasks: [] })
      if (mode === 'during')
        out(value)
      const wakeup = {
        id: 'saved-wait',
        messageId: mode === 'stale' ? 'previous' : 'original',
        reason: 'Build',
        createdAt: 1000,
        seconds: 10,
        wakeAt: 11000,
      }
      const result = mode === 'ready' ? { deferred: false, observation: { state: 'completed' } } : { deferred: true, wakeup }
      const text = JSON.stringify(result)
      const content = mode === 'blocks' ? [{ type: 'text', text }] : text
      const block = {
        type: 'tool_result',
        tool_use_id: 'wait',
        content,
        is_error: mode === 'error',
      }
      out({ type: 'user', ...parent, message: { content: [block] } })
      if (mode === 'parallel')
        out({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'parallel', content: 'done' }] } })

      if (mode === 'server') {
        const result = { type: 'web_search_tool_result', tool_use_id: 'search', content: [] }
        out({ type: 'assistant', message: { id: 'search-result', content: [result] } })
      }

      if (mode === 'child-ready') {
        const child = { parent_tool_use_id: 'worker' }
        const check = { ...call, id: 'child-wait' }
        const ready = JSON.stringify({ deferred: false, observation: { state: 'completed' } })
        out({ type: 'assistant', ...child, message: { id: 'check', content: [check] } })
        out({ type: 'user', ...child, message: { content: [{ type: 'tool_result', tool_use_id: check.id, content: ready }] } })
        out({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'worker', content: 'Finished' }] } })
      }

      if (mode === 'overlap') {
        // The first task's native response also precedes the second echo.
        out({ type: 'result', subtype: 'success', origin: { kind: 'task-notification' } })
        out({ type: 'user', origin: { kind: 'task-notification' }, message: { content: [] } })
        complete('Continued after the call', false, { origin: { kind: 'task-notification' } })
        return
      }

      if (mode === 'replay')
        return
      if (mode === 'notification') {
        out({ type: 'system', subtype: 'background_tasks_changed', tasks: [] })
        out({ type: 'result', subtype: 'success', origin: { kind: 'task-notification' } })
        return
      }

      // A model that ignores the instruction to end this turn.
      if (mode === 'during' || mode === 'before' || mode === 'steered')
        correlation.user_message_uuids = [question, value.uuid]
      complete('Continued after the call', false, correlation)
      return
    }

    if (prompt === 'fixture:blocked-wait') {
      out(value)
      const afterMarker = (marker, callback) => {
        if (existsSync(path.join(process.cwd(), marker)))
          callback()
        else
          setTimeout(afterMarker, 20, marker, callback)
      }

      const report = () => {
        const id = `assistant-${process.pid}-${++serial}`
        const text = 'The measurement finished and its checks passed.'
        out({ type: 'assistant', message: { id, content: [{ type: 'text', text }] } })
        afterMarker('start-provider-tool-input', () => {
          const id = `assistant-${process.pid}-${++serial}`
          out({ type: 'stream_event', event: { type: 'message_start', message: { id } } })
          out({
            type: 'stream_event',
            event: {
              type: 'content_block_start',
              index: 0,
              content_block: {
                type: 'tool_use',
                id: 'tool-fixture',
                name: 'Bash',
                input: {},
              },
            },
          })
          out({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: '{"command":"partial-argument-fixture' } } })
          afterMarker('stop-provider-tool-input', () => {
            out({ type: 'stream_event', event: { type: 'content_block_stop', index: 0 } })
            out({ type: 'stream_event', event: { type: 'message_stop' } })
          })
        })
        afterMarker('start-provider-todo', () => {
          const tool = {
            type: 'tool_use',
            id: 'tool-todo-fixture',
            name: 'TodoWrite',
            input: { todos: [] },
          }
          out({ type: 'assistant', message: { id: 'todo-message', content: [tool] } })
          afterMarker('stop-provider-todo', () => {
            out({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: tool.id, content: 'Updated' }] } })
          })
        })
        afterMarker('start-provider-server-tool', () => {
          const id = 'server-tool-message'
          const tool = {
            type: 'server_tool_use',
            id: 'srvtoolu_fixture',
            name: 'web_search',
            input: {},
          }
          out({ type: 'stream_event', event: { type: 'message_start', message: { id } } })
          out({ type: 'stream_event', event: { type: 'content_block_start', index: 0, content_block: tool } })
          out({ type: 'stream_event', event: { type: 'content_block_stop', index: 0 } })
          out({ type: 'assistant', message: { id: 'tool-ack', content: [{ type: 'text', text: 'Server tool arguments sent.' }] } })
          afterMarker('stop-provider-server-tool', () => {
            const result = { type: 'web_search_tool_result', tool_use_id: tool.id, content: [] }
            out({ type: 'stream_event', event: { type: 'content_block_start', index: 1, content_block: result } })
            out({ type: 'stream_event', event: { type: 'message_stop' } })
            // The complete assistant frame repeats both blocks.
            out({ type: 'assistant', message: { id, content: [tool, result] } })
          })
        })
      }

      afterMarker('finish-provider-reply', report)
      return
    }

    if (prompt.includes('fixture:chat-hang') && !prompt.startsWith('Continue the interrupted')) {
      // Like a reply still running tools: its first message streams, and no result follows.
      working = value.uuid
      const id = `assistant-${process.pid}-${++serial}`
      const text = 'I’ll trace the component boundaries and keyboard handling, then propose a focused change.'
      out({ type: 'stream_event', event: { type: 'message_start', message: { id } } })
      out({ type: 'stream_event', event: { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } } })
      out({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text } } })
      out({ type: 'assistant', message: { id, content: [{ type: 'text', text }] } })
      return
    }

    if (pendingProposalSteer && !pendingProposalSteer.steeringUuid) {
      out(value)
      pendingProposalSteer.steeringUuid = value.uuid
      completeProposalAfterSteer()
      return
    }

    if (prompt.includes('fixture:plan-proposal-before-steering')) {
      out(value)
      pendingProposalSteer = {
        initialUuid: value.uuid,
        controlAnswered: false,
        steeringUuid: null,
        completed: false,
      }
      out({
        type: 'assistant',
        message: {
          id: 'proposal-before-steering',
          content: [{
            type: 'tool_use',
            id: 'proposal-exit-tool',
            name: 'ExitPlanMode',
            input: { plan: 'Proposal authored for request A' },
          }],
        },
      })
      out({
        type: 'control_request',
        request_id: 'proposal-exit',
        request: {
          subtype: 'can_use_tool',
          tool_name: 'ExitPlanMode',
          input: { plan: 'Proposal authored for request A' },
        },
      })
      return
    }

    if (prompt.includes('fixture:plan-turn')) {
      // Permission requests Claude Code sends in plan mode, including writes the model
      // should not attempt: the adapter's callback must decide each one.
      out(value)
      const plans = path.join(home, 'plans')
      mkdirSync(plans, { recursive: true })
      const file = path.join(process.cwd(), 'main.rs')
      // The model calls ExitPlanMode without arguments. Claude Code 2.1.280 and 2.1.308 add
      // the plan file it wrote, as `plan` and `planFilePath`; without a plan file the
      // input stays empty.
      const planFile = path.join(plans, 'fixture-plan.md')
      const proposal = { plan: '1. Change main.rs\n2. Run the tests', planFilePath: planFile }
      const requests = [
        ['workspace-write', 'Write', { file_path: file, content: 'changed' }],
        ['workspace-edit', 'Edit', { file_path: file, old_string: 'a', new_string: 'b' }],
        ['notebook-edit', 'NotebookEdit', { notebook_path: path.join(process.cwd(), 'notes.ipynb'), new_source: 'x' }],
        ['home-write', 'Write', { file_path: path.join(home, 'settings.json'), content: '{}' }],
        ['plan-file', 'Write', { file_path: path.join(plans, 'fixture-plan.md'), content: '# Plan' }],
        ['escaping-plan-file', 'Write', { file_path: path.join(plans, '..', 'escaped.md'), content: 'x' }],
        ['sandboxed-shell', 'Bash', { command: 'git status' }],
        ['unsandboxed-shell', 'Bash', { command: 'git push', dangerouslyDisableSandbox: true }],
        ['widening-shell', 'Bash', { command: 'git push', allowed_domains: ['github.com'] }],
        ['read', 'Read', { file_path: file }],
        ['read-only-mcp', 'mcp__cairn_fixture__search', {}],
        ['excluded-mcp', 'mcp__cairn_fixture__delete', {}],
        ['gateway-mcp', 'mcp__cairn_workspace__publish_artifact', {}],
        ['scheduler', 'CronCreate', {}],
        ['exit-plan', 'ExitPlanMode', proposal],
        ['exit-without-plan', 'ExitPlanMode', {}],
      ]
      planReceiptChildren = prompt.includes('fixture:receipt-child')
      if (planReceiptChildren) {
        out({
          type: 'assistant',
          parent_tool_use_id: 'child-agent',
          message: {
            id: 'child-plan-message',
            content: [{
              type: 'tool_use',
              id: 'child-exit-plan-tool',
              name: 'ExitPlanMode',
              input: { plan: 'Child approach' },
            }],
          },
        })
        out({
          type: 'user',
          parent_tool_use_id: 'child-agent',
          message: {
            role: 'user',
            content: [{
              type: 'tool_result',
              tool_use_id: 'child-exit-plan-tool',
              content: 'Stay in plan mode',
              is_error: true,
            }],
          },
        })
      }

      planRequests = new Set(requests.map(([id]) => id))
      planCorrelation = correlation
      out({
        type: 'assistant',
        message: {
          id: 'plan-message',
          content: [
            {
              type: 'tool_use',
              id: 'exit-without-plan-tool',
              name: 'ExitPlanMode',
              input: {},
            },
            {
              type: 'tool_use',
              id: 'exit-plan-tool',
              name: 'ExitPlanMode',
              input: proposal,
            },
          ],
        },
      })
      for (const [id, tool, input] of requests)
        out({ type: 'control_request', request_id: id, request: { subtype: 'can_use_tool', tool_name: tool, input } })
      return
    }

    if (prompt === '/compact') {
      // The local command: never a model turn, and nothing to compact in a new session.
      out({ type: 'command_lifecycle', command_uuid: value.uuid, state: 'started' })
      if (existsSync(path.join(home, 'fixture-empty-session'))) {
        out({
          type: 'assistant',
          message: {
            id: `synthetic-${process.pid}`,
            model: '<synthetic>',
            content: [{ type: 'text', text: 'Error: No messages to compact' }],
            usage: {
              input_tokens: 0,
              output_tokens: 0,
              cache_creation_input_tokens: 0,
              cache_read_input_tokens: 0,
            },
          },
        })
      }
      else {
        out({
          type: 'system',
          subtype: 'status',
          status: 'compacting',
          session_id: session,
        })
        out({
          type: 'system',
          subtype: 'status',
          status: null,
          compact_result: 'success',
          session_id: session,
        })
        out({
          type: 'system',
          subtype: 'init',
          session_id: session,
          claude_code_version: version,
        })
        out({
          type: 'system',
          subtype: 'compact_boundary',
          session_id: session,
          compact_metadata: { trigger: 'manual', pre_tokens: 42310, post_tokens: 695 },
        })
        out({ type: 'user', message: { role: 'user', content: 'This session is being continued from a previous conversation. Fixture summary.' }, session_id: session })
        lastUsage = null
        estimate = 6200
        compacted = true
      }

      out({
        type: 'user',
        message: { role: 'user', content: '<command-name>/compact</command-name>' },
        uuid: value.uuid,
        isReplay: true,
      })
      out({
        type: 'result',
        subtype: 'success',
        is_error: false,
        num_turns: 0,
        result: '',
        session_id: session,
      })
      out({ type: 'command_lifecycle', command_uuid: value.uuid, state: 'completed' })
      if (existsSync(path.join(home, 'fixture-late-preview'))) {
        // A single write keeps the pending tail buffered behind the first update.
        const late = [
          { type: 'message_start', message: { id: 'late' } },
          { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } },
          { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'Late' } },
          { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: ' tail' } },
        ]
        process.stdout.write(`${late.map(event => JSON.stringify({ type: 'stream_event', event })).join('\n')}\n`)
      }

      return
    }

    if (prompt.includes('fixture:autocompact')) {
      out({
        type: 'system',
        subtype: 'status',
        status: 'compacting',
        session_id: session,
      })
      out({
        type: 'system',
        subtype: 'compact_boundary',
        session_id: session,
        compact_metadata: { trigger: 'auto', pre_tokens: 167500, post_tokens: 9100 },
      })
      lastUsage = null
      estimate = 9800
      compacted = true
    }

    const rotation = path.join(process.cwd(), 'fixture-account-rotation')
    if (args.includes('--resume') && existsSync(rotation)) {
      out(value)
      out({ type: 'assistant', message: { id: 'replacement-reply', content: [{ type: 'text', text: 'Replacement account is working' }] } })
      return
    }

    if (prompt === 'fixture:wait-through-account-rotation') {
      out(value)
      const exhaustAccount = () => {
        if (!existsSync(rotation)) {
          setTimeout(exhaustAccount, 20)
          return
        }

        out({
          type: 'result',
          subtype: 'error_during_execution',
          is_error: true,
          result: 'You\'ve hit your individual spend limit · run /usage-credits to ask your admin for a higher limit · your weekly limit resets 3pm (UTC)',
        })
      }

      exhaustAccount()
      return
    }

    const goalTurn = /automatic turn (\d+)/.exec(prompt)?.[1]
    if (goalTurn && prompt.includes('fixture:goal-account-limit')) {
      const turns = path.join(process.cwd(), 'fixture-goal-turns')
      const limited = !existsSync(turns)
      appendFileSync(turns, `${goalTurn}\n`)
      out(value)
      if (limited) {
        out({
          type: 'result',
          subtype: 'error_during_execution',
          is_error: true,
          result: 'You\'ve hit your individual spend limit · run /usage-credits to ask your admin for a higher limit · your weekly limit resets 3pm (UTC)',
        })
        return
      }

      complete('The goal turn continued')
      return
    }

    if (prompt.includes('fixture:spend-limit') || prompt.includes('Corrige le dialogue de révocation.')) {
      if (prompt.includes('fixture:spend-limit-in-wait')) {
        const effects = path.join(process.cwd(), 'fixture-wait-effects')
        const replayed = existsSync(effects)
        appendFileSync(effects, 'effect\n')
        if (replayed) {
          out(value)
          complete('The wait was submitted again')
          return
        }
      }

      const message = 'You\'ve hit your individual spend limit · run /usage-credits to ask your admin for a higher limit · your weekly limit resets 3pm (UTC)'
      out(value)
      out({ type: 'assistant', message: { id: 'saved-work', content: [{ type: 'text', text: 'Le paramètre details est placé avant action. Les modifications sont conservées ; je poursuis les vérifications.' }] } })
      out({ type: 'assistant', message: { id: 'quota-message', content: [{ type: 'text', text: message }] } })
      out({
        type: 'result',
        subtype: 'error_during_execution',
        is_error: true,
        result: message,
      })
      return
    }

    if (prompt.includes('fixture:resume-dedup') && !args.includes('--resume')) {
      out(value)
      return
    }

    if (prompt.includes('fixture:startup-result')) {
      // Restored background work may finish before the new prompt is consumed.
      out({
        type: 'result',
        subtype: 'success',
        is_error: false,
        result: '',
        origin: { kind: 'task-notification' },
      })
      setTimeout(() => {
        out(value)
        complete('Actual requested response', false, correlation)
      }, 500)
      return
    }

    if (prompt.includes('fixture:result-ack')) {
      complete('Result acknowledges prompt', false, correlation)
      return
    }

    out(value)
    if (prompt.startsWith('fixture:preview-')) {
      const id = 'preview'
      const stream = event => out({ type: 'stream_event', event })
      const start = () => {
        stream({ type: 'message_start', message: { id } })
        stream({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } })
      }

      const append = text => stream({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text } })
      start()
      if (prompt === 'fixture:preview-replay') {
        append('First')
        append(' 🌱')
        start()
        append('Fir')
        start()
        append('First 🌱')
        append('!')
        stream({ type: 'content_block_start', index: 1, content_block: { type: 'tool_use', name: 'Bash', id: 'tool' } })
        stream({ type: 'content_block_stop', index: 1 })
        return
      }

      if (prompt === 'fixture:preview-interrupt' || prompt === 'fixture:preview-disconnect') {
        append('First')
        append(' 🌱')
        if (prompt === 'fixture:preview-disconnect')
          process.stdout.end(() => process.exit(1))
        return
      }

      if (prompt === 'fixture:preview-identical') {
        const text = 'Same reply'
        for (const index of [0, 1]) {
          if (index)
            stream({ type: 'content_block_start', index, content_block: { type: 'text', text: '' } })
          for (const part of ['Same', ' reply'])
            stream({ type: 'content_block_delta', index, delta: { type: 'text_delta', text: part } })
          out({ type: 'assistant', message: { id, content: [{ type: 'text', text }] } })
        }

        out({
          type: 'result',
          subtype: 'success',
          result: text,
          ...correlation,
        })
        return
      }

      const paced = prompt === 'fixture:preview-paced'
      const steady = prompt === 'fixture:preview-steady'
      const fragment = prompt === 'fixture:preview-large' ? 'x'.repeat(240) : '🌱'
      const count = paced ? 4 : steady ? 24 : 24000 / Buffer.byteLength(fragment)
      let sent = 0
      const publish = () => {
        do {
          append(fragment)
          sent++
          if (prompt === 'fixture:preview-interleaved') {
            out({ type: 'future_frame' })
            stream({ type: 'future_event' })
            if (sent > 1) {
              out({
                type: 'system',
                subtype: 'informational',
                tool_use_id: 'tool',
                content: 'Working',
              })
            }

            out({
              type: 'stream_event',
              parent_tool_use_id: 'child',
              event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'child' } },
            })
          }

          if ((paced || steady) && sent < count) {
            setTimeout(publish, paced ? 350 : 50)
            return
          }
        } while (sent < count)

        const text = fragment.repeat(count)
        stream({ type: 'content_block_stop', index: 0 })
        out({ type: 'assistant', message: { id, content: [{ type: 'text', text }] } })
        out({
          type: 'result',
          subtype: 'success',
          result: text,
          ...correlation,
        })
      }

      publish()
      return
    }

    if (prompt.includes('fixture:queued-result')) {
      complete('Already finished', false, correlation)
      writeFileSync(path.join(process.cwd(), 'queued-result'), 'finished')
      return
    }

    if (prompt.includes('fixture:shell-environment')) {
      const tool = prompt.includes('read-tool') ? 'Read' : prompt.includes('monitor-tool') ? 'Monitor' : 'Bash'
      const id = `shell-${process.pid}`
      const error = prompt.includes('ordinary-error')
        ? 'Command exited with code 1'
        : 'The argument \'args[1]\' must be a string without null bytes. Received "source /home/node/.claude/shell-snapshots/snapshot-bash-fixture.sh && export PRIVATE=never-return-this-secret\\x00"'
      out({
        type: 'assistant',
        message: {
          id: 'shell-call',
          content: [{
            type: 'tool_use',
            id,
            name: tool,
            input: { command: 'pwd' },
          }],
        },
      })
      const content = prompt.includes('array-content') ? [{ type: 'text', text: error }] : error
      out({
        type: 'user',
        message: {
          role: 'user',
          content: [{
            type: 'tool_result',
            tool_use_id: id,
            is_error: !prompt.includes('successful-tool'),
            content,
          }],
        },
      })
      complete('Shell failure incorrectly treated as success', false, correlation)
      return
    }

    // Claude Code rewrites the whole list with each TodoWrite call.
    if (prompt.includes('fixture:plan')) {
      const write = (id, todos) => {
        out({
          type: 'assistant',
          message: {
            id: `plan-${id}`,
            content: [{
              type: 'tool_use',
              id,
              name: 'TodoWrite',
              input: { todos },
            }],
          },
        })
        out({
          type: 'user',
          message: {
            role: 'user',
            content: [{ type: 'tool_result', tool_use_id: id, content: 'Todos have been modified successfully.' }],
          },
        })
      }

      const todo = (content, status, activeForm) => ({ content, status, activeForm })
      write('todo-1', [
        todo('Explore the auth middleware', 'in_progress', 'Exploring the auth middleware'),
        todo('Add the session expiry migration', 'pending', 'Adding the migration'),
      ])
      write('todo-2', [
        todo('Explore the auth middleware', 'completed', 'Exploring the auth middleware'),
        todo('Add the session expiry migration', 'in_progress', 'Adding the migration'),
      ])
      complete('Plan followed', false, correlation)
      return
    }

    if (prompt.includes('fixture:stopped-background')) {
      const snapshotFirst = prompt.includes('snapshot-first')
      const failedStop = prompt.includes('failed-stop')
      const unrelatedTool = prompt.includes('unrelated-tool')
      const tasks = ['first', 'second', 'third'].map(task_id => ({
        task_id,
        task_type: 'local_bash',
        description: `Wait for ${task_id}`,
      }))
      out({ type: 'system', subtype: 'background_tasks_changed', tasks })
      complete('Waiting for background work', false, correlation)
      setTimeout(() => {
        for (const [index, task] of tasks.entries()) {
          const id = `stop-${task.task_id}`
          const last = index === tasks.length - 1
          const args = prompt.includes('legacy-id') ? { shell_id: task.task_id } : { task_id: task.task_id }
          out({
            type: 'assistant',
            message: {
              id,
              content: [{
                type: 'tool_use',
                id,
                name: last && unrelatedTool ? 'Read' : 'TaskStop',
                input: args,
              }],
            },
          })
          // A failed stop can race with the task finishing naturally. Its
          // follow-up still needs to run after the next foreground result.
          const snapshot = { type: 'system', subtype: 'background_tasks_changed', tasks: tasks.slice(index + 1) }
          if (snapshotFirst)
            out(snapshot)
          const stopFailed = last && failedStop
          out({
            type: 'user',
            message: {
              role: 'user',
              content: [{
                type: 'tool_result',
                tool_use_id: id,
                is_error: stopFailed,
                content: JSON.stringify({ message: stopFailed ? 'Task already finished' : `Successfully stopped task: ${task.task_id}`, task_id: task.task_id, task_type: task.task_type }),
              }],
            },
          })
          if (!snapshotFirst)
            out(snapshot)
        }

        // TaskStop does not replay a task-notification user message for these tasks.
        complete('Stopped all background work', false, correlation)
        if (failedStop || unrelatedTool) {
          setTimeout(() => {
            out({
              type: 'user',
              uuid: 'notification',
              origin: { kind: 'task-notification' },
              message: { role: 'user', content: [] },
            })
            complete('Background followup handled', false, { origin: { kind: 'task-notification' } })
          }, 200)
        }
      }, 100)
      return
    }

    if (prompt.includes('fixture:background')) {
      const ambient = prompt.includes('fixture:background-ambient')
      // A slow build leaves time to observe the idle agent waiting for it.
      const buildMs = prompt.includes('fixture:background-slow') ? 8000 : 500
      if (prompt.includes('fixture:background-ambient-flip'))
        out({ type: 'system', subtype: 'background_tasks_changed', tasks: [{ task_id: 'build', task_type: 'local_bash', description: 'Wait for build' }] })
      out({
        type: 'system',
        subtype: 'background_tasks_changed',
        tasks: [{
          task_id: 'build',
          task_type: 'local_bash',
          description: 'Wait for build',
          ambient,
        }],
      })
      complete('Build is still running', false, correlation)
      if (prompt.includes('fixture:background-stream')) {
        setTimeout(() => {
          out({ type: 'stream_event', event: { type: 'message_start', message: { id: 'resumed' } } })
          out({ type: 'stream_event', event: { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } } })
          out({ type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'Checking progress' } } })
          out({
            type: 'system',
            subtype: 'background_tasks_changed',
            tasks: [{ task_id: 'build', task_type: 'local_bash', description: 'Build finishing' }],
          })
        }, 100)
      }

      if (!ambient) {
        setTimeout(() => {
          out({ type: 'system', subtype: 'background_tasks_changed', tasks: [] })
          out({
            type: 'system',
            subtype: 'task_notification',
            task_id: 'build',
            status: 'completed',
          })
          // Let the agent consume the notification before declaring the run done.
          setTimeout(() => {
            out({
              type: 'user',
              uuid: 'notification',
              origin: { kind: 'task-notification' },
              message: { role: 'user', content: [] },
            })
            complete('Build checked and task finished', false, { origin: { kind: 'task-notification' } })
          }, 200)
        }, buildMs)
      }

      return
    }

    if (prompt.includes('fixture:silent-token-refusal')) {
      // Nothing reports that a background subagent's requests are refused: only a new token helps.
      out(value)
      const token = () => JSON.parse(readFileSync(auth, 'utf8')).claudeAiOauth.accessToken
      const deadline = Date.now() + 15000
      const wait = () => {
        if (token() === 'rotated') {
          complete('Continued with the replaced token', false, correlation)
        }
        else if (Date.now() < deadline) {
          setTimeout(wait, 50)
        }
        else {
          out({
            type: 'result',
            subtype: 'success',
            is_error: true,
            result: 'The token was never replaced',
            session_id: session,
            ...correlation,
          })
        }
      }

      wait()
      return
    }

    if (prompt.includes('fixture:revoked-token')) {
      // Anthropic refuses the access token once another run rotated the login. Like Claude Code
      // 2.1.358, read the credential file again before each of two retries, then give up. Its
      // second delay is about 1.1 s: this one leaves a loaded host time to answer.
      out(value)
      const token = () => JSON.parse(readFileSync(auth, 'utf8')).claudeAiOauth.accessToken
      const refused = token()
      const request = (attempt, delay) => {
        // The first request already left with the token it read.
        if (attempt > 1 && token() !== refused) {
          complete('Continued with the replaced token', false, correlation)
          return
        }

        if (attempt > 2) {
          const text = 'Failed to authenticate: OAuth token revoked. Log in again.'
          out({ type: 'assistant', error: 'authentication_failed', message: { id: 'revoked', content: [{ type: 'text', text }] } })
          out({
            type: 'result',
            subtype: 'success',
            is_error: true,
            api_error_status: 401,
            result: text,
            session_id: session,
            ...correlation,
          })
          return
        }

        const retry = {
          attempt,
          max_retries: 10,
          retry_delay_ms: delay,
          error_status: 401,
        }
        if (prompt.includes('foreground-subagent')) {
          out({
            type: 'tool_progress',
            tool_use_id: 'agent_child',
            tool_name: 'Agent',
            parent_tool_use_id: 'child',
            elapsed_time_seconds: 0,
            subagent_retry: { agent_id: 'child', ...retry, error_category: 'authentication_failed' },
          })
        }
        else {
          out({
            type: 'system',
            subtype: 'api_retry',
            ...retry,
            error: 'authentication_failed',
          })
        }

        setTimeout(request, delay, attempt + 1, 5000)
      }

      const revoked = path.join(process.cwd(), 'fixture-token-revoked')
      const waitForRevocation = () => {
        if (prompt.includes('when-told') && !existsSync(revoked))
          setTimeout(waitForRevocation, 20)
        else
          request(1, 550)
      }

      waitForRevocation()
      return
    }

    if (prompt.includes('fixture:engine-retry')) {
      // Claude Code retries API requests itself, and reports the subscription limit and its
      // notices. None of them ends the turn.
      out(value)
      out({ type: 'system', subtype: 'session_state_changed', state: 'running' })
      out({ type: 'rate_limit_event', rate_limit_info: { status: 'allowed', rateLimitType: 'five_hour', resetsAt: 1893499200 } })
      out({
        type: 'system',
        subtype: 'api_retry',
        attempt: 1,
        max_retries: 10,
        retry_delay_ms: 600,
        error_status: 529,
        error: 'overloaded',
      })
      if (prompt.includes('engine-retry-slow')) {
        // Long enough for a reader to see the retry before work continues.
        setTimeout(() => {
          out({
            type: 'system',
            subtype: 'informational',
            level: 'warning',
            content: 'Context is almost full.',
          })
          complete('Answered after the retries', false, correlation)
        }, 5000)
        return
      }

      out({
        type: 'system',
        subtype: 'api_retry',
        attempt: 2,
        max_retries: 1,
        retry_delay_ms: 1200,
        error_status: null,
        error: 'unknown',
        no_response: { waited_ms: 30000, retry_wait_ms: 60000 },
      })
      out({ type: 'system', subtype: 'future_frame', detail: 'ignored by older adapters' })
      out({
        type: 'rate_limit_event',
        rate_limit_info: {
          status: 'allowed_warning',
          rateLimitType: 'five_hour',
          resetsAt: 1893499200,
          utilization: 0.9,
        },
      })
      out({
        type: 'rate_limit_event',
        rate_limit_info: {
          status: 'allowed_warning',
          rateLimitType: 'five_hour',
          resetsAt: 1893499200,
          utilization: 0.92,
        },
      })
      out({
        type: 'system',
        subtype: 'informational',
        level: 'warning',
        content: 'Context is almost full.',
      })
      out({
        type: 'system',
        subtype: 'informational',
        level: 'info',
        content: '   ',
      })
      out({ type: 'rate_limit_event', rate_limit_info: { status: 'allowed', rateLimitType: 'five_hour', resetsAt: 1893517200 } })
      complete('Answered after the retries', false, correlation)
      return
    }

    if (prompt === 'fixture:failure-after-init') {
      out(value)
      out({
        type: 'result',
        subtype: 'error_during_execution',
        is_error: true,
        errors: ['Internal diagnostic of a running turn'],
      })
      return
    }

    if (prompt.includes('fixture:usage-limit')) {
      const extra = prompt.includes('extra-usage')
      const reset = prompt.includes('reset-passed')
      // A limit on one model's window: Claude Code answers on another model, then fails for an
      // unrelated reason.
      const answered = prompt.includes('answered')
      out(value)
      out({
        type: 'rate_limit_event',
        rate_limit_info: {
          status: 'rejected',
          rateLimitType: answered ? 'seven_day_opus' : 'five_hour',
          resetsAt: reset ? 1000000000 : 1893499200,
          overageStatus: extra ? 'allowed' : 'rejected',
          isUsingOverage: extra,
        },
      })
      if (extra) {
        complete('Finished on extra usage', false, correlation)
        return
      }

      if (answered) {
        out({ type: 'stream_event', parent_tool_use_id: null, event: { type: 'message_start', message: { id: 'fallback' } } })
        if (prompt.includes('refused-again')) {
          // A later request is refused again: Claude Code repeats the unchanged limit.
          out({
            type: 'rate_limit_event',
            rate_limit_info: {
              status: 'rejected',
              rateLimitType: 'seven_day_opus',
              resetsAt: 1893499200,
              overageStatus: 'rejected',
              isUsingOverage: false,
            },
          })
          const message = 'Your usage allowance is used up for now.'
          out({ type: 'assistant', error: 'rate_limit', message: { id: 'refused-again', content: [{ type: 'text', text: message }] } })
          out({
            type: 'result',
            subtype: 'success',
            is_error: true,
            result: message,
          })
          return
        }

        out({
          type: 'result',
          subtype: 'success',
          is_error: true,
          result: 'API Error: 500 Internal server error',
        })
        return
      }

      if (prompt.includes('unrelated')) {
        // The limit refused a subagent's request; the agent's own request fails for another reason.
        const error = 'API Error: 500 Internal server error'
        out({
          type: 'assistant',
          parent_tool_use_id: null,
          error: 'server_error',
          message: { id: 'server-error', content: [{ type: 'text', text: error }] },
        })
        out({
          type: 'result',
          subtype: 'success',
          is_error: true,
          result: error,
        })
        return
      }

      const message = 'Your usage allowance is used up for now.'
      out({ type: 'assistant', error: 'rate_limit', message: { id: 'limit-message', content: [{ type: 'text', text: message }] } })
      out({
        type: 'result',
        subtype: 'success',
        is_error: true,
        result: message,
      })
      return
    }

    if (prompt.includes('fixture:resumed-later')) {
      // A later execution resumes a subagent an earlier one started: this process never saw the
      // tool use that started it. An agent a workflow starts is not one the agent resumed.
      out(value)
      out({
        type: 'assistant',
        parent_tool_use_id: null,
        message: {
          id: 'workflow',
          content: [{
            type: 'tool_use',
            id: 'workflow-call',
            name: 'Workflow',
            input: { script: 'agent()' },
          }],
        },
      })
      out({
        type: 'user',
        parent_tool_use_id: null,
        message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'workflow-call', content: [{ type: 'text', text: 'Workflow started.' }] }] },
      })
      out({
        type: 'assistant',
        parent_tool_use_id: null,
        message: {
          id: 'send',
          content: [{
            type: 'tool_use',
            id: 'send-later',
            name: 'SendMessage',
            input: { to: 'task-old', message: 'Go on.' },
          }],
        },
      })
      for (const seconds of [5, 10]) {
        out({
          type: 'system',
          subtype: 'informational',
          level: 'info',
          tool_use_id: 'send-later',
          content: `Tool SendMessage running for ${seconds}s…`,
        })
      }

      out({
        type: 'system',
        subtype: 'informational',
        level: 'warning',
        tool_use_id: 'send-later',
        content: 'SendMessage is slow.',
      })

      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-old',
        run_id: 'run-3',
        tool_use_id: 'send-later',
        description: 'Review the change',
        subagent_type: 'general-purpose',
        is_backgrounded: true,
        task_type: 'local_agent',
      })
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-workflow',
        tool_use_id: 'workflow-call',
        description: 'Workflow step',
        task_type: 'local_agent',
      })
      // Claude Code resumes another subagent itself: its run names the earlier execution's call.
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-orphan',
        run_id: 'run-5',
        tool_use_id: 'agent-earlier',
        description: 'Finish the migration',
        subagent_type: 'general-purpose',
        is_backgrounded: true,
        spawn_depth: 1,
        task_type: 'local_agent',
      })
      out({
        type: 'assistant',
        parent_tool_use_id: 'agent-earlier',
        message: { id: 'orphan-1', content: [{ type: 'text', text: 'Migration done.' }] },
      })
      // Nor is a new agent started without a call, such as a forked slash command.
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-forked',
        description: 'Forked command',
        task_type: 'local_agent',
      })
      // Nor is an agent a subagent starts from work this execution does not see.
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-unseen',
        tool_use_id: 'unseen-call',
        description: 'Nested work',
        spawn_depth: 2,
        task_type: 'local_agent',
      })
      // Nor is a housekeeping agent Claude Code starts itself.
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-housekeeping',
        description: 'Summarize the session',
        task_type: 'local_agent',
        skip_transcript: true,
        ambient: true,
      })
      out({
        type: 'assistant',
        parent_tool_use_id: null,
        agent_id: 'task-old',
        message: { id: 'old-1', content: [{ type: 'text', text: 'Picked up again.' }] },
      })
      // Before 2.1.292, its messages may name the call that resumed it instead.
      out({
        type: 'assistant',
        parent_tool_use_id: 'send-later',
        message: { id: 'old-2', content: [{ type: 'text', text: 'Still on it.' }] },
      })
      out({
        type: 'system',
        subtype: 'task_notification',
        task_id: 'task-old',
        run_id: 'run-3',
        tool_use_id: 'send-later',
        status: 'completed',
        summary: 'Picked up again.',
        output_file: '',
      })
      out({
        type: 'user',
        parent_tool_use_id: null,
        message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'send-later', content: [{ type: 'text', text: 'Message delivered.' }] }] },
      })
      complete('Resumed in a later turn', false, correlation)
      return
    }

    if (prompt.includes('fixture:resumed-before-result')) {
      // A foreground subagent reports, and is resumed before the call that started it returns.
      out(value)
      out({
        type: 'assistant',
        parent_tool_use_id: null,
        message: {
          id: 'spawn',
          content: [{
            type: 'tool_use',
            id: 'agent-a',
            name: 'Agent',
            input: { description: 'Check A', subagent_type: 'general-purpose', prompt: 'Check A' },
          }],
        },
      })
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-a',
        run_id: 'run-1',
        tool_use_id: 'agent-a',
        description: 'Check A',
        task_type: 'local_agent',
      })
      out({
        type: 'system',
        subtype: 'task_notification',
        task_id: 'task-a',
        run_id: 'run-1',
        tool_use_id: 'agent-a',
        status: 'completed',
        summary: 'A done.',
        output_file: '',
      })
      out({
        type: 'assistant',
        parent_tool_use_id: null,
        message: {
          id: 'send',
          content: [{
            type: 'tool_use',
            id: 'send-a',
            name: 'SendMessage',
            input: { to: 'task-a', message: 'One more thing.' },
          }],
        },
      })
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-a',
        run_id: 'run-2',
        tool_use_id: 'send-a',
        description: 'Check A',
        is_backgrounded: true,
        task_type: 'local_agent',
      })
      const firstResult = () => out({
        type: 'user',
        parent_tool_use_id: null,
        message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'agent-a', content: [{ type: 'text', text: 'A done.' }] }] },
        tool_use_result: {
          status: 'completed',
          agentId: 'task-a',
          totalTokens: 10,
          content: [{ type: 'text', text: 'A done.' }],
        },
      })
      // The call may return while the new run works, or only once it reported too.
      const late = prompt.includes('after-report')
      if (!late)
        firstResult()
      out({
        type: 'system',
        subtype: 'task_notification',
        task_id: 'task-a',
        run_id: 'run-2',
        tool_use_id: 'send-a',
        status: 'completed',
        summary: 'A second report.',
        output_file: '',
        usage: { total_tokens: 700, tool_uses: 2, duration_ms: 400 },
      })
      if (late)
        firstResult()
      out({
        type: 'user',
        parent_tool_use_id: null,
        message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'send-a', content: [{ type: 'text', text: 'Message delivered.' }] }] },
      })
      complete('Both checks done', false, correlation)
      return
    }

    if (prompt.includes('fixture:subagents-resumed')) {
      // Mirrors Claude Code 2.1.292 and later: task frames carry run and parent task IDs, and a
      // subagent's messages carry its agent ID, which stays the same when it is resumed.
      const agentCall = (id, description, parent, agent) => out({
        type: 'assistant',
        parent_tool_use_id: parent,
        ...agent ? { agent_id: agent } : {},
        message: {
          id: `spawn-${id}`,
          content: [{
            type: 'tool_use',
            id,
            name: 'Agent',
            input: { description, subagent_type: 'general-purpose', prompt: description },
          }],
        },
      })
      const said = (parent, agent, id, text) => out({
        type: 'assistant',
        parent_tool_use_id: parent,
        agent_id: agent,
        message: { id, content: [{ type: 'text', text }] },
      })
      const result = (parent, agent, toolId, text, outcome) => out({
        type: 'user',
        parent_tool_use_id: parent,
        ...agent ? { agent_id: agent } : {},
        message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: toolId, content: [{ type: 'text', text }] }] },
        ...outcome ? { tool_use_result: outcome } : {},
      })

      agentCall('agent-review', 'Review the change', null)
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-review',
        run_id: 'run-1',
        tool_use_id: 'agent-review',
        description: 'Review the change',
        subagent_type: 'general-purpose',
        is_backgrounded: false,
        spawn_depth: 1,
        task_type: 'local_agent',
      })
      agentCall('agent-nested', 'Check the tests', 'agent-review', 'task-review')
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-nested',
        run_id: 'run-n1',
        tool_use_id: 'agent-nested',
        parent_task_id: 'task-review',
        description: 'Check the tests',
        subagent_type: 'general-purpose',
        is_backgrounded: false,
        spawn_depth: 2,
        task_type: 'local_agent',
      })
      said('agent-nested', 'task-nested', 'nested-1', 'Tests pass.')
      out({
        type: 'system',
        subtype: 'task_notification',
        task_id: 'task-nested',
        run_id: 'run-n1',
        tool_use_id: 'agent-nested',
        status: 'completed',
        summary: 'Tests pass.',
        output_file: '',
      })
      result('agent-review', 'task-review', 'agent-nested', 'Tests pass.', { status: 'completed', agentId: 'task-nested', content: [{ type: 'text', text: 'Tests pass.' }] })
      said('agent-review', 'task-review', 'review-1', 'Looks good.')
      out({
        type: 'system',
        subtype: 'task_notification',
        task_id: 'task-review',
        run_id: 'run-1',
        tool_use_id: 'agent-review',
        status: 'completed',
        summary: 'Looks good.',
        output_file: '',
      })
      // A repeated start of the run that reported, before its tool result, does not resume it.
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-review',
        run_id: 'run-1',
        tool_use_id: 'agent-review',
        description: 'Review the change',
        task_type: 'local_agent',
      })
      result(null, null, 'agent-review', 'Looks good.', { status: 'completed', agentId: 'task-review', content: [{ type: 'text', text: 'Looks good.' }] })
      // Frames of the first run may still arrive after it reported back.
      out({
        type: 'system',
        subtype: 'task_progress',
        task_id: 'task-review',
        run_id: 'run-1',
        tool_use_id: 'agent-review',
        description: 'Late progress of the first run',
        usage: { total_tokens: 1, tool_uses: 0, duration_ms: 1 },
      })
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-review',
        run_id: 'run-1',
        tool_use_id: 'agent-review',
        description: 'Review the change',
        task_type: 'local_agent',
      })

      // The agent resumes the reviewer through another call. Its new run names that call, and
      // its messages only its agent ID.
      out({
        type: 'assistant',
        parent_tool_use_id: null,
        message: {
          id: 'send',
          content: [{
            type: 'tool_use',
            id: 'send-review',
            name: 'SendMessage',
            input: { to: 'task-review', message: 'Check the docs too.' },
          }],
        },
      })
      out({
        type: 'system',
        subtype: 'task_started',
        task_id: 'task-review',
        run_id: 'run-2',
        tool_use_id: 'send-review',
        description: 'Review the change',
        is_backgrounded: true,
        task_type: 'local_agent',
      })
      out({
        type: 'system',
        subtype: 'task_progress',
        task_id: 'task-review',
        run_id: 'run-1',
        tool_use_id: 'agent-review',
        description: 'Late progress of the first run',
        usage: { total_tokens: 1, tool_uses: 0, duration_ms: 1 },
      })
      said(null, 'task-review', 'review-2', 'Docs are fine too.')
      // Without an agent ID (before 2.1.292), its messages may name the call that resumed it.
      said('send-review', undefined, 'review-3', 'Changelog too.')
      out({
        type: 'system',
        subtype: 'task_notification',
        task_id: 'task-review',
        run_id: 'run-2',
        tool_use_id: 'send-review',
        status: 'completed',
        summary: 'Docs are fine too.',
        output_file: '',
        usage: { total_tokens: 700, tool_uses: 2, duration_ms: 400 },
      })
      result(null, null, 'send-review', 'Message delivered.')
      complete('Review resumed and finished', false, correlation)
      return
    }

    if (prompt.includes('fixture:subagents')) {
      // Mirrors Claude Code 2.1.280: one subagent in the foreground, one in the background.
      // Both stream their own messages, tagged with the tool use that started them.
      const agent = (id, description, background) => out({
        type: 'assistant',
        parent_tool_use_id: null,
        message: {
          id: `spawn-${id}`,
          content: [{
            type: 'tool_use',
            id,
            name: 'Agent',
            input: {
              description,
              subagent_type: 'general-purpose',
              prompt: `${description} in the workspace.`,
              run_in_background: background,
            },
          }],
        },
      })
      const task = (subtype, id, fields) => out({
        type: 'system',
        subtype,
        task_id: `task-${id}`,
        tool_use_id: id,
        ...fields,
      })
      const child = (parent, message) => out({ type: 'assistant', parent_tool_use_id: parent, message })
      const childResult = (parent, toolId, content) => out({
        type: 'user',
        parent_tool_use_id: parent,
        message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: toolId, content }] },
      })

      agent('agent-count', 'Count lines', false)
      task('task_started', 'agent-count', {
        description: 'Count lines',
        subagent_type: 'general-purpose',
        is_backgrounded: false,
        task_type: 'local_agent',
      })
      out({ type: 'user', parent_tool_use_id: 'agent-count', message: { role: 'user', content: [{ type: 'text', text: 'Count lines in the workspace.' }] } })
      agent('agent-list', 'List files', true)
      out({ type: 'system', subtype: 'background_tasks_changed', tasks: [{ task_id: 'task-agent-list', task_type: 'local_agent', description: 'List files' }] })
      task('task_started', 'agent-list', {
        description: 'List files',
        subagent_type: 'general-purpose',
        is_backgrounded: true,
        task_type: 'local_agent',
      })
      out({
        type: 'user',
        parent_tool_use_id: null,
        message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'agent-list', content: [{ type: 'text', text: 'Async agent launched successfully.' }] }] },
        tool_use_result: {
          isAsync: true,
          status: 'async_launched',
          agentId: 'task-agent-list',
          description: 'List files',
          prompt: 'List files in the workspace.',
        },
      })
      task('task_progress', 'agent-count', { description: 'Running wc -l', usage: { total_tokens: 1200, tool_uses: 1, duration_ms: 900 }, last_tool_name: 'Bash' })
      child('agent-count', {
        id: 'count-1',
        content: [{
          type: 'tool_use',
          id: 'count-bash',
          name: 'Bash',
          input: { command: 'wc -l *.txt' },
        }],
      })
      childResult('agent-count', 'count-bash', '3 total')
      child('agent-list', {
        id: 'list-1',
        content: [{
          type: 'tool_use',
          id: 'list-bash',
          name: 'Bash',
          input: { command: 'ls' },
        }],
      })
      childResult('agent-list', 'list-bash', 'one.txt\ntwo.txt')
      child('agent-count', { id: 'count-2', content: [{ type: 'text', text: 'Total: 3 lines.' }] })
      task('task_notification', 'agent-count', { status: prompt.includes('fixture:subagents-stopped') ? 'stopped' : 'completed', summary: 'Total: 3 lines.', usage: { total_tokens: 1500, tool_uses: 1, duration_ms: 1100 } })
      out({
        type: 'user',
        parent_tool_use_id: null,
        message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'agent-count', content: [{ type: 'text', text: '[Subagent hand-back] Total: 3 lines.' }] }] },
        tool_use_result: {
          status: 'completed',
          agentId: 'task-agent-count',
          content: [{ type: 'text', text: 'Total: 3 lines.' }],
          totalDurationMs: 1150,
          totalTokens: 1510,
          totalToolUseCount: 1,
        },
      })
      complete('Counted while the listing continues', false, correlation)
      setTimeout(() => {
        child('agent-list', { id: 'list-2', content: [{ type: 'text', text: 'Files: one.txt, two.txt' }] })
        out({ type: 'system', subtype: 'background_tasks_changed', tasks: [] })
        task('task_notification', 'agent-list', { status: 'completed', summary: 'Files: one.txt, two.txt', usage: { total_tokens: 900, tool_uses: 1, duration_ms: 700 } })
        setTimeout(() => {
          out({
            type: 'user',
            uuid: 'notification',
            origin: { kind: 'task-notification' },
            message: { role: 'user', content: [] },
          })
          complete('Both subagents reported back', false, { origin: { kind: 'task-notification' } })
        }, 100)
      }, 300)
      return
    }

    if (prompt.includes('fixture:batch')) {
      if (!question) {
        question = value.uuid
        return
      }

      complete('Both prompts processed', false, { user_message_uuids: [question, value.uuid], user_message_uuid: value.uuid })
      return
    }

    if (prompt.includes('fixture:hang')) {
      if (prompt.includes('fixture:echo')) {
        hanging = true
        out(value)
      }

      return
    }

    if (prompt.includes('fixture:fail')) {
      out({
        type: 'result',
        subtype: 'error_during_execution',
        is_error: true,
        result: 'Fixture usage limit reached',
      })
      return
    }

    if (prompt.includes('fixture:cairn-question')) {
      const config = JSON.parse(args[args.indexOf('--mcp-config') + 1])
      askCairn(config.mcpServers.cairn_workspace, [{ id: 'approach', title: 'Which approach?', options: [{ id: 'small', label: 'Small change' }] }])
        .then(() => complete('Awaiting input'))
        .catch((error) => {
          process.stderr.write(`${error.message}\n`)
          process.exit(1)
        })
      return
    }

    if (prompt.includes('fixture:question')) {
      question = true
      out({ type: 'control_request', request_id: 'question-1', request: { subtype: 'can_use_tool', tool_name: 'AskUserQuestion', input: { questions: [{ question: 'Which approach?', options: [{ label: 'Small change', description: 'Keep scope focused' }, { label: 'Larger change', description: 'Expand scope' }] }] } } })
      return
    }

    out({
      type: 'assistant',
      message: {
        id: 'tool-message',
        content: [{
          type: 'tool_use',
          id: `tool-${process.pid}`,
          name: 'Bash',
          input: { command: 'printf fixture' },
        }],
      },
    })
    out({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: `tool-${process.pid}`, content: 'fixture' }] } })
    if (prompt.includes('fixture:slow'))
      setTimeout(complete, 1500, undefined, false, correlation)
    else
      complete(undefined, prompt.includes('fixture:thinking'), correlation)
  })
}
