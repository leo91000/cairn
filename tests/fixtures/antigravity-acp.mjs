#!/usr/bin/env node
import { randomUUID } from 'node:crypto'
import { mkdirSync, writeFileSync } from 'node:fs'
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
    let sessionId

    for await (const line of lines) {
      const request = JSON.parse(line)
      const respond = result => send({ id: request.id, result })
      if (request.method === 'initialize') {
        respond({ protocolVersion: 1, agentCapabilities: { loadSession: true, sessionCapabilities: { resume: {} } } })
      }
      else if (['session/new', 'session/resume', 'session/load'].includes(request.method)) {
        sessionId = request.params.sessionId ?? randomUUID()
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
        if (text.includes('fixture:bad-acp-frame')) {
          process.stdout.write('malformed frame\n')
        }
        else if (text.includes('fixture:wrong-acp-id')) {
          send({ id: request.id + 1, result: { stopReason: 'end_turn' } })
        }
        else if (text.includes('fixture:structured-acp-refusal')) {
          const warning = 'Error 429, Message: Synthetic refusal, Status: RESOURCE_EXHAUSTED, Details: [map[@type:type.googleapis.com/google.rpc.ErrorInfo reason:MODEL_CAPACITY_EXHAUSTED]]'
          const directory = path.join(os.homedir(), '.gemini/antigravity-cli/log')
          mkdirSync(directory, { recursive: true })
          writeFileSync(path.join(directory, `acp-worker-fixture-${process.pid}.log`), `E1201 12:00:00.000001   321 errorreport.go:42] agent executor error: ${warning}\n`)
          process.stderr.write(`AGY_ERROR: ${JSON.stringify({
            error_code: 429,
            status: 'RESOURCE_EXHAUSTED',
            reason: 'MODEL_CAPACITY_EXHAUSTED',
            retryable: false,
            retryDelay: '21s',
            error_id: '13fc9f67-e977-4cf5-b873-ea8da69cc5ec',
          })}\n`)
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: {
                sessionUpdate: 'agent_message_chunk',
                content: { type: 'text', text: `\n⚠ agent executor error: ${warning}\n` },
              },
            },
          })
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
