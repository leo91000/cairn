#!/usr/bin/env node
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import {
  mkdir,
  readFile,
  rename,
  writeFile,
} from 'node:fs/promises'
import http from 'node:http'
import path from 'node:path'
import process from 'node:process'
import { askCairn } from './cairn-questions.mjs'

if (process.argv.includes('--version')) {
  process.stdout.write('opencode v2.6.4\n')
  process.exit(0)
}

async function main() {
  const root = path.join(process.env.XDG_DATA_HOME, 'opencode')
  await mkdir(root, { recursive: true })
  const config = JSON.parse(process.env.OPENCODE_CONFIG_CONTENT || '{}')
  if (config.fixtureStartupHang) {
    await writeFile(path.join(root, 'startup.pid'), `${process.pid}`)
    setInterval(() => {}, 1000)
    return
  }

  const file = path.join(root, 'fixture-sessions.json')
  const sessions = JSON.parse(await readFile(file, 'utf8').catch(() => '{}'))
  const streams = new Set()
  const questions = new Map()
  const hanging = new Set()
  const auth = config.provider || {}
  const headers = `Basic ${Buffer.from(`opencode:${process.env.OPENCODE_PASSWORD}`).toString('base64')}`
  let counter = 100
  const id = (prefix) => {
    // The native CLI stores the lower six timestamp bytes in its IDs.
    const timestamp = (BigInt(Date.now()) * 4096n + BigInt(counter++)) & 0xFFFFFFFFFFFFn
    return `${prefix}_${timestamp.toString(16).padStart(12, '0')}${randomUUID().replaceAll('-', '').slice(0, 14)}`
  }

  // Prompt promotion can overlap a second POST, and the adapter can stop
  // the server immediately after that POST. Publish whole snapshots in order.
  let pendingWrite = Promise.resolve()
  const persist = () => {
    const snapshot = JSON.stringify(sessions)
    pendingWrite = pendingWrite.then(async () => {
      const temporary = `${file}.${process.pid}.tmp`
      await writeFile(temporary, snapshot)
      await rename(temporary, file)
    })
    return pendingWrite
  }

  function emit(type, data, eventId = id('evt')) {
    for (const stream of streams)
      stream.write(`data: ${JSON.stringify({ id: eventId, type, data })}\n\n`)
  }

  function nativeModel(model, name, variants) {
    return {
      id: model,
      name,
      status: 'active',
      variants: variants.map(id => ({ id })),
    }
  }

  const hiddenDefault = process.env.CAIRN_OPENCODE_FIXTURE_HIDDEN_DEFAULT === '1'
  const opencodeModels = {
    'ling-3.1-flash-free': nativeModel('ling-3.1-flash-free', 'Ling 3.1 Flash Free', ['low', 'medium', 'high']),
    'cat-jam-free': nativeModel('cat-jam-free', 'Cat Jam Free', ['low', 'medium', 'high', 'xhigh', 'max']),
  }
  if (hiddenDefault) {
    opencodeModels['retired-model'] = {
      ...nativeModel('retired-model', 'Retired model', []),
      status: 'deprecated',
    }
  }

  const providers = {
    all: [
      {
        id: 'opencode',
        name: 'OpenCode',
        models: opencodeModels,
      },
      {
        id: 'opencode-go',
        name: 'OpenCode Go',
        models: {
          'ling-3.1-flash-free': nativeModel('ling-3.1-flash-free', 'Ling 3.1 Flash Free', ['medium', 'high']),
          'retired-model': { ...nativeModel('retired-model', 'Retired model', []), status: 'deprecated' },
        },
      },
      {
        id: 'openrouter',
        name: 'OpenRouter',
        models: {
          'anthropic/claude-sonnet-4.6': nativeModel('anthropic/claude-sonnet-4.6', 'Claude Sonnet 4.6', ['low', 'high']),
        },
      },
      { id: 'openai', name: 'OpenAI', models: { 'fixture-model': nativeModel('fixture-model', 'Fixture model', []) } },
    ],
    default: {
      opencode: hiddenDefault ? 'retired-model' : 'ling-3.1-flash-free',
      openrouter: 'anthropic/claude-sonnet-4.6',
      openai: 'fixture-model',
    },
    connected: Object.keys(auth),
  }
  const delayedGo = auth['opencode-go']?.options?.apiKey === 'fixture-delayed-provider'
  const readyAt = Date.now() + (delayedGo ? 500 : 0)

  function idle(session) {
    const terminal = session.messages.at(-1)
    const eventId = terminal?.type === 'idle' ? terminal.id.replace(/^msg_/, 'evt_') : id('evt')
    emit('session.execution.succeeded', { sessionID: session.id }, eventId)
  }

  async function finishAnswer(session, text, finish = 'stop') {
    const now = Date.now()
    const message = {
      id: id('msg'),
      type: 'assistant',
      finish,
      time: { created: now, completed: now + 1 },
      content: [{ type: 'text', text }],
    }
    const data = { sessionID: session.id, assistantMessageID: message.id, ordinal: 0 }
    if (config.fixtureMixedContent)
      message.content.unshift({ type: 'reasoning', text: 'analysis' })
    if (config.fixtureTerminalToolStop) {
      message.content.push({
        type: 'tool',
        id: id('call'),
        name: 'shell',
        state: { status: 'completed', output: 'ok' },
      })
    }

    emit('session.text.started', data)
    if (config.fixtureManyDeltas) {
      for (let offset = 0; offset < text.length; offset += 32)
        emit('session.text.delta', { ...data, delta: text.slice(offset, offset + 32) })
    }
    else {
      emit('session.text.delta', { ...data, delta: text })
    }

    emit('session.text.ended', { ...data, text })
    if (finish === 'length' && config.fixtureContinue) {
      session.messages.push(message, { type: 'synthetic', text: 'Continue the response' })
      await finishAnswer(session, 'second half')
      return
    }

    session.messages.push(message, { id: id('msg'), type: 'idle', outcome: 'succeeded' })
    await persist()
    if (config.fixtureLateActivity && text === 'Child finished.') {
      // Publish the final transcript before the continuation's SSE frames.
      // Keep them queued until the adapter has observed that transcript.
      const probe = path.join(root, 'final-transcript-read')
      while (!(await readFile(probe).catch(() => null)))
        await new Promise(resolve => setTimeout(resolve, 10))
      tool(session, 'todowrite', { todos: [{ content: 'Child done', status: 'completed' }] }, 'Done')
    }

    if (!session.deferIdle)
      idle(session)
  }

  function tool(session, name, input, output) {
    const data = { sessionID: session.id, assistantMessageID: id('msg'), id: id('call') }
    emit('session.tool.input.started', { ...data, name })
    emit('session.tool.called', { ...data, input })
    emit('session.tool.success', { ...data, content: [{ type: 'text', text: output }] })
  }

  async function prompt(session, input) {
    const provider = session.lastModel.providerID
    if (!auth[provider]?.options.apiKey)
      throw new Error('The selected provider did not receive the managed key')
    const body = input.text
    const user = {
      id: input.id,
      type: 'user',
      time: { created: Date.now() },
      text: body,
      files: input.files,
    }
    session.messages.push(user)
    session.receivedManagedKey = true
    session.lastVariant = session.lastModel.variant || ''
    await persist()
    emit('session.inbox.delivered', { sessionID: session.id, inboxID: input.id })
    emit('session.execution.started', { sessionID: session.id })

    if (config.fixtureFailure) {
      const error = config.fixtureFailure
      session.messages.push({ type: 'idle', outcome: 'failed', error })
      await persist()
      emit('session.execution.failed', { sessionID: session.id, error })
      return
    }

    if (body.includes('fixture:compaction')) {
      const { auto, background, prune } = config.compaction
      if (auto && !background && !prune) {
        const checkpoint = {
          id: id('msg'),
          type: 'compaction',
          status: 'completed',
          reason: 'auto',
          text: 'Internal summary',
        }
        session.messages.push(checkpoint)
        emit('session.compaction.ended', { sessionID: session.id, reason: 'auto', text: checkpoint.text })
        await finishAnswer(session, 'After compaction.')
      }
      else {
        await finishAnswer(session, 'No compaction.')
      }

      return
    }

    let status
    if (body.includes('fixture:opencode-limit') && provider === 'opencode-go')
      status = 429
    else if (body.includes('fixture:opencode-error'))
      status = 401
    else if (body.includes('fixture:opencode-region') || body.includes('fixture:opencode-unknown-error'))
      status = 400
    if (provider === 'opencode-go' && config.fixtureQuotaError) {
      const error = { ...config.fixtureQuotaError, message: 'Sensitive provider detail' }
      session.messages.push({ type: 'idle', outcome: 'failed', error })
      await persist()
      emit('session.execution.failed', { sessionID: session.id, error })
      return
    }

    if (status) {
      const message = body.includes('fixture:opencode-region')
        ? 'Upstream request failed: This Go model requires Global regions.'
        : 'Sensitive provider detail'
      const error = { type: 'APIError', status, message }
      session.messages.push({ type: 'idle', outcome: 'failed', error })
      await persist()
      emit('session.execution.failed', { sessionID: session.id, error })
      return
    }

    if (body.includes('fixture:opencode-limit')) {
      idle(session)
      await new Promise(resolve => setTimeout(resolve, 100))
    }

    if (body.includes('fixture:opencode-continuation')) {
      session.messages.push({
        id: id('msg'),
        type: 'user',
        time: { created: Date.now() },
        text: 'Continue if you have next steps...',
      })
      await finishAnswer(session, 'Synthetic continuation response')
      return
    }

    if (body.includes('fixture:resumed-child')) {
      const child = id('ses')
      sessions[child] = { id: child, parentID: session.id, messages: [] }
      session.job = { kind: 'subagent', sessionID: session.id, childSessionID: child }
      // A resumed child has no session.created event.
      emit('permission.asked', { sessionID: child, id: 'per_child' })
      await finishAnswer(session, 'Child started.')
      return
    }

    if (body.includes('fixture:opencode-hang') || (config.fixtureHangInitial && session.messages.length === 1)) {
      hanging.add(session.id)
      return
    }

    if (body.includes('fixture:cairn-question')) {
      const config = JSON.parse(process.env.OPENCODE_CONFIG_CONTENT)
      await askCairn(config.mcp.cairn_workspace, [{ id: 'layout', title: 'Which layout?', options: [{ id: 'compact', label: 'Compact' }] }])
      await finishAnswer(session, 'Awaiting input')
      return
    }

    if (body.includes('fixture:opencode-question')) {
      const request = id('frm')
      questions.set(request, session)
      emit('form.created', { form: { id: request, sessionID: session.id } })
      return
    }

    if (body.includes('fixture:plan') && config.experimental?.todo === true) {
      tool(session, 'todowrite', {
        todos: [
          {
            id: '1',
            content: 'Check the workspace',
            status: 'in_progress',
            priority: 'high',
          },
          {
            id: '2',
            content: 'Prepare the status panel',
            status: 'pending',
            priority: 'medium',
          },
          {
            id: '3',
            content: 'Write a changelog',
            status: 'cancelled',
            priority: 'low',
          },
        ],
      }, '[]')
    }

    tool(session, 'shell', { command: 'printf "Workspace ready\\n"' }, 'Workspace ready\n')
    hanging.delete(session.id)
    if (config.fixtureManyDeltas) {
      await finishAnswer(session, '0123456789abcdef'.repeat(4096))
      return
    }

    const answer = config.fixtureReversePromptCompletion
      ? body
      : 'I checked the workspace and prepared a compact status panel. The model and API key were selected through OpenCode.'
    await finishAnswer(session, config.fixtureContinue ? 'first half, ' : answer, body.includes('fixture:opencode-length') ? 'length' : 'stop')
  }

  const server = http.createServer(async (request, response) => {
    const json = (status, value) => {
      response.writeHead(status, { 'content-type': 'application/json' })
      response.end(JSON.stringify(value))
    }

    if (request.headers.authorization !== headers) {
      json(401, { error: 'Unauthorized' })
      return
    }

    const url = new URL(request.url, 'http://localhost')
    if (request.method === 'GET' && url.pathname === '/api/info') {
      json(200, { healthy: true, version: '2.6.4' })
      return
    }

    if (url.pathname === '/api/experimental/migration/v1') {
      json(200, { status: 'completed' })
      return
    }

    if (url.pathname === '/api/plugin') {
      const ready = Date.now() >= readyAt
      json(200, {
        data: ready
          ? [{
              id: 'opencode.config.policy',
              source: { type: 'builtin' },
              features: { server: true },
              state: { status: 'active' },
            }]
          : [],
      })
      return
    }

    if (url.pathname === '/api/integration') {
      const ready = Date.now() >= readyAt
      const listed = ready ? providers.all : providers.all.filter(p => p.id !== 'opencode-go')
      json(200, { data: listed.map(({ id, name }) => ({ id, name })) })
      return
    }

    if (url.pathname === '/api/model') {
      if (auth.openai?.options?.apiKey === 'fixture-no-enabled-models')
        providers.all.find(p => p.id === 'openai').models = {}
      const ready = Date.now() >= readyAt
      const listed = ready ? providers.all : providers.all.filter(p => p.id !== 'opencode-go')
      json(200, { data: listed.flatMap(p => Object.values(p.models).map(model => ({ ...model, providerID: p.id }))) })
      return
    }

    if (url.pathname === '/api/model/default') {
      const providerID = providers.connected.find(p => providers.default[p])
      json(200, { data: { id: providers.default[providerID], providerID } })
      return
    }

    if (request.method === 'GET' && url.pathname === '/api/event') {
      if (config.fixtureHistoricalMedia) {
        const types = url.searchParams.getAll('types')
        if (!types.includes('session.execution.succeeded') || types.includes('session.inbox.enqueued')) {
          json(400, {})
          return
        }
      }

      if (config.fixtureHoldSubscription) {
        await writeFile(path.join(root, 'subscribing'), 'waiting')
        while (!(await readFile(path.join(root, 'release-subscription')).catch(() => null)))
          await new Promise(resolve => setTimeout(resolve, 10))
      }

      response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' })
      response.write('data: {"type":"server.connected","data":{}}\n\n')
      streams.add(response)
      request.on('close', () => streams.delete(response))
      return
    }

    if (url.pathname === '/api/experimental/job') {
      const job = sessions[url.searchParams.get('sessionID')]?.job
      json(200, { data: job && url.searchParams.get('descendants') === 'true' ? [job] : [] })
      return
    }

    if (url.pathname === '/api/session/active') {
      const active = Object.values(sessions).filter(session => session.interrupting)
      json(200, { data: Object.fromEntries(active.map(session => [session.id, {}])) })
      return
    }

    let input = ''
    for await (const chunk of request)
      input += chunk
    const body = input ? JSON.parse(input) : {}
    if (request.method === 'POST' && url.pathname === '/api/session') {
      const session = {
        id: id('ses'),
        location: body.location,
        lastModel: body.model,
        messages: [],
      }
      sessions[session.id] = session
      await persist()
      json(200, { data: { id: session.id, parentID: session.parentID, location: session.location } })
      return
    }

    const denied = url.pathname.match(/^\/api\/session\/(ses_\w+)\/permission\/per_child\/reply$/)
    if (denied && body.decision === 'reject') {
      json(204)
      const parent = sessions[sessions[denied[1]].parentID]
      setTimeout(() => {
        delete parent.job
        void finishAnswer(parent, 'Child finished.')
      }, 400)
      return
    }

    const question = url.pathname.match(/^\/api\/session\/(ses_\w+)\/form\/(frm_\w+)$/)
    if (question && request.method === 'DELETE') {
      const pending = questions.get(question[2])
      if (pending?.id !== question[1]) {
        json(404, {})
        return
      }

      questions.delete(question[2])
      await writeFile(path.join(root, 'form-rejected'), question[2])
      json(204)
      await finishAnswer(pending, url.searchParams.get('message') || 'Form cancelled without guidance.')
      return
    }

    const route = url.pathname.match(/^\/api\/session\/(ses_\w+)(\/message|\/prompt|\/synthetic|\/interrupt|\/model|\/move|\/environment|\/inbox(?:\/msg_\w+)?)?$/)
    const session = route && sessions[route[1]]
    if (!session) {
      json(404, {})
      return
    }

    if (request.method === 'GET' && route[2] === '/inbox') {
      if (config.fixtureInlineBacklog && session.backlog?.length) {
        // Old inbox entries retain inline base64 even with media references.
        const data = 'a'.repeat(4 * 1024 * 1024)
        const payload = { files: [{ data }, { data }, { data }] }
        json(200, { data: session.backlog.map(id => ({ id, type: 'user', payload })) })
        return
      }

      json(200, { data: session.pending ? [session.pending] : [] })
      return
    }

    if (route[2]?.startsWith('/inbox/')) {
      if (request.method === 'DELETE' && session.backlog?.length) {
        session.backlog = session.backlog.filter(id => route[2] !== `/inbox/${id}`)
        await persist()
        json(204)
        return
      }

      if (request.method !== 'DELETE' || route[2] !== `/inbox/${session.pending?.id}`) {
        json(409, {})
        return
      }

      delete session.pending
      await persist()
      json(204)
      return
    }

    if (request.method === 'GET' && route[2] === '/message') {
      const limit = Number(url.searchParams.get('limit'))
      const start = Number(url.searchParams.get('cursor'))
      const messages = [...session.messages].reverse()
      if (config.fixtureLateActivity && messages[1]?.content?.[0]?.text === 'Child finished.')
        await writeFile(path.join(root, 'final-transcript-read'), 'yes')
      if (config.fixtureHistoricalMedia) {
        if (request.headers['x-opencode-capabilities'] !== 'experimental-media-uri') {
          json(400, {})
          return
        }

        // Two older images still inlined by a session without blob storage.
        if (limit > messages.length)
          messages.push(...Array.from({ length: 2 }, () => ({ type: 'user', files: [{ data: 'a'.repeat(8_000_000) }] })))
      }

      json(200, {
        data: messages.slice(start, start + limit),
        cursor: { next: start + limit < messages.length ? String(start + limit) : undefined },
      })
      return
    }

    if (request.method === 'GET') {
      json(200, { data: { id: session.id, parentID: session.parentID, location: session.location } })
      return
    }

    if (route[2] === '/model') {
      session.lastModel = body.model
      await persist()
      json(204)
      return
    }

    if (route[2] === '/interrupt' && config.fixtureAbortError) {
      if (['DelayedInterruption', 'StillActive', 'NoTerminal'].includes(config.fixtureAbortError)) {
        session.interrupting = config.fixtureAbortError !== 'NoTerminal'
        json(200, { interrupted: true })
        if (config.fixtureAbortError === 'DelayedInterruption') {
          await new Promise(resolve => setTimeout(resolve, 125))
          session.messages.push({ type: 'idle', outcome: 'interrupted' })
          session.interrupting = false
          await persist()
          emit('session.execution.interrupted', { sessionID: session.id })
        }

        return
      }

      const interrupted = ['MessageAbortedError', 'StreamAborted', 'StreamFailure'].includes(config.fixtureAbortError)
      if (config.fixtureAbortError.startsWith('Stream')) {
        const type = config.fixtureAbortError === 'StreamAborted' ? 'aborted' : 'provider.auth'
        session.messages.push({
          id: id('msg'),
          type: 'assistant',
          finish: 'error',
          error: { type, message: 'Interrupted' },
          time: { completed: Date.now() },
        })
      }

      const error = interrupted ? undefined : { type: config.fixtureAbortError, message: 'Interrupted' }
      session.messages.push({ type: 'idle', outcome: interrupted ? 'interrupted' : 'failed', error })
      await persist()
      if (!config.fixtureAbortBeforeEvents) {
        emit(interrupted ? 'session.execution.interrupted' : 'session.execution.failed', { sessionID: session.id, error })
        await new Promise(resolve => setTimeout(resolve, 50))
      }

      json(200, { interrupted: true })
      return
    }

    if (route[2] === '/synthetic') {
      if (session.pending && session.pending.id !== body.id) {
        json(409, {})
        return
      }

      const notice = session.pending || { type: 'synthetic', id: id('msg'), text: body.text }
      delete session.pending
      session.messages.push(notice)
      json(200, { data: notice })
      emit('session.execution.started', { sessionID: session.id })
      await finishAnswer(session, 'Continued.')
      return
    }

    if (route[2] === '/prompt') {
      if (config.fixtureSeedBacklog) {
        session.backlog = Array.from({ length: 7 }, () => id('msg'))
        await persist()
        json(503, {})
        return
      }

      if (session.backlog?.length) {
        json(409, {})
        return
      }

      if (session.pending) {
        if (body.id !== session.pending.id) {
          json(409, { error: 'Woke a stale user prompt' })
          return
        }

        const queued = session.pending
        delete session.pending
        json(200, { data: { id: queued.id, sessionID: session.id } })
        await prompt(session, queued)
        return
      }

      if (config.fixtureParkSteer && body.text === 'Park this') {
        session.pending = { ...body, type: 'user' }
        await persist()
        json(200, { data: session.pending })
        await writeFile(path.join(root, 'parked-steer'), body.id)
        return
      }

      if (config.fixtureStopAfterEnqueue || (config.fixtureStopAfterSteer && ['withdraw me', 'fixture:opencode-hang Steer'].includes(body.text))) {
        session.pending = { ...body, type: 'user' }
        await persist()
        json(503, {})
        return
      }

      if (config.fixtureHoldSubscription)
        await writeFile(path.join(root, 'prompt-after-stop'), 'sent')
      json(200, { data: { id: body.id, sessionID: session.id } })
      const fail = () => emit('session.execution.failed', { sessionID: session.id, error: { name: 'FixtureError' } })
      if (config.fixtureReversePromptCompletion) {
        if (!session.firstPrompt) {
          session.firstPrompt = body
          return
        }

        // Both histories must be visible at idle. Complete the second prompt
        // first, so assistant creation time disagrees with submission order.
        session.deferIdle = true
        void (async () => {
          await prompt(session, body)
          await prompt(session, session.firstPrompt)
          session.deferIdle = false
          idle(session)
        })().catch(fail)
      }
      else {
        setTimeout(() => void prompt(session, body).catch(fail), 20)
      }

      return
    }

    json(200, true)
  })
  server.listen(0, '127.0.0.1', () => {
    process.stdout.write(`opencode server listening on http://127.0.0.1:${server.address().port}\n`)
  })
}

main().catch(() => process.exit(1))
