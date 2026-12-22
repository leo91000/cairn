import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { spawn } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import {
  mkdtemp,
  readdir,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises'
import { createServer } from 'node:http'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'

// Offline end-to-end Patchright MCP smoke executed inside the built container image.
// Verifies:
// 1. Missing run token refuses to start Chromium (managed capability enforcement).
// 2. Preinstalled Patchright + Chromium launches offline overriding external PLAYWRIGHT_BROWSERS_PATH.
// 3. Snapshot masking of password/OTP values, hidden content and href secrets.
// 4. Arbitrary browser_evaluate under strict CSP in the isolated and main worlds
//    (main world reads page globals), with known Cairn secrets masked.
// 5. Popups and target="_blank" tabs reported as newTabs without switching, and a
//    self-closing sign-in popup handing control back to its opener.
// 6. browser_save_session reopens every HTTP(S) tab in order with the same active tab.
// 7. Downloads (link, attachment, new tab, direct navigation, PDF, duplicate name,
//    failure) saved with sanitized names, and uploads through a file input and a
//    button that opens the file chooser.
// 8. CAPTCHA gate detection blocks mutations (including browser_press) before interacting.
// 9. SIGTERM persists cookies + localStorage via /browser-profile, and a second fresh
//    process restores the persisted session cleanly.
async function main() {
  const runToken = `smoke-token-${randomUUID()}`
  const smokeSecret = 'Smoke"Secret#4242'
  const pdfBytes = '%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj 2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj 3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n'
  const downloadDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-smoke-downloads-'))
  const uploadDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-smoke-uploads-'))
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

    if (req.url === '/plugin-command' && req.method === 'POST') {
      if (req.headers.authorization !== `Bearer ${runToken}`) {
        res.writeHead(401, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'Unauthorized' }))
        return
      }

      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ output: 'secret', value: smokeSecret }))
      return
    }

    const strictSelfCsp = 'default-src \'self\'; script-src \'self\''
    if (req.url === '/app' || req.url === '/app?signed=1') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-security-policy': strictSelfCsp })
      res.end(`<!doctype html><title>${req.url.endsWith('signed=1') ? 'Signed in' : 'App'}</title><h1>App</h1><input id="secret-field" type="password"><a id="docs" href="/docs" target="_blank">Docs</a><button id="signin">Sign in</button><script src="/app.js"></script>`)
      return
    }

    if (req.url === '/app.js') {
      res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' })
      res.end('window.appState = { user: "smoke", v: 42 }; document.getElementById("signin").addEventListener("click", () => { window.open("/popup", "signin", "width=480,height=640") })')
      return
    }

    if (req.url === '/docs') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Docs</title><h1>Docs</h1>')
      return
    }

    if (req.url === '/popup') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-security-policy': strictSelfCsp })
      res.end('<!doctype html><title>Identity provider</title><button id="done">Continue</button><script src="/popup.js"></script>')
      return
    }

    if (req.url === '/popup.js') {
      res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' })
      res.end('document.getElementById("done").addEventListener("click", () => { window.opener.location.href = "/app?signed=1"; window.close() })')
      return
    }

    if (req.url === '/files') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-security-policy': strictSelfCsp })
      res.end('<!doctype html><title>Files</title><a id="dl-csv" href="/export.csv">Export</a><a id="dl-newtab" href="/export.csv" target="_blank">Export in tab</a><a id="dl-pdf" href="/facture.pdf">Invoice</a><a id="dl-broken" href="/broken">Broken</a><input id="upload" type="file" multiple><input id="hidden-file" type="file" style="display:none"><button id="choose">Attach a receipt</button><p id="picked"></p><script src="/files.js"></script>')
      return
    }

    if (req.url === '/files.js') {
      res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' })
      res.end('const hidden = document.getElementById("hidden-file"); document.getElementById("choose").addEventListener("click", () => hidden.click()); hidden.addEventListener("change", () => { document.getElementById("picked").textContent = [...hidden.files].map(f => f.name + ":" + f.size).join(",") })')
      return
    }

    if (req.url === '/export.csv') {
      res.writeHead(200, { 'content-type': 'text/csv; charset=utf-8', 'content-disposition': 'attachment; filename="export 2026/12.csv"' })
      res.end('date,amount\n2026-12-01,42\n')
      return
    }

    if (req.url === '/facture.pdf') {
      res.writeHead(200, { 'content-type': 'application/pdf', 'content-disposition': 'inline; filename="Facture-2026-12.pdf"' })
      res.end(pdfBytes)
      return
    }

    if (req.url === '/broken') {
      res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="broken.bin"', 'content-length': '100000' })
      res.write('partial')
      setTimeout(() => res.destroy(), 50)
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
    const session1 = spawnMcp({ CAIRN_MCP_ORIGIN: baseUrl, CAIRN_MCP_RUN_TOKEN: runToken, CAIRN_BROWSER_DOWNLOAD_DIR: downloadDir })
    try {
      const init = await session1.rpc('initialize', { protocolVersion: '2025-03-26' })
      assert.equal(init.result?.serverInfo?.name, 'cairn_browser', 'cairn_browser initialized')

      const tools = (await session1.rpc('tools/list')).result?.tools?.map(t => t.name) ?? []
      assert.ok(tools.includes('browser_evaluate'), 'exposes browser_evaluate')
      assert.ok(!tools.includes('browser_query'), 'browser_query was removed')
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

      const elements = snap.result?.structuredContent?.elements ?? []
      const pw = elements.find(el => el.type === 'password')
      assert.equal(pw?.value, '[REDACTED]', 'snapshot must redact password values')
      const otpDigits = elements.filter(el => el.tag === 'input' && el.type !== 'password')
      assert.equal(otpDigits.length, 2, 'snapshot lists both split OTP digits')
      assert.ok(otpDigits.every(el => el.value === '[REDACTED]'), 'snapshot must redact split OTP digits')
      assert.ok(!snapJson.includes('never-leak'), 'snapshot must not expose password values')
      const link = elements.find(el => el.tag === 'a')
      assert.ok(link?.href && !link.href.includes('link-query-secret-xyz'), 'snapshot must sanitize link href query parameters')
      assert.ok(String(snap.result?.structuredContent?.text).includes('Portal Ready'), 'snapshot returns visible text')

      // browser_evaluate runs arbitrary JavaScript under script-src 'none' (no 'unsafe-eval').
      const evalExpr = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.querySelector("h1").textContent' } })
      assert.equal(evalExpr.result?.isError, undefined, `browser_evaluate expression succeeded under strict CSP: ${JSON.stringify(evalExpr)}`)
      assert.equal(evalExpr.result?.structuredContent?.result, 'Portal Ready')
      const evalAsync = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'async () => { await new Promise(r => setTimeout(r, 10)); return { links: [...document.links].length, title: document.title } }' } })
      assert.deepEqual(evalAsync.result?.structuredContent?.result, { links: 1, title: 'Cairn Patchright Smoke' }, `async browser_evaluate under strict CSP: ${JSON.stringify(evalAsync)}`)
      const evalMain = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '() => document.title', world: 'main' } })
      assert.equal(evalMain.result?.structuredContent?.result, 'Cairn Patchright Smoke', `main-world browser_evaluate under script-src 'none': ${JSON.stringify(evalMain)}`)
      const evalTimeout = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '() => new Promise(() => {})', timeoutMs: 200 } })
      assert.equal(evalTimeout.result?.isError, true, 'browser_evaluate enforces its duration limit')
      const evalBig = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '"x".repeat(5000)', maxLength: 1000 } })
      assert.equal(evalBig.result?.structuredContent?.truncated, true, 'browser_evaluate enforces its size limit')
      assert.equal(evalBig.result?.structuredContent?.resultJsonPrefix?.length, 1000)

      // Focusing a real password input must block printable browser_press characters while allowing Enter.
      await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#pw' } })
      const blockedKey = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'a' } })
      assert.equal(blockedKey.result?.isError, true, 'browser_press must refuse typing characters into focused password field')
      const allowedEnter = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'Enter' } })
      assert.equal(allowedEnter.result?.isError, undefined, 'browser_press must allow Enter key on focused password field')

      // Persist a localStorage entry on the same origin to verify cross-session storage restore.
      const storageNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/storage` } })
      assert.equal(storageNav.result?.isError, undefined, `storage navigate succeeded: ${JSON.stringify(storageNav)}`)
      const storageCheck = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '({ text: document.querySelector("#ls").textContent, stored: localStorage.getItem("cairn_smoke_ls") })' } })
      assert.deepEqual(storageCheck.result?.structuredContent?.result, { text: 'persisted-ls-ok', stored: 'persisted-ls-ok' }, `browser_evaluate reads page storage: ${JSON.stringify(storageCheck)}`)

      // Main world sees page globals under a strict script-src 'self' CSP; the isolated world does not.
      const appNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/app` } })
      assert.equal(appNav.result?.isError, undefined, `app navigate succeeded: ${JSON.stringify(appNav)}`)
      const mainGlobals = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'window.appState', world: 'main' } })
      assert.deepEqual(mainGlobals.result?.structuredContent?.result, { user: 'smoke', v: 42 }, `main world reads page globals: ${JSON.stringify(mainGlobals)}`)
      const isolatedGlobals = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'typeof window.appState' } })
      assert.equal(isolatedGlobals.result?.structuredContent?.result, 'undefined', 'isolated world does not see page globals')

      // Known Cairn secrets injected by browser_fill_secret are masked in browser_evaluate results.
      const filledSecret = await session1.rpc('tools/call', { name: 'browser_fill_secret', arguments: { selector: '#secret-field', accountId: 'smoke-account', reference: 'op://Smoke/Portal/password' } })
      assert.equal(filledSecret.result?.isError, undefined, `browser_fill_secret succeeded: ${JSON.stringify(filledSecret)}`)
      const secretRead = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '() => ({ value: document.querySelector("#secret-field").value, json: JSON.stringify(document.querySelector("#secret-field").value) })', world: 'main' } })
      assert.equal(secretRead.result?.structuredContent?.result?.value, '[REDACTED]', `browser_evaluate masks known secrets: ${JSON.stringify(secretRead)}`)
      assert.ok(!JSON.stringify(secretRead).includes('4242'), 'browser_evaluate result never contains the secret, even JSON-escaped')

      // target="_blank" opens a tab that is reported but does not become active.
      const docsClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#docs' } })
      assert.equal(docsClick.result?.isError, undefined, `docs click succeeded: ${JSON.stringify(docsClick)}`)
      const docsTabs = docsClick.result?.structuredContent?.newTabs ?? []
      assert.equal(docsTabs.length, 1, `target=_blank tab reported: ${JSON.stringify(docsClick)}`)
      assert.equal(docsTabs[0].url, `${baseUrl}/docs`)
      assert.equal(docsClick.result?.structuredContent?.url, `${baseUrl}/app`, 'the clicked page stays active')
      const listAfterDocs = (await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } })).result?.structuredContent?.tabs ?? []
      assert.equal(listAfterDocs.findIndex(tab => tab.active), 0, 'active tab unchanged after target=_blank')

      // A window.open sign-in popup is reported; after selecting it, it closes itself and control returns to the opener.
      const signinClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#signin' } })
      const popupTab = signinClick.result?.structuredContent?.newTabs?.[0]
      assert.equal(popupTab?.url, `${baseUrl}/popup`, `sign-in popup reported: ${JSON.stringify(signinClick)}`)
      const selectPopup = await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: popupTab.index } })
      assert.equal(selectPopup.result?.isError, undefined, `popup selected: ${JSON.stringify(selectPopup)}`)
      const popupDone = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#done' } })
      assert.equal(popupDone.result?.isError, undefined, `self-closing popup click succeeded: ${JSON.stringify(popupDone)}`)
      assert.equal(popupDone.result?.structuredContent?.activeTabClosed, true, 'popup closure reported')
      assert.equal(popupDone.result?.structuredContent?.activeTab?.index, 0, 'control returns to the opener tab')
      assert.equal(popupDone.result?.structuredContent?.activeTab?.url, `${baseUrl}/app?signed=1`)
      const afterPopup = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.title' } })
      assert.equal(afterPopup.result?.structuredContent?.result, 'Signed in', 'later actions run on the opener')

      // browser_save_session reopens every HTTP(S) tab in order with the same active tab.
      await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: 1 } })
      const savedTabs = await session1.rpc('tools/call', { name: 'browser_save_session', arguments: {} })
      assert.equal(savedTabs.result?.isError, undefined, `browser_save_session succeeded: ${JSON.stringify(savedTabs)}`)
      assert.equal(savedTabs.result?.structuredContent?.restoredTabs, 2)
      assert.equal(savedTabs.result?.structuredContent?.activeTabIndex, 1)
      const restoredTabs = (await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } })).result?.structuredContent?.tabs ?? []
      assert.deepEqual(restoredTabs.map(tab => [tab.url, tab.active]), [[`${baseUrl}/app?signed=1`, false], [`${baseUrl}/docs`, true]], `tabs restored after save: ${JSON.stringify(restoredTabs)}`)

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

      // Downloads and uploads.
      const filesNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/files` } })
      assert.equal(filesNav.result?.isError, undefined, `files navigate succeeded: ${JSON.stringify(filesNav)}`)
      const csv = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#dl-csv' } })
      const csvDownload = csv.result?.structuredContent?.downloads?.[0]
      assert.equal(csvDownload?.state, 'completed', `attachment link downloaded: ${JSON.stringify(csv)}`)
      assert.equal(csvDownload.fileName, 'export 2026_12.csv', 'suggested file name never contains a directory separator')
      assert.equal(path.dirname(csvDownload.path), downloadDir)
      assert.equal(await readFile(csvDownload.path, 'utf8'), 'date,amount\n2026-12-01,42\n')
      assert.equal(csvDownload.sizeBytes, 26)
      const csvAgain = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#dl-csv' } })
      assert.equal(csvAgain.result?.structuredContent?.downloads?.[0]?.fileName, 'export 2026_12 (1).csv', `duplicate name gets a suffix: ${JSON.stringify(csvAgain)}`)
      const inTab = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#dl-newtab' } })
      assert.equal(inTab.result?.structuredContent?.downloads?.[0]?.state, 'completed', `download from a new tab: ${JSON.stringify(inTab)}`)
      assert.equal(inTab.result?.structuredContent?.downloads?.[0]?.fileName, 'export 2026_12 (2).csv')
      const pdf = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#dl-pdf' } })
      const pdfDownload = pdf.result?.structuredContent?.downloads?.[0]
      assert.equal(pdfDownload?.state, 'completed', `PDF saved (downloaded or captured inline): ${JSON.stringify(pdf)}`)
      assert.equal(pdfDownload.fileName, 'Facture-2026-12.pdf')
      assert.equal(await readFile(pdfDownload.path, 'utf8'), pdfBytes)
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/files` } })
      const direct = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/export.csv` } })
      assert.equal(direct.result?.isError, undefined, `direct navigation to a file succeeds: ${JSON.stringify(direct)}`)
      assert.equal(direct.result?.structuredContent?.downloads?.[0]?.fileName, 'export 2026_12 (3).csv')
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/files` } })
      const broken = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#dl-broken' } })
      assert.equal(broken.result?.structuredContent?.downloads?.[0]?.state, 'failed', `interrupted download reported as failed: ${JSON.stringify(broken)}`)
      const listed = await session1.rpc('tools/call', { name: 'browser_downloads', arguments: {} })
      assert.deepEqual(listed.result?.structuredContent?.downloads?.map(item => item.state), ['completed', 'completed', 'completed', 'completed', 'completed', 'failed'])
      const savedFiles = (await readdir(downloadDir)).filter(name => !name.startsWith('.')).sort()
      assert.deepEqual(savedFiles, ['Facture-2026-12.pdf', 'export 2026_12 (1).csv', 'export 2026_12 (2).csv', 'export 2026_12 (3).csv', 'export 2026_12.csv'], 'only completed downloads are kept')

      const receipt = path.join(uploadDir, 'receipt.pdf')
      const notes = path.join(uploadDir, 'notes.txt')
      await writeFile(receipt, pdfBytes)
      await writeFile(notes, 'notes')
      const uploaded = await session1.rpc('tools/call', { name: 'browser_upload', arguments: { selector: '#upload', paths: [receipt, notes] } })
      assert.equal(uploaded.result?.isError, undefined, `file input upload succeeded: ${JSON.stringify(uploaded)}`)
      const inputFiles = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '[...document.querySelector("#upload").files].map(f => [f.name, f.size])' } })
      assert.deepEqual(inputFiles.result?.structuredContent?.result, [['receipt.pdf', pdfBytes.length], ['notes.txt', 5]])
      const chosen = await session1.rpc('tools/call', { name: 'browser_upload', arguments: { selector: '#choose', paths: [receipt] } })
      assert.equal(chosen.result?.isError, undefined, `button file chooser upload succeeded: ${JSON.stringify(chosen)}`)
      const picked = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.querySelector("#picked").textContent' } })
      assert.equal(picked.result?.structuredContent?.result, `receipt.pdf:${pdfBytes.length}`)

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
      const check = await session2.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '() => ({ cookie: document.querySelector("#cookie").textContent, ls: localStorage.getItem("cairn_smoke_ls") })' } })
      assert.equal(check.result?.structuredContent?.result?.cookie, 'LOGGED_IN', `session 2 restored HttpOnly cookie from persisted profile: ${JSON.stringify(check)}`)
      assert.equal(check.result?.structuredContent?.result?.ls, 'persisted-ls-ok', 'session 2 restored localStorage from persisted profile')
      const closed = await session2.rpc('tools/call', { name: 'browser_close', arguments: {} })
      assert.equal(closed.result?.isError, undefined, 'session 2 closed cleanly')
    }
    finally {
      session2.rl.close()
      session2.child.stdin.end()
      if (session2.child.exitCode === null && session2.child.signalCode === null)
        await new Promise(resolve => session2.child.once('exit', resolve))
    }

    process.stdout.write('Patchright offline MCP smoke passed (run-token guard, snapshot masking, strict-CSP browser_evaluate in both worlds, popup/new-tab reporting, multi-tab save restore, downloads and uploads, CAPTCHA press stop, SIGTERM persist + cross-session cookie restore).\n')
  }
  finally {
    server.close()
    await rm(downloadDir, { recursive: true, force: true })
    await rm(uploadDir, { recursive: true, force: true })
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
