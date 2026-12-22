import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { createServer } from 'node:http'
import process from 'node:process'
import { createInterface } from 'node:readline'

// Offline end-to-end Patchright MCP smoke executed inside the built container image.
// Verifies preinstalled Patchright + Chromium launch without network access, strict-CSP
// structured DOM queries (browser_query), CAPTCHA detection, and clean shutdown.
async function main() {
  const server = createServer((req, res) => {
    if (req.url === '/login') {
      res.writeHead(200, {
        'content-type': 'text/html; charset=utf-8',
        'content-security-policy': 'default-src \'self\'; script-src \'none\'',
      })
      res.end('<!doctype html><title>Cairn Patchright Smoke</title><h1>Portal Ready</h1><input id="pw" type="password" value="never-leak">')
      return
    }

    if (req.url === '/captcha') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Just a moment...</title><div class="cf-turnstile" data-sitekey="smoke-key">Verify you are human</div>')
      return
    }

    res.writeHead(404).end('not found')
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  const port = server.address().port
  const baseUrl = `http://127.0.0.1:${port}`

  const binary = process.env.CAIRN_BIN || 'cairn'
  const childEnv = {
    ...process.env,
    CAIRN_BROWSER_NO_SANDBOX: '1',
    // Verify cairn browser-mcp overrides project-level PLAYWRIGHT_BROWSERS_PATH with its own bundle.
    PLAYWRIGHT_BROWSERS_PATH: '/nonexistent/project-playwright',
  }
  delete childEnv.CAIRN_MCP_ORIGIN
  delete childEnv.CAIRN_MCP_RUN_TOKEN
  const child = spawn(binary, ['browser-mcp'], {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: childEnv,
  })
  let stderr = ''
  child.stderr.on('data', (chunk) => {
    stderr += chunk.toString()
  })

  const pending = new Map()
  const rl = createInterface({ input: child.stdout })
  rl.on('line', (line) => {
    if (!line.trim())
      return
    const message = JSON.parse(line)
    const waiter = pending.get(message.id)
    if (waiter) {
      pending.delete(message.id)
      waiter(message)
    }
  })

  let nextId = 1

  function rpc(method, params = {}) {
    const id = nextId++
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`RPC ${method} timed out; stderr=${stderr}`)), 60000)
      pending.set(id, (msg) => {
        clearTimeout(timer)
        resolve(msg)
      })
      child.stdin.write(`${JSON.stringify({
        jsonrpc: '2.0',
        id,
        method,
        params,
      })}\n`)
    })
  }

  try {
    const init = await rpc('initialize', { protocolVersion: '2025-03-26' })
    assert.equal(init.result?.serverInfo?.name, 'cairn_browser', 'cairn_browser initialized')

    const tools = (await rpc('tools/list')).result?.tools?.map(t => t.name) ?? []
    assert.ok(tools.includes('browser_query'), 'exposes structured browser_query')
    assert.ok(!tools.includes('browser_evaluate'), 'omits arbitrary eval tool')
    assert.ok(!tools.some(name => name.includes('console')), 'omits console log capture')

    const nav = await rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/login` } })
    assert.equal(nav.result?.isError, undefined, `browser_navigate succeeded: ${JSON.stringify(nav)}`)

    // browser_query must work under strict CSP (script-src 'none') and redact password values.
    const queried = await rpc('tools/call', {
      name: 'browser_query',
      arguments: { selector: 'h1, #pw', all: true },
    })
    assert.equal(queried.result?.isError, undefined, `browser_query succeeded: ${JSON.stringify(queried)}`)
    const matches = queried.result?.structuredContent?.matches ?? []
    assert.equal(matches[0]?.text, 'Portal Ready')
    assert.equal(matches[1]?.value, '[REDACTED]')

    // CAPTCHA / human verification gate must be detected.
    const captcha = await rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/captcha` } })
    assert.equal(captcha.result?.structuredContent?.humanVerification?.humanVerificationRequired, true, 'CAPTCHA gate detected')

    // SIGTERM must reach mcp-server.mjs directly (via CommandExt::exec) and exit cleanly with code 0.
    const exitPromise = new Promise((resolve) => {
      child.once('exit', (code, signal) => resolve({ code, signal }))
    })
    child.kill('SIGTERM')
    const exited = await exitPromise
    assert.equal(exited.code, 0, `cairn browser-mcp must exit cleanly on SIGTERM (got code=${exited.code}, signal=${exited.signal})`)
    process.stdout.write('Patchright offline MCP smoke passed (Chromium, strict-CSP browser_query, CAPTCHA detection, SIGTERM shutdown).\n')
  }
  finally {
    rl.close()
    child.stdin.end()
    if (child.exitCode === null && child.signalCode === null)
      await new Promise(resolve => child.once('exit', resolve))
    server.close()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
