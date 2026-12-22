import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { spawn } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { createServer } from 'node:http'
import process from 'node:process'
import { createInterface } from 'node:readline'

// Offline end-to-end Patchright MCP smoke executed inside the built container image.
// Verifies:
// 1. Missing run token refuses to start Chromium (managed capability enforcement).
// 2. Preinstalled Patchright + Chromium launches offline overriding external PLAYWRIGHT_BROWSERS_PATH.
// 3. Strict-CSP structured DOM queries (browser_query) with password redaction.
// 4. CAPTCHA gate detection blocks mutations (including browser_press) before interacting.
// 5. SIGTERM persists cookies + localStorage via /browser-profile, and a second fresh
//    process restores the persisted session cleanly.
async function main() {
  const runToken = `smoke-token-${randomUUID()}`
  let storedArchive = null
  let storedRevision = null
  let activeLease = null
  let heartbeats = 0

  const server = createServer(async (req, res) => {
    if (req.url === '/browser-profile' && req.method === 'POST') {
      if (req.headers.authorization !== `Bearer ${runToken}`) {
        res.writeHead(401, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'Unauthorized' }))
        return
      }

      const chunks = []
      for await (const chunk of req)
        chunks.push(chunk)
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
      if (body.action === 'pull_start') {
        activeLease = randomUUID()
        const payload = storedArchive
          ? {
              leaseId: activeLease,
              revision: storedRevision,
              totalBytes: storedArchive.length,
              sha256: createHash('sha256').update(storedArchive).digest('hex'),
              data: storedArchive.toString('base64'),
              nextOffset: null,
            }
          : {
              leaseId: activeLease,
              revision: null,
              totalBytes: 0,
              sha256: null,
              data: null,
              nextOffset: null,
            }
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(payload))
        return
      }

      if (body.action === 'heartbeat') {
        if (body.leaseId !== activeLease) {
          res.writeHead(409, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'Lease lost' }))
          return
        }

        heartbeats++
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ ok: true, expiresAt: Date.now() + 3600000 }))
        return
      }

      if (body.action === 'push_commit') {
        if (body.leaseId !== activeLease) {
          res.writeHead(409, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'Lease lost' }))
          return
        }

        storedArchive = Buffer.from(body.data, 'base64')
        storedRevision = randomUUID()
        if (body.release)
          activeLease = null
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ revision: storedRevision, sizeBytes: storedArchive.length, updatedAt: Date.now() }))
        return
      }

      if (body.action === 'release') {
        if (body.leaseId === activeLease)
          activeLease = null
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ released: true }))
        return
      }

      res.writeHead(400, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'Unknown action' }))
      return
    }

    if (req.url === '/login') {
      res.writeHead(200, {
        'content-type': 'text/html; charset=utf-8',
        'content-security-policy': 'default-src \'self\'; script-src \'none\'; style-src \'unsafe-inline\'',
        'set-cookie': 'cairn_smoke_session=authenticated-ok; Path=/; Max-Age=3600; HttpOnly; SameSite=Lax',
      })
      res.end('<!doctype html><title>Cairn Patchright Smoke</title><h1>Portal Ready</h1><script>window.__INIT__={sessionToken:"inline-script-secret-xyz"}</script><div style="display:none">hidden-dom-secret-xyz</div><div hidden>hidden-attr-secret-xyz</div><a id="next-link" href="/whoami?token=link-query-secret-xyz">Continue</a><input id="pw" type="password" value="never-leak"><div class="otp-group"><input id="otp1" maxlength="1" inputmode="numeric" value="4"><input id="otp2" maxlength="1" inputmode="numeric" value="2"></div>')
      return
    }

    if (req.url === '/iframe-challenge') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Check</title><p>Verify that you are human</p>')
      return
    }

    if (req.url === '/captcha-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Portal</title><h1>Sign in</h1><iframe src="/iframe-challenge"></iframe>')
      return
    }

    if (req.url === '/storage') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Storage</title><p id="ls"></p><script>if(!localStorage.getItem("cairn_smoke_ls")){localStorage.setItem("cairn_smoke_ls","persisted-ls-ok")}document.getElementById("ls").textContent=localStorage.getItem("cairn_smoke_ls")||"MISSING"</script>')
      return
    }

    if (req.url === '/whoami') {
      const cookie = req.headers.cookie || ''
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>WhoAmI</title><p id="cookie">${cookie.includes('cairn_smoke_session=authenticated-ok') ? 'LOGGED_IN' : 'ANON'}</p><p id="ls"></p><script>document.getElementById("ls").textContent=localStorage.getItem("cairn_smoke_ls")||"MISSING"</script>`)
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

  function spawnMcp(extraEnv = {}) {
    const childEnv = {
      ...process.env,
      CAIRN_BROWSER_NO_SANDBOX: '1',
      // Verify cairn browser-mcp overrides project-level PLAYWRIGHT_BROWSERS_PATH with its own bundle.
      PLAYWRIGHT_BROWSERS_PATH: '/nonexistent/project-playwright',
      ...extraEnv,
    }
    if (!('CAIRN_MCP_ORIGIN' in extraEnv))
      delete childEnv.CAIRN_MCP_ORIGIN
    if (!('CAIRN_MCP_RUN_TOKEN' in extraEnv))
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

    return {
      child,
      rl,
      rpc,
      getStderr: () => stderr,
    }
  }

  try {
    // 0. Native-node readiness self-check (`cairn browser-mcp --check`) must verify Chromium offline.
    const selfCheck = spawn(binary, ['browser-mcp', '--check'], {
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, PLAYWRIGHT_BROWSERS_PATH: '/nonexistent/project-playwright' },
    })
    let checkStderr = ''
    selfCheck.stderr.on('data', (chunk) => {
      checkStderr += chunk.toString()
    })
    const checkCode = await new Promise(resolve => selfCheck.once('exit', resolve))
    assert.equal(checkCode, 0, `cairn browser-mcp --check must succeed: ${checkStderr}`)

    // 1. Without a run token, cairn browser-mcp must refuse immediately.
    const ungranted = spawnMcp()
    const ungrantedCode = await new Promise(resolve => ungranted.child.once('exit', resolve))
    ungranted.rl.close()
    assert.notEqual(ungrantedCode, 0, 'cairn browser-mcp must refuse startup without run token')

    // 2. First authorized session: login cookie, strict-CSP query, CAPTCHA press refusal, SIGTERM persist.
    const session1 = spawnMcp({ CAIRN_MCP_ORIGIN: baseUrl, CAIRN_MCP_RUN_TOKEN: runToken })
    try {
      const init = await session1.rpc('initialize', { protocolVersion: '2025-03-26' })
      assert.equal(init.result?.serverInfo?.name, 'cairn_browser', 'cairn_browser initialized')

      const tools = (await session1.rpc('tools/list')).result?.tools?.map(t => t.name) ?? []
      assert.ok(tools.includes('browser_query'), 'exposes structured browser_query')
      assert.ok(!tools.includes('browser_evaluate'), 'omits arbitrary eval tool')
      assert.ok(!tools.some(name => name.includes('console')), 'omits console log capture')

      const nav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/login` } })
      assert.equal(nav.result?.isError, undefined, `browser_navigate succeeded: ${JSON.stringify(nav)}`)

      const snap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.equal(snap.result?.isError, undefined, `browser_snapshot succeeded: ${JSON.stringify(snap)}`)
      const snapJson = JSON.stringify(snap.result?.structuredContent)
      assert.ok(!snapJson.includes('inline-script-secret-xyz'), 'snapshot must not expose inline script content')
      assert.ok(!snapJson.includes('hidden-dom-secret-xyz'), 'snapshot must not expose hidden DOM content')
      assert.ok(!snapJson.includes('hidden-attr-secret-xyz'), 'snapshot must not expose [hidden] DOM content')
      assert.ok(!snapJson.includes('link-query-secret-xyz'), 'snapshot must sanitize href query parameters')

      const queried = await session1.rpc('tools/call', {
        name: 'browser_query',
        arguments: { selector: 'h1, #pw, #otp1, #otp2, #next-link', all: true },
      })
      assert.equal(queried.result?.isError, undefined, `browser_query succeeded: ${JSON.stringify(queried)}`)
      const matches = queried.result?.structuredContent?.matches ?? []
      const byId = Object.fromEntries(matches.map(m => [m.id || m.tag, m]))
      assert.equal(byId.h1?.text, 'Portal Ready')
      assert.equal(byId.pw?.value, '[REDACTED]')
      assert.equal(byId.otp1?.value, '[REDACTED]', 'split OTP digit 1 must be redacted')
      assert.equal(byId.otp2?.value, '[REDACTED]', 'split OTP digit 2 must be redacted')
      assert.ok(!String(byId['next-link']?.href || '').includes('link-query-secret-xyz'), 'browser_query must sanitize href query parameters')

      // Focusing a real password input must block printable browser_press characters while allowing Enter.
      await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#pw' } })
      const blockedKey = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'a' } })
      assert.equal(blockedKey.result?.isError, true, 'browser_press must refuse typing characters into focused password field')
      const allowedEnter = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'Enter' } })
      assert.equal(allowedEnter.result?.isError, undefined, 'browser_press must allow Enter key on focused password field')

      // Persist a localStorage entry on the same origin to verify cross-session storage restore.
      const storageNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/storage` } })
      assert.equal(storageNav.result?.isError, undefined, `storage navigate succeeded: ${JSON.stringify(storageNav)}`)
      const storageCheck = await session1.rpc('tools/call', { name: 'browser_query', arguments: { selector: '#ls' } })
      assert.equal(storageCheck.result?.structuredContent?.matches?.[0]?.text, 'persisted-ls-ok')

      // Child-frame human verification wording ("Verify that you are human") must be detected and block mutations.
      const frameCaptcha = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/captcha-frame` } })
      assert.equal(frameCaptcha.result?.structuredContent?.humanVerification?.humanVerificationRequired, true, 'child-frame verification challenge detected')
      const blockedFramePress = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'Enter' } })
      assert.equal(blockedFramePress.result?.isError, true, 'browser_press must stop on child-frame verification gate')

      // CAPTCHA / human verification gate must be detected AND block browser_press before interacting.
      const captcha = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/captcha` } })
      assert.equal(captcha.result?.structuredContent?.humanVerification?.humanVerificationRequired, true, 'CAPTCHA gate detected')
      const blockedPress = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'Enter' } })
      assert.equal(blockedPress.result?.isError, true, 'browser_press must stop on CAPTCHA gate')

      const exitPromise = new Promise((resolve) => {
        session1.child.once('exit', (code, signal) => resolve({ code, signal }))
      })
      session1.child.kill('SIGTERM')
      const exited = await exitPromise
      assert.equal(exited.code, 0, `cairn browser-mcp must exit cleanly on SIGTERM (code=${exited.code}, signal=${exited.signal}, stderr=${session1.getStderr()})`)
    }
    finally {
      session1.rl.close()
      session1.child.stdin.end()
    }

    assert.ok(storedArchive && storedArchive.length > 0, 'session 1 persisted browser profile on SIGTERM')
    assert.ok(heartbeats > 0, 'session 1 renewed/verified lease via heartbeat')

    // 3. Second fresh process restores the HttpOnly cookie without re-logging in.
    const session2 = spawnMcp({ CAIRN_MCP_ORIGIN: baseUrl, CAIRN_MCP_RUN_TOKEN: runToken })
    try {
      await session2.rpc('initialize', { protocolVersion: '2025-03-26' })
      const whoami = await session2.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/whoami` } })
      assert.equal(whoami.result?.isError, undefined, `session 2 navigate succeeded: ${JSON.stringify(whoami)}`)
      const check = await session2.rpc('tools/call', { name: 'browser_query', arguments: { selector: '#cookie, #ls', all: true } })
      assert.equal(check.result?.structuredContent?.matches?.[0]?.text, 'LOGGED_IN', 'session 2 restored HttpOnly cookie from persisted profile')
      assert.equal(check.result?.structuredContent?.matches?.[1]?.text, 'persisted-ls-ok', 'session 2 restored localStorage from persisted profile')
      const closed = await session2.rpc('tools/call', { name: 'browser_close', arguments: {} })
      assert.equal(closed.result?.isError, undefined, 'session 2 closed cleanly')
    }
    finally {
      session2.rl.close()
      session2.child.stdin.end()
      if (session2.child.exitCode === null && session2.child.signalCode === null)
        await new Promise(resolve => session2.child.once('exit', resolve))
    }

    process.stdout.write('Patchright offline MCP smoke passed (run-token guard, strict-CSP query, CAPTCHA press stop, SIGTERM persist + cross-session cookie restore).\n')
  }
  finally {
    server.close()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
