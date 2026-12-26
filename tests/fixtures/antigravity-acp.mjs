#!/usr/bin/env node
import { randomUUID } from 'node:crypto'
import {
  appendFileSync,
  closeSync,
  existsSync,
  mkdirSync,
  writeFileSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { setTimeout as delay } from 'node:timers/promises'

async function main() {
  const command = process.argv[2]

  if (command === '--version') {
    process.stdout.write(`${process.env.CAIRN_AGY_FIXTURE_VERSION || '1.5.21'}\n`)
  }
  else if (command !== 'acp' || process.argv.includes('--login')) {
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
    let interruptedPrompt

    function reportCompactQuota() {
      const refusal = {
        ...capacity,
        reason: 'QUOTA_EXHAUSTED',
        quotaResetTimeStamp: '2030-11-28T08:35:49Z',
      }
      process.stderr.write(`AGY_ERROR: ${JSON.stringify(refusal)}\n`)
    }

    for await (const line of lines) {
      const request = JSON.parse(line)
      const respond = result => send({ id: request.id, result })
      if (request.method === 'initialize') {
        if (existsSync('hold-acp-initialize')) {
          writeFileSync('acp-initialization-received', '')
          continue
        }

        process.stderr.write(record)
        respond({ protocolVersion: 1, agentCapabilities: { loadSession: true, sessionCapabilities: { resume: {} } } })
      }
      else if (['session/new', 'session/resume', 'session/load'].includes(request.method)) {
        sessionId = request.params.sessionId ?? randomUUID()
        mkdirSync(directory, { recursive: true })
        writeFileSync(unrelated, '')

        if (existsSync('compact-test')) {
          send({
            method: 'session/update',
            params: { sessionId, update: { sessionUpdate: 'available_commands_update', availableCommands: [{ name: 'compact' }] } },
          })
        }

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
        const update = update => send({ method: 'session/update', params: { sessionId, update } })
        if (text === '/compact' && existsSync('compact-quota')) {
          reportCompactQuota()
          respond({ stopReason: 'end_turn', usage: { outputTokens: 0 } })
          continue
        }

        if (text === '/compact') {
          interruptedPrompt = { id: request.id, compact: true }
          writeFileSync('compact-started', '')
          continue
        }

        if (text.includes('fixture:large-acp-answer')) {
          appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'a'.repeat(4_100_000) } })
          respond({ stopReason: 'end_turn' })
          continue
        }

        if (text.includes('fixture:escaped-acp-answer')) {
          const chunk = { type: 'text', text: '\0'.repeat(1_000_000) }
          for (let i = 0; i < 8; i++) {
            update({ sessionUpdate: 'agent_message_chunk', content: chunk })
          }

          respond({ stopReason: 'end_turn' })
          continue
        }

        if (text.includes('fixture:many-acp-answer-chunks')) {
          for (let i = 0; i < 2500; i++) {
            update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'a'.repeat(50) } })
          }

          respond({ stopReason: 'end_turn' })
          continue
        }

        if (text.includes('fixture:acp-stderr-quota-end-turn')) {
          process.stderr.write(`AGY_ERROR: ${JSON.stringify({ ...capacity, reason: 'QUOTA_EXHAUSTED' })}\n`)
          respond({ stopReason: 'end_turn' })
          continue
        }

        if (text.includes('fixture:side-stderr-quota')) {
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Partial side text' } })
          process.stderr.write(`AGY_ERROR: ${JSON.stringify({ ...capacity, reason: 'QUOTA_EXHAUSTED' })}\n`)
          respond({ stopReason: 'end_turn' })
          continue
        }

        const presented = /fixture:acp-presented=([\w-]+)/.exec(text)?.[1]
        if (presented) {
          // agy 1.6.3 shows a message for the user and logs the provider error.
          const say = text => update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text } })
          const message = 'You have exhausted your quota on this model.'
          const quota = warning.replace('reason:MODEL_CAPACITY_EXHAUSTED', 'metadata:map[quotaResetTimeStamp:2030-11-28T08:35:49Z] reason:QUOTA_EXHAUSTED')
          const log = error => process.stderr.write(record.replace(warning, error))
          const usage = { inputTokens: 3, outputTokens: 4 }
          const launch = (status, name = 'invoke_subagent') => update({
            sessionUpdate: 'tool_call',
            toolCallId: 'launch-1',
            // Real releases name native tools only in the title.
            title: `Run ${name}`,
            kind: 'other',
            status,
            rawInput: { Role: 'Reviewer', Prompt: 'Review the diff.' },
          })
          const noise = () => {
            for (let i = 0; i < 200; i++)
              process.stderr.write(`E1201 12:00:00.000001   321 noise.go:1] ${'x'.repeat(1000)}\n`)
          }

          const cases = {
            'quota': () => {
              log(quota)
              say(`\n⚠ ${message}\n`)
            },
            'detailed': () => {
              log(warning)
              say(`\n⚠ Our servers are experiencing high traffic right now. (agent executor error: ${warning})\n`)
            },
            'after-literal': () => {
              say(`\n⚠ ${message}\n`)
              say('That was an example.')
              log(quota)
              say(`\n⚠ ${message}\n`)
            },
            'capped': () => {
              const header = record.slice(0, record.indexOf(warning))
              process.stderr.write(`${header}${quota.padEnd(15_000 - header.length - 1, 'x')}\n`)
              say(`\n⚠ ${message}\n`)
            },
            'unrecorded': () => say(`\n⚠ ${message}\n`),
            'unknown-format': () => {
              log(quota)
              say(message)
            },
            'silent': () => log(quota),
            'literal': () => say(`\n⚠ ${message}\n`),
            'literal-then-tool': () => {
              say(`\n⚠ ${message}\n`)
              update({
                sessionUpdate: 'tool_call',
                toolCallId: 'cmd-1',
                name: 'run_command',
                kind: 'execute',
                status: 'completed',
                rawInput: { CommandLine: 'true' },
              })
              say('All done.')
            },
            'late-silent': () => {},
            'noisy-log': () => {
              noise()
              say(`\n⚠ ${message}\n`)
              noise()
            },
            'failed-launch': () => {
              launch('failed')
              log(quota)
              say(message)
            },
            'subagent-silent': () => {
              launch('completed')
              log(quota)
            },
            'subagent-woke-main': () => {
              launch('completed')
              log(quota.replace('map[quota', 'map[quotaResetDelay:2h1.5s quota'))
              say(`\n⚠ ${message}\n`)
              log(quota.replace('map[quota', 'map[quotaResetDelay:2h1.1s quota'))
              say(`\n⚠ ${message}\n`)
            },
            'subagent-then-answer': () => {
              launch('completed')
              log(quota)
              say(`\n⚠ ${message}\n`)
              say('The reviewer finished.')
            },
            'subagent-noisy-log': async () => {
              launch('completed')
              log(quota)
              say(`\n⚠ ${message}\n`)
              await delay(200)
              noise()
              say('The reviewer finished.')
            },
            'subagent-other-error': () => {
              launch('completed')
              log(quota)
              say(`\n⚠ ${message}\n`)
              log(warning)
              say('The reviewer failed.')
            },
            'subagent-between-refusals': () => {
              launch('completed')
              log(quota)
              say(`\n⚠ ${message}\n`)
              log(warning)
              log(quota)
              say(`\n⚠ ${message}\n`)
            },
            'subagent-ambiguous': () => {
              launch('completed')
              log(quota)
              log(warning)
              say('\n⚠ The request failed.\n')
            },
            'subagent-late-log': () => {
              launch('completed')
              say(`\n⚠ ${message}\n`)
              say('The reviewer finished.')
            },
            'subagent-unmatched': () => {
              launch('completed')
              log(quota)
              say(`\n⚠ agent executor error: ${warning}\n`)
            },
            'subagent-resumed': () => {
              launch('completed', 'send_message')
              log(quota)
              say('The reviewer failed.')
            },
            // The delay lets the test queue a second prompt.
            'start-swarm': async () => {
              launch('completed', 'swarm')
              await delay(1500)
              say('Started.')
            },
            'start-subagent': async () => {
              launch('completed')
              await delay(1500)
              say('Started.')
            },
            'earlier-subagent': () => {
              log(quota)
              say('Second answer.')
            },
            'subagent': () => {
              launch('completed')
              log(quota)
              say('The reviewer failed.')
            },
          }
          await cases[presented]()
          respond({ stopReason: 'end_turn', ...(['unrecorded', 'late-silent'].includes(presented) ? {} : { usage }) })
          if (['late-silent', 'subagent-late-log'].includes(presented)) {
            await delay(200)
            log(quota)
          }

          continue
        }

        if (text.includes('fixture:hold-main-for-side')) {
          // Ending the main turn expires any side question still in progress.
          const deadline = Date.now() + 20_000
          while (!existsSync('acp-side-settled')) {
            if (Date.now() >= deadline) {
              process.stdin.destroy()
              throw new Error('Timed out waiting for the side question to settle')
            }

            await delay(10)
          }

          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Main answer' } })
          respond({ stopReason: 'end_turn' })
          continue
        }

        const hold = () => {
          interruptedPrompt = {
            id: request.id,
            step: text.includes('fixture:late-acp-step'),
            stopReason: /fixture:late-acp-stop=(\w+)/.exec(text)?.[1]
              ?? (text.includes('fixture:late-acp-completion') ? 'end_turn' : 'cancelled'),
            wait: text.includes('fixture:late-acp-step-without-reply'),
            permission: text.includes('fixture:acp-permission-on-stop'),
            literal: text.includes('fixture:late-acp-literal'),
            burst: text.includes('fixture:late-acp-answer-burst'),
            completeTool: text.includes('fixture:late-tool-completion'),
            saturated: text.includes('fixture:saturate-stop-steps'),
            file: text.includes('fixture:late-acp-file-effects'),
            replaceFile: text.includes('fixture:initially-finished-file'),
            nativeWarning: text.includes('fixture:late-acp-native-warning'),
            afterStopBudget: text.includes('fixture:late-acp-after-stop-budget'),
            warning: ['fixture:late-acp-warning', 'fixture:late-acp-literal', 'fixture:late-acp-native-warning']
              .some(marker => text.includes(marker)),
          }
          appendFileSync('acp-accepted-steering', 'received\n')
        }

        if (text.includes('fixture:acp-oauth') || text.startsWith('Your access was renewed after an expired token.')) {
          appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          const expired = path.join(directory, 'expired-fixture-token')
          if (text.includes('fixture:acp-oauth-expired') && !existsSync(expired)) {
            writeFileSync(expired, '')
            if (text.includes('fixture:acp-oauth-accepted')) {
              update({ sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'Started work' } })
            }

            process.stderr.write('AGY_ERROR: {"error_code":0,"short_error":"oauth2: token expired and refresh token is not set"}\n')
            send({ id: request.id, error: { code: -32603, message: 'Synthetic expiry' } })
          }
          else {
            respond({ stopReason: 'end_turn' })
          }
        }
        else if (text.includes('fixture:acp-native-limit') || text.includes('fixture:acp-diagnostic-stop-race')) {
          appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          const delayed = text.includes('fixture:acp-diagnostic-stop-race')
          update({
            sessionUpdate: 'agent_message_chunk',
            content: {
              type: 'text',
              text: delayed ? `\n⚠ agent executor error: ${warning}\n` : 'Partial answer',
            },
          })
          respond({ stopReason: 'max_tokens' })
          if (delayed) {
            await new Promise(resolve => setTimeout(resolve, 100))
            writeFileSync('acp-terminal-reply-sent', '')
          }
        }
        else if (text.includes('fixture:acp-interleaved-tools')) {
          appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Running the tests.' } })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'cmd-1',
            name: 'run_command',
            kind: 'execute',
            status: 'in_progress',
            rawInput: { CommandLine: 'cargo test' },
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'cmd-1',
            status: 'completed',
            rawOutput: { output: 'ok' },
          })
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '\n\n' } })
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'All checks passed.' } })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'cmd-1',
            title: 'Updated label',
          })
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: ' Ready to merge.' } })
          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:acp-subagent')) {
          appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          // agy names native tools only in their title; the call returns once the child starts.
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'launch-1',
            title: 'Run invoke_subagent',
            kind: 'other',
            status: 'in_progress',
            rawInput: { Role: 'Reviewer', Prompt: 'Review the diff.' },
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'launch-1',
            status: 'completed',
            rawOutput: { output: 'Subagent started.' },
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'launch-2',
            title: 'Running invoke_subagent',
            kind: 'other',
            status: 'in_progress',
            rawInput: { Role: 'Tester', Prompt: 'Run the tests.' },
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'launch-2',
            status: 'failed',
            rawOutput: 'Model unavailable.',
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'launch-3',
            title: 'Run swarm',
            kind: 'other',
            status: 'completed',
            rawInput: { action: 'add', name: 'fixer', brief: 'Fix lint.' },
            rawOutput: { output: 'Worker added.' },
          })
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'The reviewer approved the diff.' } })
          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:acp-text-before-final-tool')) {
          appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Waiting for the background job.' } })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'cmd-1',
            name: 'run_command',
            kind: 'execute',
            status: 'completed',
            rawInput: { CommandLine: 'echo done' },
            rawOutput: { output: 'done' },
          })
          if (text.includes('fixture:acp-trailing-whitespace')) {
            update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '  \n' } })
          }

          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:acp-oversized-tool-after-text')) {
          const payload = 'x'.repeat(12 * 1024 * 1024)
          for (const toolCallId of ['big-1', 'big-2']) {
            update({
              sessionUpdate: 'tool_call',
              toolCallId,
              name: 'run_command',
              kind: 'execute',
              status: 'in_progress',
              rawInput: { CommandLine: payload },
            })
          }

          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Partial before' } })
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: ' oversized tool.' } })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'big-3',
            name: 'run_command',
            kind: 'execute',
            status: 'in_progress',
            rawInput: { CommandLine: payload },
          })
          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:acp-interleaved-cancel')) {
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'First part' } })
          interruptedPrompt = {
            id: request.id,
            stopReason: 'cancelled',
            interleavedCancel: true,
          }
          writeFileSync('acp-interleaved-cancel-ready', '')
        }
        else if (text.includes('fixture:acp-long-disk-error')) {
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'disk-error',
            kind: 'edit',
            name: 'write_file',
            status: 'failed',
            rawInput: { Path: 'target.txt' },
            rawOutput: `${'x'.repeat(2200)} PRIVATE FILE DIAGNOSTIC EDQUOT`,
          })
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Handled the failed write.' } })
          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:acp-file-projection')) {
          const read = { Path: 'read.txt' }
          const write = { Path: 'write.txt', Content: 'synthetic-write-body', Overwrite: true }
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'read',
            kind: 'read',
            name: 'read_file',
            title: 'File read.txt',
            rawInput: read,
            args: read,
            status: 'pending',
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'read',
            status: 'completed',
            rawOutput: 'synthetic-read-body',
            content: [{ type: 'content', content: { type: 'text', text: 'synthetic-read-body' } }],
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'file-search',
            kind: 'search',
            name: 'grep_search',
            args: { Path: 'read.txt', Query: 'private-file-search-query' },
            status: 'pending',
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'file-search',
            status: 'completed',
            rawOutput: 'private-file-search-result',
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'web-search',
            kind: 'search',
            name: 'search_web',
            args: { query: 'example query' },
            status: 'pending',
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'web-search',
            status: 'completed',
            rawOutput: 'Example web result',
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'write',
            kind: 'edit',
            name: 'write_file',
            title: 'File write.txt',
            rawInput: write,
            args: write,
            status: 'pending',
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'write',
            status: 'completed',
            rawOutput: {},
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'write',
            content: [{ type: 'diff', path: 'write.txt', newText: 'synthetic-write-body' }],
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'write',
            content: [
              { type: 'diff', path: 'write.txt', newText: 'synthetic-write-body' },
              {
                type: 'diff',
                path: 'additional.txt',
                oldText: 'before',
                newText: 'synthetic-write-body',
              },
            ],
          })
          for (const [file, args] of [
            ['created.txt', { Path: './created.txt', Overwrite: false }],
            ['default-create.txt', { Path: 'default-create.txt' }],
            ['appended.txt', { Path: 'appended.txt', Append: true }],
          ]) {
            update({
              sessionUpdate: 'tool_call',
              toolCallId: file,
              kind: 'edit',
              name: 'write_file',
              title: 'Write a file',
              args: { ...args, Content: 'synthetic-write-body' },
              status: 'pending',
            })
            const diff = [{ type: 'diff', path: file, newText: 'synthetic-write-body' }]
            update({
              sessionUpdate: 'tool_call_update',
              toolCallId: file,
              status: 'completed',
              content: diff,
            })
            update({
              sessionUpdate: 'tool_call_update',
              toolCallId: file,
              title: 'Wrote a file',
              content: diff,
            })
          }

          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'failed-read',
            kind: 'read',
            name: 'read_file',
            status: 'failed',
            rawInput: { Path: 'missing.txt' },
            rawOutput: 'File missing.txt was not found',
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'oversized-error',
            kind: 'read',
            name: 'read_file',
            status: 'failed',
            rawInput: { Path: 'oversized.txt' },
            rawOutput: `${'x'.repeat(2040)}private-fixture-value`,
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'late-command',
            kind: 'execute',
            name: 'run_command',
            status: 'completed',
            rawInput: { CommandLine: 'printf late-tool' },
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'late-command',
            rawOutput: { output: 'late command output' },
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'large-command',
            kind: 'execute',
            name: 'run_command',
            status: 'completed',
            rawInput: { CommandLine: 'printf large-tool' },
            rawOutput: { output: 'ordinary output '.repeat(200) },
          })
          update({ sessionUpdate: 'tool_call_update', toolCallId: 'large-command', title: 'Updated display label' })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'location-only',
            kind: 'read',
            name: 'read_file',
            status: 'completed',
            locations: [{ path: 'old-location.txt' }],
          })
          update({ sessionUpdate: 'tool_call_update', toolCallId: 'location-only', locations: [{ path: 'new-location.txt' }] })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'mixed-content',
            kind: 'execute',
            name: 'run_command',
            status: 'completed',
            rawInput: { CommandLine: 'printf mixed-tool' },
            content: [
              { type: 'diff', path: 'mixed.txt', newText: 'synthetic-write-body' },
              { type: 'content', content: { type: 'text', text: 'mixed output' } },
            ],
          })
          update({ sessionUpdate: 'tool_call_update', toolCallId: 'mixed-content', title: 'Updated command title' })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'delete-file',
            kind: 'delete',
            name: 'delete_file',
            status: 'completed',
            rawInput: { Path: 'removed.txt' },
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'delete-file',
            content: [{
              type: 'diff',
              path: 'removed.txt',
              oldText: 'previous file',
              newText: '',
            }],
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'mcp',
            kind: 'other',
            name: 'call_mcp_tool',
            status: 'pending',
            rawInput: { ServerName: 'fixture', ToolName: 'example', Arguments: { visible: true } },
          })
          update({
            sessionUpdate: 'tool_call_update',
            toolCallId: 'mcp',
            name: null,
            rawInput: null,
            status: 'completed',
            rawOutput: { retained: true },
          })
          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:acp-retry-before-ack')) {
          appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          const refused = path.join(directory, 'first-acp-refusal')
          if (existsSync(refused)) {
            hold()
          }
          else {
            writeFileSync(refused, '')
            process.stderr.write(`AGY_ERROR: ${JSON.stringify(capacity)}\n`)
            send({ id: request.id, error: { code: -32603, message: 'Synthetic capacity' } })
          }
        }
        else if (text.includes('fixture:acp-close-input-on-stop')) {
          const withTool = text.includes('fixture:acp-close-input-on-stop-with-tool')
          if (withTool) {
            update({
              sessionUpdate: 'tool_call',
              toolCallId: 'tool-after-close',
              kind: 'execute',
              status: 'in_progress',
              rawInput: { CommandLine: 'printf finished' },
            })
          }

          lines.close()
          closeSync(0)
          writeFileSync('acp-closed-input', '')
          const deadline = Date.now() + 2000
          while (!existsSync('acp-send-after-close') && Date.now() < deadline) {
            await delay(10)
          }

          if (withTool) {
            update({
              sessionUpdate: 'tool_call_update',
              toolCallId: 'tool-after-close',
              status: 'completed',
              rawOutput: { output: 'finished after stdin closed' },
            })
          }

          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:hold-acp-steer')) {
          if (text.includes('fixture:initially-finished-file')) {
            update({
              sessionUpdate: 'tool_call',
              toolCallId: 'late-file-write',
              kind: 'edit',
              name: 'write_file',
              status: 'completed',
              content: [{ type: 'diff', path: 'old-stop.txt', newText: 'synthetic write' }],
            })
          }

          if (text.includes('fixture:cancel-open-tool')) {
            const finished = text.includes('fixture:initially-finished-tool')
            update({
              sessionUpdate: 'tool_call',
              toolCallId: 'running-tool',
              name: 'run_command',
              kind: 'execute',
              status: finished ? 'completed' : 'in_progress',
              rawInput: { CommandLine: 'printf fixture-tool' },
              ...(finished ? { rawOutput: { output: 'finished before Stop' } } : {}),
            })
          }

          hold()
        }
        else if (text.includes('fixture:accept-acp-steer')) {
          appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:acp-reject-before-admission')) {
          const error = text.includes('fixture:acp-reject-before-admission-missing')
            ? { code: -32002, message: 'Session unavailable', data: { sessionId } }
            : { code: -32602, message: 'ACP parameters rejected' }
          send({ id: request.id, error })
        }
        else if (text.includes('fixture:bad-acp-frame')) {
          process.stdout.write('malformed frame\n')
        }
        else if (text.includes('fixture:wrong-acp-id')) {
          send({ id: request.id + 1, result: { stopReason: 'end_turn' } })
        }
        else if (text.includes('fixture:acp-interrupted-answer')) {
          for (const text of ['First part, ', 'second part.']) {
            update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text } })
          }

          if (text.includes('fixture:acp-interrupted-answer-eof')) {
            await new Promise(resolve => process.stdout.end(resolve))
            process.exit(3)
          }
          else {
            process.stdout.write('malformed frame\n')
          }
        }
        else if (text.includes('fixture:unfinished-acp-tool')) {
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'finished-tool',
            kind: 'execute',
            status: 'completed',
            rawInput: { CommandLine: 'printf finished' },
            rawOutput: { output: 'finished' },
          })
          update({
            sessionUpdate: 'tool_call',
            toolCallId: 'unfinished-tool',
            kind: 'execute',
            status: 'in_progress',
            rawInput: { CommandLine: 'printf unfinished' },
            rawOutput: { output: 'partial output' },
          })

          if (text.includes('fixture:unfinished-acp-tool-eof')) {
            await new Promise(resolve => process.stdout.end(resolve))
            process.exit(3)
          }
          else if (text.includes('fixture:unfinished-acp-tool-internal')) {
            send({ id: request.id, error: { code: -32603, message: 'ACP process error' } })
          }
          else if (text.includes('fixture:unfinished-acp-tool-invalid')) {
            respond({ stopReason: 'unrecognized' })
          }
          else {
            respond({ stopReason: 'max_tokens' })
          }
        }
        else if (text.includes('fixture:multiple-acp-native-warnings')) {
          const quota = warning.replace('MODEL_CAPACITY_EXHAUSTED', 'QUOTA_EXHAUSTED')
          for (const diagnostic of [quota, warning]) {
            process.stderr.write(record.replace(warning, diagnostic))
            update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `\n⚠ agent executor error: ${diagnostic}\n` } })
          }

          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:damaged-acp-go-details')) {
          const suffix = text.includes('fixture:damaged-acp-go-details-missing-reason')
            ? ', Details: [map[@type:type.googleapis.com/google.rpc.ErrorInfo domain:fixture]]'
            : ', Details: '
          const short_error = `Error 429, Message: Synthetic refusal, Status: RESOURCE_EXHAUSTED${suffix}`
          process.stderr.write(`AGY_ERROR: ${JSON.stringify({ ...capacity, short_error })}\n`)
          send({ id: request.id, error: { code: -32603, message: 'Synthetic capacity refusal' } })
        }
        else if (text.includes('fixture:invalid-acp-legacy-errorinfo')) {
          const invalid = warning.replace(' reason:MODEL_CAPACITY_EXHAUSTED', ' metadata:false reason:MODEL_CAPACITY_EXHAUSTED')
          process.stderr.write(record.replace(warning, invalid))
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `\n⚠ agent executor error: ${invalid}\n` } })
          respond({ stopReason: 'end_turn' })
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
        else if (text.includes('fixture:verified-acp-disk-warning')) {
          const disk = 'Could not save PRIVATE ACP WORKSPACE: EDQUOT'
          process.stderr.write(`E1201 12:00:00.000001   321 errorreport.go:42] agent executor error: ${disk}\n`)
          update({ sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `\n⚠ agent executor error: ${disk}\n` } })
          respond({ stopReason: 'end_turn' })
        }
        else if (text.includes('fixture:embedded-acp-diagnostic')) {
          const validDelay = ['valid', 'trailing', 'overflow'].some(caseName => text.includes(`fixture:embedded-acp-diagnostic-${caseName}`))
          const delay = validDelay ? '19s' : []
          let embedded = `Error 429: ${JSON.stringify({
            error: {
              code: 429,
              status: 'RESOURCE_EXHAUSTED',
              details: [
                { '@type': 'type.googleapis.com/google.rpc.ErrorInfo', 'reason': 'MODEL_CAPACITY_EXHAUSTED' },
                { '@type': 'type.googleapis.com/google.rpc.RetryInfo', 'retryDelay': delay },
              ],
            },
          })}`
          if (text.includes('fixture:embedded-acp-diagnostic-trailing'))
            embedded += '\n{"error":'
          if (text.includes('fixture:embedded-acp-diagnostic-overflow'))
            embedded += ' '.repeat(16_384)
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
          if (['fixture:operational-acp-refusal', 'fixture:partial-acp-paid-refusal'].some(marker => text.includes(marker))
            || text.startsWith('Continue from the saved Antigravity conversation.')) {
            appendFileSync('agy-fixture.jsonl', `${JSON.stringify({ type: 'acp_prompt', sessionId, text })}\n`)
          }

          if (text.includes('fixture:structured-acp-refusal')) {
            process.stderr.write(record)
            const metadata = {
              retryable: false,
              retryDelay: '21s',
              error_id: '13fc9f67-e977-4cf5-b873-ea8da69cc5ec',
            }
            let diagnostic = { ...capacity, ...metadata }
            if (text.includes('fixture:structured-acp-refusal-nested')) {
              diagnostic = {
                ...capacity,
                retryable: true,
                retryDelay: '1s',
                error: metadata,
              }
            }

            if (text.includes('fixture:structured-acp-refusal-embedded'))
              diagnostic = { short_error: `Error 429: ${JSON.stringify({ error: diagnostic })}` }
            process.stderr.write(`AGY_ERROR: ${JSON.stringify(diagnostic)}\n`)
          }
          else if (text.includes('fixture:empty-acp-with-warning')) {
            process.stderr.write(record)
            process.stderr.write('AGY_ERROR: {}\n')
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
          else if (text.includes('fixture:invalid-acp-quota-detail')) {
            process.stderr.write(record)
            process.stderr.write(`AGY_ERROR: ${JSON.stringify({
              ...capacity,
              error: { details: [{ '@type': 'type.googleapis.com/google.rpc.QuotaFailure', 'violations': [false] }] },
            })}\n`)
          }
          else if (['fixture:worker-stderr-acp-capacity', 'fixture:operational-acp-refusal', 'fixture:partial-acp-paid-refusal']
            .some(marker => text.includes(marker))) {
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
          const surround = literal || ['fixture:stale-acp-warning', 'fixture:unrelated-acp-warning', 'fixture:partial-acp-paid-refusal']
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
      else if (request.method === 'session/cancel' && interruptedPrompt !== undefined) {
        if (interruptedPrompt.compact) {
          if (existsSync('compact-closed'))
            process.exit(0)
          const result = existsSync('compact-completed') || existsSync('compact-late-quota')
            ? { stopReason: 'end_turn', usage: { outputTokens: 32 } }
            : { stopReason: 'cancelled' }
          send({ id: interruptedPrompt.id, result })
          continue
        }

        if (interruptedPrompt.permission) {
          send({
            method: 'session/request_permission',
            id: 'stop-permission',
            params: {
              sessionId,
              options: [{ optionId: 'remember', kind: 'reject_always', name: 'Always reject' }],
              toolCall: { toolCallId: 'stopping' },
            },
          })
          continue
        }

        await new Promise(resolve => setTimeout(resolve, 50))
        writeFileSync('acp-cancellation-reply', '')
        // Evidence that arrives after Stop's bounded drain cannot prove admission.
        if (interruptedPrompt.afterStopBudget)
          await delay(10_000)
        if (interruptedPrompt.warning) {
          if (interruptedPrompt.nativeWarning)
            process.stderr.write(record)
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: `\n⚠ agent executor error: ${warning}\n` } },
            },
          })
        }

        if (interruptedPrompt.literal) {
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Ordinary partial answer' } },
            },
          })
        }

        if (interruptedPrompt.burst) {
          for (let i = 0; i < 300; i++) {
            send({
              method: 'session/update',
              params: {
                sessionId,
                update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'a'.repeat(50) } },
              },
            })
          }
        }

        if (interruptedPrompt.completeTool) {
          if (interruptedPrompt.saturated) {
            for (let i = 0; i < 260; i++) {
              send({
                method: 'session/update',
                params: {
                  sessionId,
                  update: {
                    sessionUpdate: 'tool_call_update',
                    toolCallId: 'running-tool',
                    rawOutput: { output: `Progress ${i}` },
                  },
                },
              })
            }
          }

          send({
            method: 'session/update',
            params: {
              sessionId,
              update: {
                sessionUpdate: 'tool_call_update',
                toolCallId: 'running-tool',
                status: 'completed',
                rawOutput: { output: 'finished before cancellation' },
              },
            },
          })
        }

        if (interruptedPrompt.file) {
          const content = interruptedPrompt.replaceFile
            ? Array.from({ length: 48 }, (_, index) => ({
                type: 'diff',
                path: `late-${index}-${'p'.repeat(48)}.txt`,
                newText: 'synthetic write',
              }))
            : [{ type: 'diff', path: 'late-write.txt', newText: 'synthetic write' }]
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: {
                sessionUpdate: interruptedPrompt.replaceFile ? 'tool_call_update' : 'tool_call',
                toolCallId: 'late-file-write',
                kind: 'edit',
                name: 'write_file',
                status: 'completed',
                rawInput: { Path: 'late-write.txt' },
                content,
              },
            },
          })
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Late partial output' } },
            },
          })
        }

        if (interruptedPrompt.interleavedCancel) {
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: ' continued' } },
            },
          })
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: {
                sessionUpdate: 'tool_call',
                toolCallId: 'late-cmd',
                name: 'run_command',
                kind: 'execute',
                status: 'completed',
                rawInput: { CommandLine: 'printf late' },
                rawOutput: { output: 'late' },
              },
            },
          })
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '\n\nSecond part' } },
            },
          })
        }

        if (interruptedPrompt.step) {
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: { sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'Started work' } },
            },
          })
        }

        if (interruptedPrompt.wait) {
          // Visible output after the step shows that Stop's drain read the step.
          // This answer is admission evidence too; fixture:late-acp-step still
          // covers a lone step, since its cancelled reply proves nothing.
          send({
            method: 'session/update',
            params: {
              sessionId,
              update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Late answer without a reply' } },
            },
          })
        }
        else {
          send({ id: interruptedPrompt.id, result: { stopReason: interruptedPrompt.stopReason } })
        }

        interruptedPrompt = undefined
      }
      else if (request.id === 'stop-permission' && interruptedPrompt !== undefined) {
        writeFileSync('acp-cancelled-permission', request.result?.outcome?.outcome ?? 'error')
        send({ id: interruptedPrompt.id, result: { stopReason: 'cancelled' } })
        interruptedPrompt = undefined
      }
      else if (typeof request.id === 'number') {
        respond({})
      }
    }

    // The worker can flush its last diagnostic when the ACP client finishes writing.
    if (interruptedPrompt?.compact && existsSync('compact-late-quota'))
      reportCompactQuota()
    // A slow exit must still fit in the stop budget.
    if (interruptedPrompt?.compact && existsSync('compact-completed'))
      await delay(500)
  }
}

main().catch((error) => {
  process.stderr.write(`${error.message}\n`)
  process.exitCode = 1
})
