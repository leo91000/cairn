#!/usr/bin/env node
import { randomUUID } from 'node:crypto'
import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'

async function main() {
  const command = process.argv[2]

  if (command === '--version') {
    process.stdout.write('1.5.21\n')
  }
  else if (command !== 'acp') {
    await import('./antigravity.mjs')
  }
  else {
    const lines = createInterface({ input: process.stdin })
    const send = frame => process.stdout.write(`${JSON.stringify({ jsonrpc: '2.0', ...frame })}\n`)
    const warning = 'Error 429, Message: Synthetic refusal, Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.ErrorInfo reason:MODEL_CAPACITY_EXHAUSTED]]'
    const record = `E1201 12:00:00.000001   321 errorreport.go:42] agent executor error: ${warning}\n`
    const capacity = { error_code: 429, status: 'RESOURCE_EXHAUSTED', reason: 'MODEL_CAPACITY_EXHAUSTED' }
    const directory = path.join(os.homedir(), '.gemini/antigravity-cli/log')
    const unrelated = path.join(directory, `acp-worker-unrelated-${process.pid}.log`)
    let sessionId

    for await (const line of lines) {
      const request = JSON.parse(line)
      const respond = result => send({ id: request.id, result })
      if (request.method === 'initialize') {
        process.stderr.write(record)
        respond({ protocolVersion: 1, agentCapabilities: { loadSession: true, sessionCapabilities: { resume: {} } } })
      }
      else if (['session/new', 'session/resume', 'session/load'].includes(request.method)) {
        sessionId = request.params.sessionId ?? randomUUID()
        mkdirSync(directory, { recursive: true })
        writeFileSync(unrelated, '')

        respond({
          sessionId,
          models: {
            currentModelId: 'gemini-4-neon-high',
            availableModels: [{ modelId: 'gemini-4-neon-high' }],
          },
          modes: { currentModeId: 'default' },
        })
      }
      else if (request.method === 'session/prompt') {
        const text = request.params.prompt.map(block => block.text).join('\n')
        if (text.includes('fixture:hold-acp-steer')) {
          appendFileSync('acp-accepted-steering', 'received\n')
        }
        else if (text.includes('fixture:accept-acp-steer')) {
          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:bad-acp-frame')) {
          process.stdout.write('malformed frame\n')
        }
        else if (text.includes('fixture:wrong-acp-id')) {
          send({ id: request.id + 1, result: { stopReason: 'end_turn' } })
        }
        else if (text.includes('fixture:unverified-acp-auth')) {
          send({ id: request.id, error: { code: -32603, message: 'Authentication failed' } })
        }
        else if (text.includes('fixture:unverified-acp-quota')) {
          const damaged = { error_code: '429', status: 'RESOURCE_EXHAUSTED', reason: 'QUOTA_EXHAUSTED' }
          const eof = text.includes('fixture:unverified-acp-quota-eof')
          if (text.includes('fixture:unverified-acp-quota-empty'))
            process.stderr.write('AGY_ERROR: {}\n')
          if (text.includes('fixture:unverified-acp-quota-damaged') || eof)
            await new Promise(resolve => process.stderr.write(`AGY_ERROR: ${JSON.stringify(damaged)}\n`, resolve))

          if (eof) {
            await new Promise(resolve => process.stdout.end(resolve))
            process.exit(3)
          }

          const message = 'Error 429, Message: Individual quota reached, Status: RESOURCE_EXHAUSTED'
          send({ id: request.id, error: { code: -32603, message } })
        }
        else if (text.includes('fixture:invalid-acp-diagnostic-fields') || text.includes('fixture:empty-acp-diagnostic')) {
          const diagnostic = text.includes('fixture:empty-acp-diagnostic') ? {} : { error_code: '429', status: [] }
          process.stderr.write(`AGY_ERROR: ${JSON.stringify(diagnostic)}\n`)
          send({ id: request.id, error: { code: -32603, message: warning } })
        }
        else if (text.includes('fixture:embedded-acp-diagnostic')) {
          const delay = text.includes('fixture:embedded-acp-diagnostic-valid') ? '19s' : []
          const embedded = `Error 429: ${JSON.stringify({
            error: {
              code: 429,
              status: 'RESOURCE_EXHAUSTED',
              details: [
                { '@type': 'type.googleapis.com/google.rpc.ErrorInfo', 'reason': 'MODEL_CAPACITY_EXHAUSTED' },
                { '@type': 'type.googleapis.com/google.rpc.RetryInfo', 'retryDelay': delay },
              ],
            },
          })}`
          if (text.includes('fixture:embedded-acp-diagnostic-warning')) {
            process.stderr.write(`E1201 12:00:00.000001   321 errorreport.go:42] agent executor error: ${embedded}\n`)
            send({
              method: 'session/update',
              params: {
                sessionId,
                update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `\n⚠ agent executor error: ${embedded}\n` } },
              },
            })
            respond({ stopReason: 'end_turn' })
          }
          else {
            process.stderr.write(`AGY_ERROR: ${JSON.stringify({ ...capacity, short_error: embedded })}\n`)
            send({ id: request.id, error: { code: -32603, message: 'Synthetic capacity refusal' } })
          }
        }
        else if (['fixture:malformed-acp-update', 'fixture:malformed-acp-reply-error', 'fixture:malformed-acp-prompt-result', 'fixture:malformed-acp-text-chunk', 'fixture:nontext-acp-chunk'].some(marker => text.includes(marker))) {
          if (text.includes('fixture:malformed-acp-update')) {
            const params = text.includes('fixture:malformed-acp-update-params') ? [] : { sessionId, update: {} }
            send({ method: 'session/update', params })
          }

          if (text.includes('fixture:malformed-acp-text-chunk') || text.includes('fixture:nontext-acp-chunk')) {
            const content = text.includes('fixture:nontext-acp-chunk')
              ? { type: 'resource_link', name: 'Report', uri: 'file:///example/report.txt' }
              : { type: 'text', text: [] }
            send({ method: 'session/update', params: { sessionId, update: { sessionUpdate: 'agent_message_chunk', content } } })
          }

          process.stderr.write(`AGY_ERROR: ${JSON.stringify(capacity)}\n`)
          if (text.includes('fixture:malformed-acp-reply-error')) {
            send({ id: request.id, error: {} })
          }
          else if (text.includes('fixture:malformed-acp-prompt-result')) {
            respond({})
          }
          else {
            send({ id: request.id, error: { code: -32603, message: 'Synthetic capacity refusal' } })
          }
        }
        else {
          if (text.includes('fixture:structured-acp-refusal')) {
            process.stderr.write(record)
            process.stderr.write(`AGY_ERROR: ${JSON.stringify({
              ...capacity,
              retryable: false,
              retryDelay: '21s',
              error_id: '13fc9f67-e977-4cf5-b873-ea8da69cc5ec',
            })}\n`)
          }
          else if (text.includes('fixture:damaged-acp-diagnostic') || text.includes('fixture:damaged-acp-after-valid')) {
            process.stderr.write(record)
            const first = text.includes('fixture:damaged-acp-after-valid') ? `AGY_ERROR: ${JSON.stringify(capacity)}\n` : ''
            process.stderr.write(`${first}AGY_ERROR: malformed diagnostic\n`)
          }
          else if (text.includes('fixture:invalid-acp-retry-veto')) {
            process.stderr.write(record)
            process.stderr.write(`AGY_ERROR: ${JSON.stringify({ ...capacity, retryable: 'false' })}\n`)
          }
          else if (text.includes('fixture:invalid-acp-retry-delay')) {
            process.stderr.write(record)
            process.stderr.write(`AGY_ERROR: ${JSON.stringify({
              ...capacity,
              error: { details: [{ '@type': 'type.googleapis.com/google.rpc.RetryInfo', 'retryDelay': [] }] },
            })}\n`)
          }
          else if (text.includes('fixture:worker-stderr-acp-capacity')) {
            process.stderr.write(record)
          }
          else if (text.includes('fixture:unrelated-acp-warning')) {
            appendFileSync(unrelated, record)
          }

          const chunk = text => send({
            method: 'session/update',
            params: {
              sessionId,
              update: {
                sessionUpdate: 'agent_message_chunk',
                content: { type: 'text', text },
              },
            },
          })
          const warningChunk = `\n⚠ agent executor error: ${warning}\n`
          const literal = text.includes('fixture:literal-before-acp-refusal')
          const surround = literal || ['fixture:stale-acp-warning', 'fixture:unrelated-acp-warning']
            .some(marker => text.includes(marker))
          if (surround) {
            chunk('Before the diagnostic example.')
          }

          chunk(warningChunk)
          if (surround) {
            chunk('After the diagnostic example.')
          }

          if (literal) {
            process.stderr.write(record)
            chunk(warningChunk)
          }

          respond({ stopReason: 'end_turn', usage: { inputTokens: 10 } })
        }
      }
      else if (typeof request.id === 'number') {
        respond({})
      }
    }
  }
}

main().catch((error) => {
  process.stderr.write(`${error.message}\n`)
  process.exitCode = 1
})
