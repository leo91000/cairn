#!/usr/bin/env node
// Stdio JSON-RPC 2.0 MCP server for Cairn's managed Patchright Chromium browser.

import { execFileSync } from 'node:child_process'
import { accessSync, constants as fsConstants } from 'node:fs'
import process from 'node:process'
import readline from 'node:readline'
import { BrowserSession } from './lib/session.mjs'
import { BROWSER_TOOL_DEFINITIONS } from './tools.mjs'

const SUPPORTED_PROTOCOL_VERSIONS = ['2025-06-18', '2025-03-26', '2024-11-05']
const SERVER_INFO = {
  name: 'cairn_browser',
  version: process.env.APP_PATCHRIGHT_VERSION || '1.0.0',
}

function writeFrame(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`)
}

function successResult(structured) {
  return {
    content: [{ type: 'text', text: JSON.stringify(structured, null, 2) }],
    structuredContent: structured,
  }
}

function errorResult(message) {
  return {
    content: [{ type: 'text', text: message }],
    isError: true,
  }
}

// Grace period for popups opened asynchronously by an interaction.
const POPUP_SETTLE_MS = 300

export function createHandler(session = new BrowserSession()) {
  let queue = Promise.resolve()

  async function callTool(name, args = {}) {
    switch (name) {
      case 'browser_navigate':
        return session.trackTabs(() => session.navigate(args))
      case 'browser_snapshot':
        return session.snapshot(args)
      case 'browser_click':
        return session.trackTabs(() => session.click(args), { settleMs: POPUP_SETTLE_MS })
      case 'browser_fill':
        return session.trackTabs(() => session.fill(args), { settleMs: args?.submit ? POPUP_SETTLE_MS : 0 })
      case 'browser_fill_secret':
        return session.trackTabs(() => session.fillSecret(args), { settleMs: args?.submit ? POPUP_SETTLE_MS : 0 })
      case 'browser_select':
        return session.trackTabs(() => session.select(args), { settleMs: POPUP_SETTLE_MS })
      case 'browser_press':
        return session.trackTabs(() => session.press(args), { settleMs: POPUP_SETTLE_MS })
      case 'browser_wait':
        return session.trackTabs(() => session.wait(args))
      case 'browser_history':
        return session.trackTabs(() => session.history(args))
      case 'browser_tabs':
        return session.tabs(args)
      case 'browser_network':
        return session.getNetwork(args)
      case 'browser_page_errors':
        return session.getPageErrors(args)
      case 'browser_screenshot':
        return session.screenshot(args)
      case 'browser_evaluate':
        return session.trackTabs(() => session.evaluate(args), { settleMs: POPUP_SETTLE_MS })
      case 'browser_upload':
        return session.trackTabs(() => session.upload(args), { settleMs: POPUP_SETTLE_MS })
      case 'browser_downloads':
        return session.downloadsList(args)
      case 'browser_save_session':
        return session.saveSession()
      case 'browser_close':
        return session.close()
      default:
        throw new Error(`Unknown browser tool: ${name}`)
    }
  }

  async function handleMessage(message) {
    if (!message || message.jsonrpc !== '2.0' || typeof message.method !== 'string') {
      if (message && 'id' in message) {
        return {
          jsonrpc: '2.0',
          id: message.id,
          error: { code: -32600, message: 'Invalid Request' },
        }
      }

      return null
    }

    const { id, method, params = {} } = message
    if (id === undefined)
      return null

    try {
      if (method === 'initialize') {
        const requested = params?.protocolVersion
        const protocolVersion = SUPPORTED_PROTOCOL_VERSIONS.includes(requested)
          ? requested
          : SUPPORTED_PROTOCOL_VERSIONS[0]
        return {
          jsonrpc: '2.0',
          id,
          result: {
            protocolVersion,
            capabilities: { tools: {} },
            serverInfo: SERVER_INFO,
          },
        }
      }

      if (method === 'ping')
        return { jsonrpc: '2.0', id, result: {} }
      if (method === 'tools/list')
        return { jsonrpc: '2.0', id, result: { tools: BROWSER_TOOL_DEFINITIONS } }
      if (method === 'resources/list')
        return { jsonrpc: '2.0', id, result: { resources: [] } }
      if (method === 'resources/templates/list')
        return { jsonrpc: '2.0', id, result: { resourceTemplates: [] } }
      if (method === 'prompts/list')
        return { jsonrpc: '2.0', id, result: { prompts: [] } }
      if (method === 'tools/call') {
        const toolName = params?.name
        const toolArgs = params?.arguments && typeof params.arguments === 'object' ? params.arguments : {}
        try {
          const result = await callTool(toolName, toolArgs)
          return { jsonrpc: '2.0', id, result: successResult(result) }
        }
        catch (error) {
          const safeMessage = session.redactor.redactString(error?.message || 'Browser action failed.')
          return { jsonrpc: '2.0', id, result: errorResult(safeMessage) }
        }
      }

      return {
        jsonrpc: '2.0',
        id,
        error: { code: -32601, message: `Method not found: ${method}` },
      }
    }
    catch (error) {
      return {
        jsonrpc: '2.0',
        id,
        error: {
          code: -32603,
          message: session.redactor.redactString(error?.message || 'Internal error'),
        },
      }
    }
  }

  return {
    session,
    dispatch(message) {
      const next = queue.then(() => handleMessage(message))
      queue = next.then(() => {}, () => {})
      return next
    },
    drain() {
      return queue
    },
  }
}

async function runSelfCheck() {
  const mod = await import('patchright')
  const chromium = mod.chromium ?? mod.default?.chromium
  if (!chromium || typeof chromium.executablePath !== 'function')
    throw new Error('Patchright Chromium module is unavailable.')
  const executable = chromium.executablePath()
  if (!executable)
    throw new Error('Patchright Chromium executable path is empty.')
  accessSync(executable, fsConstants.X_OK)
  execFileSync(executable, ['--version'], {
    timeout: 15000,
    stdio: ['ignore', 'pipe', 'pipe'],
  })
}

async function main() {
  if (process.argv.includes('--check')) {
    try {
      await runSelfCheck()
      process.exit(0)
    }
    catch (error) {
      process.stderr.write(`cairn_browser self-check failed: ${error?.message || error}\n`)
      process.exit(1)
    }
  }

  if (!process.env.CAIRN_MCP_ORIGIN || !process.env.CAIRN_MCP_RUN_TOKEN) {
    process.stderr.write(
      'cairn_browser requires an authorized Cairn conversation run token (CAIRN_MCP_ORIGIN and CAIRN_MCP_RUN_TOKEN).\n',
    )
    process.exit(1)
  }

  const session = new BrowserSession({ syncEnabled: true })
  const handler = createHandler(session)
  let shuttingDown = false

  async function shutdown(code = 0) {
    if (shuttingDown)
      return
    shuttingDown = true
    let exitCode = code
    await handler.drain().catch(() => {})
    try {
      await session.close()
    }
    catch (error) {
      const detail = session.redactor.redactString(error?.message || 'Failed to persist browser profile on shutdown.')
      process.stderr.write(`cairn_browser shutdown error: ${detail}\n`)
      exitCode = 1
    }

    process.exit(exitCode)
  }

  process.on('SIGTERM', () => {
    void shutdown(0)
  })
  process.on('SIGINT', () => {
    void shutdown(0)
  })

  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity })
  rl.on('line', (line) => {
    const trimmed = line.trim()
    if (!trimmed)
      return
    let parsed
    try {
      parsed = JSON.parse(trimmed)
    }
    catch {
      writeFrame({
        jsonrpc: '2.0',
        id: null,
        error: { code: -32700, message: 'Parse error' },
      })
      return
    }

    void handler.dispatch(parsed).then((response) => {
      if (response)
        writeFrame(response)
    })
  })

  rl.on('close', () => {
    void shutdown(0)
  })
}

if (import.meta.main) {
  void main()
}
