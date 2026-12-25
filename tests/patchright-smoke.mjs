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
// 1. Missing run token refuses to start Chrome (managed capability enforcement).
// 2. The bundled Google Chrome opens a real window on a private virtual screen, whatever
//    PLAYWRIGHT_BROWSERS_PATH says, prints without blocking the page, removes its screen on
//    exit, and falls back to headless with a warning when Xvfb is missing.
// 3. Snapshot masking of password/OTP values, hidden content and href secrets.
// 4. Arbitrary browser_evaluate under strict CSP in the isolated and main worlds
//    (main world reads page globals), with known Cairn secrets masked.
// 5. Popups and target="_blank" tabs reported as newTabs without switching, and a
//    self-closing sign-in popup handing control back to its opener.
// 6. browser_save_session reopens every HTTP(S) tab in order with the same active tab.
// 7. Downloads (link, attachment, new tab, direct navigation, PDF, duplicate name,
//    failure) saved with sanitized names, and uploads through a file input and a
//    button that opens the file chooser.
// 8. CAPTCHA gate detection reports humanVerification without blocking interactions or
//    CAPTCHA controls (including inside child frames), while a two-factor code page is not
//    a verification gate: browser_fill and browser_press type one-time codes (single field
//    and six one-character fields),
//    plain text goes into any field, and browser_fill secret reads a 1Password
//    reference (TOTP ?attribute=otp included, account chosen implicitly) or a .env key.
// 9. Cross-origin child frames work across fill/select/upload/click/wait/secret refs;
//    secret selectors stay on the main page, frame navigation aborts secret fills,
//    stale tab refs are refused, waits ignore hidden/detached frames and fail fast on
//    invalid selectors, dense snapshots reserve frame quota, and hidden iframes obey
//    includeHidden.
// 10. SIGTERM persists cookies + localStorage via /browser-profile, and a second fresh
//    process restores the persisted session cleanly.
// The runtime image has no ps.
async function runningProcesses() {
  const pids = (await readdir('/proc')).filter(name => /^\d+$/.test(name))
  const processes = await Promise.all(pids.map(async (pid) => {
    try {
      const status = await readFile(`/proc/${pid}/status`, 'utf8')
      const command = (await readFile(`/proc/${pid}/cmdline`, 'utf8')).split('\0').join(' ')
      return { pid: Number(pid), parent: Number(/^PPid:\s*(\d+)/m.exec(status)[1]), command }
    }
    catch {
      // The process ended meanwhile.
      return null
    }
  }))
  return processes.filter(Boolean)
}

async function main() {
  const runToken = `smoke-token-${randomUUID()}`
  const smokeSecret = 'Smoke"Secret#4242'
  const pdfBytes = '%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj 2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj 3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n'
  const downloadDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-smoke-downloads-'))
  const uploadDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-smoke-uploads-'))
  let storedArchive = null
  let storedRevision = null
  let activeLease = null
  let upload = null
  let heartbeats = 0
  const secretReads = []
  const totpReference = 'op://Smoke/Portal/one-time password?attribute=otp'
  const slowSecretReference = 'op://Smoke/Portal/slow-secret'
  let crossOriginUrl = ''
  let widgetNavigationRequested = false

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
      // Like the installation, hold one exclusive lease per profile with at most one
      // staged upload: a second browser server is refused until the first releases it.
      if (body.action === 'pull_start') {
        if (activeLease) {
          res.writeHead(409, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'This agent\'s browser profile is already in use by an active browser session.' }))
          return
        }

        activeLease = randomUUID()
        upload = null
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

      if (body.action === 'pull_chunk') {
        const slice = storedArchive.subarray(body.offset, body.offset + 256 * 1024)
        const nextOffset = body.offset + slice.length
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ data: slice.toString('base64'), nextOffset: nextOffset < storedArchive.length ? nextOffset : null }))
        return
      }

      if (['push_start', 'push_chunk', 'push_commit'].includes(body.action) && body.leaseId !== activeLease) {
        res.writeHead(409, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'Lease lost' }))
        return
      }

      if (body.action === 'push_start') {
        upload = { id: randomUUID(), chunks: [], sha256: body.sha256 }
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ uploadId: upload.id }))
        return
      }

      if ((body.action === 'push_chunk' || (body.action === 'push_commit' && body.uploadId)) && body.uploadId !== upload?.id) {
        res.writeHead(400, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'Unknown browser profile upload.' }))
        return
      }

      if (body.action === 'push_chunk') {
        upload.chunks.push(Buffer.from(body.data, 'base64'))
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ ok: true }))
        return
      }

      if (body.action === 'push_commit') {
        const archive = body.uploadId ? Buffer.concat(upload.chunks) : Buffer.from(body.data, 'base64')
        if (createHash('sha256').update(archive).digest('hex') !== (body.uploadId ? upload.sha256 : body.sha256)) {
          res.writeHead(400, { 'content-type': 'application/json' }).end(JSON.stringify({ error: 'Browser profile checksum mismatch.' }))
          return
        }

        storedArchive = archive
        storedRevision = randomUUID()
        upload = null
        if (body.release)
          activeLease = null
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ revision: storedRevision, sizeBytes: storedArchive.length, updatedAt: Date.now() }))
        return
      }

      if (body.action === 'release') {
        if (body.leaseId === activeLease) {
          activeLease = null
          upload = null
        }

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

      let raw = ''
      for await (const chunk of req)
        raw += chunk
      const command = JSON.parse(raw)
      if (command.command === 'accounts') {
        res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ value: { accounts: [{ id: 'smoke-account', name: 'Smoke', write: false }] } }))
        return
      }

      secretReads.push(command.args)
      const value = command.args?.[2] === totpReference ? '654321' : smokeSecret
      if (command.args?.[2] === slowSecretReference) {
        widgetNavigationRequested = true
        await new Promise(resolve => setTimeout(resolve, 700))
      }

      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ output: 'secret', value }))
      return
    }

    const strictSelfCsp = 'default-src \'self\'; script-src \'self\''
    if (req.url === '/app' || req.url === '/app?signed=1') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-security-policy': strictSelfCsp })
      res.end(`<!doctype html><title>${req.url.endsWith('signed=1') ? 'Signed in' : 'App'}</title><h1>App</h1><input id="secret-field" type="password"><a id="docs" href="/docs" target="_blank">Docs</a><button id="signin">Sign in</button><button id="signin-late">Sign in later</button><a id="dl-slow-tab" href="/slow.csv" target="_blank">Slow export</a><script src="/app.js"></script>`)
      return
    }

    if (req.url === '/app.js') {
      res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' })
      res.end('window.appState = { user: "smoke", v: 42 }; document.getElementById("signin").addEventListener("click", () => { window.open("/popup", "signin", "width=480,height=640") }); document.getElementById("signin-late").addEventListener("click", () => { window.open("/popup?late=1", "signin-late", "width=480,height=640") })')
      return
    }

    if (req.url === '/docs') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Docs</title><h1>Docs</h1>')
      return
    }

    if (req.url === '/popup?late=1') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-security-policy': strictSelfCsp })
      res.end('<!doctype html><title>Identity provider</title><button id="done">Continue</button><script src="/popup-late.js"></script>')
      return
    }

    if (req.url === '/popup-late.js') {
      res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' })
      res.end('document.getElementById("done").addEventListener("click", () => { setTimeout(() => { window.opener.location.href = "/app?signed=1"; window.close() }, 700) })')
      return
    }

    if (req.url === '/slow.csv') {
      setTimeout(() => {
        res.writeHead(200, { 'content-type': 'text/csv; charset=utf-8', 'content-disposition': 'attachment; filename="slow.csv"' })
        res.end('late,1\n')
      }, 1100)
      return
    }

    if (req.url === '/otp') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-security-policy': strictSelfCsp })
      res.end('<!doctype html><title>Two-step verification</title><h1>Enter the verification code</h1><p>We sent a 6-digit login security code to your phone.</p><input id="code" name="otp" autocomplete="one-time-code" inputmode="numeric"><div id="split" role="group" aria-label="Verification code"><input class="digit" maxlength="1" inputmode="numeric"><input class="digit" maxlength="1" inputmode="numeric"><input class="digit" maxlength="1" inputmode="numeric"><input class="digit" maxlength="1" inputmode="numeric"><input class="digit" maxlength="1" inputmode="numeric"><input class="digit" maxlength="1" inputmode="numeric"></div><input id="totp" name="totp"><input id="pw" type="password"><input id="card" autocomplete="cc-number"><script src="/otp.js"></script>')
      return
    }

    if (req.url === '/otp.js') {
      res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' })
      res.end('const digits = [...document.querySelectorAll(".digit")]; digits.forEach((input, i) => input.addEventListener("input", () => { if (input.value && digits[i + 1]) digits[i + 1].focus() }))')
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

    if (req.url === '/basic-auth') {
      res.writeHead(401, { 'content-type': 'text/html', 'www-authenticate': 'Basic realm="Smoke"' }).end('<title>Sign in required</title>')
      return
    }

    if (req.url === '/app-redirect') {
      res.writeHead(302, { location: 'slack://open' })
      res.end()
      return
    }

    if (req.url === '/invoice') {
      // Only the form that generates the invoice can read it.
      if (req.method !== 'POST') {
        res.writeHead(405)
        res.end()
        return
      }

      res.writeHead(200, { 'content-type': 'application/pdf', 'content-disposition': 'inline; filename="Invoice 12.pdf"' })
      res.end(pdfBytes)
      return
    }

    if (req.url === '/generated-pdfs') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Generated</title><iframe name="viewer"></iframe><form method="post" action="/invoice" target="viewer"><button id="generate">Generate</button></form><button id="blob" onclick="document.querySelector(\'iframe\').src = window.URL.createObjectURL(new Blob([\'%PDF-1.4 blob\'], { type: \'application/pdf\' }))">Preview</button><form action="mailto:someone@example.test"><button id="mail">Write</button></form><a id="app" href="/app-redirect">Open the app</a>')
      return
    }

    if (req.url === '/closing') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Closing</title><a id="open" href="/closing" target="_blank">Open</a><button id="close" onclick="window.close()">Close this window</button>')
      return
    }

    // A document viewer of another site, which gets its own process. Its host is used
    // nowhere else: a page blocked earlier may still hold the process of `localhost`.
    if (req.url === '/viewer') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Viewer</title><iframe src="http://viewer.localhost:${req.socket.localPort}/generated-pdfs"></iframe>`)
      return
    }

    // A site whose service worker answers for its documents.
    if (req.url === '/worker/sw.js') {
      res.writeHead(200, { 'content-type': 'text/javascript' })
      res.end('onactivate = event => event.waitUntil(clients.claim()); onfetch = event => event.respondWith(fetch(event.request))')
      return
    }

    if (req.url === '/worker/page') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Installed app</title><button onclick="document.body.append(Object.assign(document.createElement(\'iframe\'), { src: \'/facture.pdf?in=worker\' }))">View</button><script>navigator.serviceWorker.register("/worker/sw.js"); navigator.serviceWorker.oncontrollerchange = () => { document.title = "Controlled" }</script>')
      return
    }

    if (req.url === '/embedded-pdfs') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Invoices</title><iframe src="/facture.pdf?in=iframe"></iframe><embed src="/facture.pdf?in=embed" type="application/pdf"><object data="/facture.pdf?in=object" type="application/pdf"></object><button id="popup" onclick="window.open(\'/whoami\', \'signin\', \'width=500,height=400\')">Sign in</button>')
      return
    }

    if (req.url.split('?')[0] === '/facture.pdf') {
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
        'set-cookie': ['cairn_smoke_session=authenticated-ok; Path=/; Max-Age=3600; HttpOnly; SameSite=Lax', 'cairn_smoke_tab=session-only; Path=/; HttpOnly; SameSite=Lax'],
      })
      res.end('<!doctype html><title>Cairn Patchright Smoke</title><h1>Portal Ready</h1><script>window.__INIT__={sessionToken:"inline-script-secret-xyz"}</script><div style="display:none">hidden-dom-secret-xyz</div><div hidden>hidden-attr-secret-xyz</div><a id="next-link" href="/whoami?token=link-query-secret-xyz">Continue</a><a id="portal-link" href="/portal;jsessionid=jsess-secret-xyz?PHPSESSID=php-secret-xyz">Portal</a><form><input type="hidden" name="sid" value="hidden-sid-secret-xyz"><input type="hidden" name="csrf_token" value="csrf-secret-xyz"></form><input id="pw" type="password" value="never-leak"><div class="otp-group"><input id="otp1" maxlength="1" inputmode="numeric" value="4"><input id="otp2" maxlength="1" inputmode="numeric" value="2"></div>')
      return
    }

    if (req.url === '/iframe-challenge') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Check</title><p>Verify that you are human</p><button id="challenge-continue" onclick="document.getElementById(\'challenge-status\').textContent=\'Challenge solved\'">Continue</button><p id="challenge-status">Pending</p>')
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
      res.end(`<!doctype html><title>WhoAmI</title><p id="cookie">${cookie.includes('cairn_smoke_session=authenticated-ok') ? 'LOGGED_IN' : 'ANON'}</p><p id="session">${cookie.includes('cairn_smoke_tab=session-only') ? 'SESSION_KEPT' : 'SESSION_LOST'}</p><p id="ls"></p><script>document.getElementById("ls").textContent=localStorage.getItem("cairn_smoke_ls")||"MISSING"</script>`)
      return
    }

    if (req.url === '/captcha') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Just a moment...</title><div class="cf-turnstile" data-sitekey="smoke-key">Verify you are human<input id="captcha-answer" name="captcha"><button id="captcha-submit">Verify</button></div>')
      return
    }

    if (req.url === '/frame-operations') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Frame Ops</title><h1>Frame Ops</h1><iframe id="cross" src="${crossOriginUrl}/widget" style="width:420px;height:320px"></iframe>`)
      return
    }

    if (req.url === '/delayed-main') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Delayed Main</title><h1>Delayed Main</h1><iframe src="${crossOriginUrl}/widget" style="width:420px;height:320px"></iframe><script>setTimeout(() => { const input = document.createElement('input'); input.id = 'delayed-main-password'; input.type = 'password'; document.body.appendChild(input); const text = document.createElement('input'); text.id = 'delayed-main-text'; text.name = 'widget_text'; document.body.appendChild(text) }, 300)</script>`)
      return
    }

    if (req.url === '/navigating-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Navigating Frame</title><h1>Navigating Frame</h1><iframe src="${crossOriginUrl}/navigating-widget" style="width:420px;height:320px"></iframe>`)
      return
    }

    if (req.url === '/wait-hidden-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Wait Hidden Frame</title><p id="wait-status">Waiting</p><iframe src="${crossOriginUrl}/hidden-only" style="display:none"></iframe><script>setTimeout(() => { document.getElementById('wait-status').textContent = 'Success' }, 300)</script>`)
      return
    }

    if (req.url === '/wait-detached-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Wait Detached Frame</title><p id="wait-status">Waiting</p><iframe id="doomed" src="${crossOriginUrl}/deferred-widget" style="width:300px;height:120px"></iframe><script>setTimeout(() => { document.getElementById('doomed').remove() }, 100); setTimeout(() => { document.getElementById('wait-status').textContent = 'hidden-frame-only-word' }, 250)</script>`)
      return
    }

    if (req.url === '/dense') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const links = Array.from({ length: 210 }, (_, index) => `<a href="#link-${index}">Dense link ${index}</a>`).join('')
      res.end(`<!doctype html><title>Dense</title><h1>Dense</h1>${links}<iframe src="${crossOriginUrl}/widget" style="width:420px;height:320px"></iframe>`)
      return
    }

    if (req.url === '/late-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Late Frame</title><h1>Late Frame</h1><div id="slot"></div><script>setTimeout(() => { const frame = document.createElement('iframe'); frame.src = '${crossOriginUrl}/widget'; frame.style = 'width:420px;height:320px'; document.getElementById('slot').appendChild(frame) }, 350)</script>`)
      return
    }

    if (req.url === '/hidden-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Hidden Frame</title><h1>Hidden Frame</h1><iframe src="${crossOriginUrl}/hidden-only" style="display:none"></iframe>`)
      return
    }

    if (req.url === '/empty-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const links = Array.from({ length: 190 }, (_, index) => `<a href="#empty-${index}">${`Empty frame budget link ${index} ${'x'.repeat(40)}`}</a>`).join('')
      res.end(`<!doctype html><title>Empty Frame</title>${links}<iframe src="${crossOriginUrl}/empty-widget" style="width:1px;height:1px"></iframe>`)
      return
    }

    if (req.url === '/form-before-empty-frames') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const empties = Array.from({ length: 14 }).fill(`<iframe src="${crossOriginUrl}/empty-widget" style="width:40px;height:40px"></iframe>`).join('')
      res.end(`<!doctype html><title>Form Before Empty Frames</title><button>Main</button><iframe src="${crossOriginUrl}/form-widget" style="width:420px;height:320px"></iframe>${empties}`)
      return
    }

    if (req.url === '/busy-page') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Busy Page</title><button id="busy-button" onclick="document.title=\'Busy clicked\'">Busy action</button>')
      return
    }

    if (req.url === '/visible-frames-in-hidden-wrappers') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const visibleFrame = `<iframe src="${crossOriginUrl}/widget" style="visibility:visible;width:420px;height:320px"></iframe>`
      const hiddenFrame = `<iframe src="${crossOriginUrl}/hidden-only" style="width:420px;height:320px"></iframe>`
      res.end(`<!doctype html><title>Hidden Wrappers</title><div style="visibility:hidden">${visibleFrame}${hiddenFrame}</div><div style="visibility:collapse">${visibleFrame}</div><div hidden style="display:block">${visibleFrame}</div><div hidden>${hiddenFrame}</div><div style="display:none">${hiddenFrame}</div>`)
      return
    }

    if (req.url === '/blocked-frames-late-content') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      // Distinct sites, so each frame runs in its own process. The healthy one also avoids
      // the site of the previous blocked page, which Chrome keeps in its back/forward cache.
      const framePort = new URL(crossOriginUrl).port
      const blocked = Array.from({ length: 3 }, (_, index) => `http://site${index}.localhost:${framePort}/blocked-widget`)
      const healthy = `http://healthy.localhost:${framePort}/late-widget`
      res.end(`<!doctype html><title>Late Content</title><script>setTimeout(() => { for (const src of ${JSON.stringify([...blocked, healthy])}) { const frame = document.createElement('iframe'); frame.src = src; frame.style = 'width:200px;height:100px'; document.body.append(frame) } }, 100); window.showLate = () => setTimeout(() => { const late = document.createElement('p'); late.id = 'late-main'; late.textContent = 'main ready now'; document.body.append(late) }, 300)</script>`)
      return
    }

    if (req.url === '/long-url-frames') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const frames = Array.from({ length: 16 }, (_, index) => `<iframe src="${crossOriginUrl}/long-url-widget/${'p'.repeat(250)}/${index}" style="width:200px;height:100px"></iframe>`).join('')
      res.end(`<!doctype html><title>Long URL Frames</title><p>${'main text '.repeat(1800)}</p>${frames}`)
      return
    }

    if (req.url === '/remounting-input') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Remounting Input</title><form onsubmit="event.preventDefault(); document.title = 'Submitted ' + document.querySelector('#remount').value.length"><input id="remount" type="password"></form><script>const mount = (input) => input.addEventListener('input', () => { const next = input.cloneNode(); for (const name of next.getAttributeNames()) { if (name.startsWith('data-cairn')) next.removeAttribute(name) } next.value = input.value; input.replaceWith(next); mount(next) }); mount(document.querySelector('#remount'))</script>`)
      return
    }

    if (req.url === '/dense-frames') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Dense Frames</title><iframe src="${crossOriginUrl}/many-links-widget" style="width:420px;height:320px"></iframe><iframe src="${crossOriginUrl}/widget" style="width:420px;height:320px"></iframe>`)
      return
    }

    if (req.url === '/hidden-frames-before-captcha') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const hidden = Array.from({ length: 25 }).fill(`<iframe src="${crossOriginUrl}/hidden-only" style="display:none"></iframe>`).join('')
      res.end(`<!doctype html><title>Hidden Frames Before CAPTCHA</title>${hidden}<iframe src="${crossOriginUrl}/widget" style="width:420px;height:320px"></iframe>`)
      return
    }

    if (req.url === '/data-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const dataHtml = `<!doctype html><title>Data Frame</title>${Array.from({ length: 50 }, (_, index) => `<button>Data ${index}</button>`).join('')}<p>${'x'.repeat(50000)}</p>`
      const dataUrl = `data:text/html;charset=utf-8,${encodeURIComponent(dataHtml)}`
      res.end(`<!doctype html><title>Data Frame Host</title><iframe src="${dataUrl}" style="width:420px;height:320px"></iframe>`)
      return
    }

    if (req.url === '/nested-hidden-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Nested Hidden Frame</title><iframe src="${crossOriginUrl}/outer-widget" style="visibility:hidden;width:420px;height:320px"></iframe>`)
      return
    }

    if (req.url === '/blocked-frame') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Blocked Frame</title><button id="main-button" onclick="document.title='Main clicked'">Main action</button><script>setTimeout(() => { const frame = document.createElement('iframe'); frame.src = '${crossOriginUrl}/blocked-widget'; frame.style = 'width:420px;height:320px'; document.body.appendChild(frame) }, 100)</script>`)
      return
    }

    res.writeHead(404).end('not found')
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  const port = server.address().port
  const baseUrl = `http://127.0.0.1:${port}`

  const crossOrigin = createServer((req, res) => {
    if (req.url === '/widget-state') {
      res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' })
      res.end(widgetNavigationRequested ? 'go' : 'wait')
      return
    }

    if (req.url === '/navigating-widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Cross Widget A</title><p>Origin A</p><input id="widget-nav-secret" name="widget_nav_secret" type="password"><script>setInterval(async () => { const response = await fetch("/widget-state"); if ((await response.text()) === "go") location.href = "/widget" }, 25)</script>')
      return
    }

    if (req.url === '/hidden-only') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Hidden Only</title><p>hidden-frame-only-word</p><button id="hidden-widget-button">Hidden</button>')
      return
    }

    if (req.url === '/deferred-widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Deferred Widget</title><p style="display:none">hidden-frame-only-word</p>')
      return
    }

    if (req.url === '/widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Cross Widget</title><input id="widget-text" name="widget_text"><select id="widget-select" name="widget_select"><option value="a">A</option><option value="b">B</option></select><input id="widget-password" name="widget_password" type="password"><input id="widget-file" name="widget_file" type="file"><button id="widget-button" onclick="document.getElementById(\'widget-status\').textContent=\'widget-clicked\'">Click me</button><p id="widget-status">idle</p>')
      return
    }

    if (req.url === '/form-widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const inputs = Array.from({ length: 30 }, (_, index) => `<label for="field-${index}">Field ${index} ${'x'.repeat(40)}</label><input id="field-${index}">`).join('')
      res.end(`<!doctype html><title>Form Widget</title>${inputs}<button>Submit form</button>`)
      return
    }

    if (req.url === '/late-widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Late Widget</title><script>setTimeout(() => { const late = document.createElement("p"); late.textContent = "frame ready now"; document.body.append(late) }, 2500)</script>')
      return
    }

    if (req.url.startsWith('/long-url-widget/')) {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end(`<!doctype html><title>Long URL Widget</title><p>instruction ${req.url.split('/').at(-1)};</p>`)
      return
    }

    if (req.url === '/empty-widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Empty Widget</title>')
      return
    }

    if (req.url === '/many-links-widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      const links = Array.from({ length: 260 }, (_, index) => `<a href="#ad-${index}">Ad link ${index}</a>`).join('')
      res.end(`<!doctype html><title>Many Links Widget</title>${links}`)
      return
    }

    if (req.url === '/outer-widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Outer Widget</title><iframe src="/widget" style="width:420px;height:320px"></iframe>')
      return
    }

    if (req.url === '/blocked-widget') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
      res.end('<!doctype html><title>Blocked Widget</title><script>for (;;) {}</script>')
      return
    }

    res.writeHead(404).end('not found')
  })
  await new Promise(resolve => crossOrigin.listen(0, '::', resolve))
  crossOriginUrl = `http://localhost:${crossOrigin.address().port}`
  const binary = process.env.CAIRN_BIN || 'cairn'
  const temporaryDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-smoke-tmp-'))
  const displayDirectories = async () => (await readdir(temporaryDir)).filter(name => name.startsWith('cairn-browser-display-'))
  const displaysStopped = async (message) => {
    for (let attempt = 0; attempt < 50 && (await displayDirectories()).length > 0; attempt++)
      await new Promise(resolve => setTimeout(resolve, 100))
    assert.deepEqual(await displayDirectories(), [], message)
  }

  function spawnMcp(extraEnv = {}) {
    const childEnv = {
      ...process.env,
      CAIRN_BROWSER_NO_SANDBOX: '1',
      // A project's own Playwright browsers never replace the bundled Chrome.
      PLAYWRIGHT_BROWSERS_PATH: '/nonexistent/project-playwright',
      TMPDIR: temporaryDir,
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
      if (process.env.CAIRN_SMOKE_TRACE)
        process.stderr.write(`[smoke] ${method} ${params?.name || ''} ${JSON.stringify(params?.arguments || {}).slice(0, 120)}\n`)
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
    // 0. Native-node readiness self-check (`cairn browser-mcp --check`) must verify Chrome offline.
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

    // 2. First authorized session: login cookie, strict-CSP query, CAPTCHA interactions, SIGTERM persist.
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
      assert.equal(nav.result.structuredContent.displayWarning, undefined, 'Chrome has a virtual screen')
      assert.equal((await displayDirectories()).length, 1, 'the virtual screen is private to the session')
      const [screenDirectory] = await displayDirectories()
      const screenProcess = (await runningProcesses()).map(item => item.command).find(command => command.startsWith('Xvfb ') && command.includes(screenDirectory))
      assert.ok(Number(/ :(\d+)/.exec(screenProcess)?.[1]) >= 1000, `the screen stays clear of a desktop's display numbers: ${screenProcess}`)
      const windowState = await session1.rpc('tools/call', {
        name: 'browser_evaluate',
        arguments: { expression: '() => { window.print(); return { agent: navigator.userAgent, brands: navigator.userAgentData?.brands.map(brand => brand.brand), automated: navigator.webdriver, width: innerWidth, chrome: outerHeight - innerHeight, screen: [screen.width, screen.height] } }' },
      })
      const page = windowState.result?.structuredContent?.result
      assert.ok(page, `window.print() must not block the page: ${JSON.stringify(windowState)}`)
      assert.match(page.agent, / Chrome\//, 'sites see desktop Chrome')
      assert.equal(page.automated, false)
      assert.deepEqual(page.screen, [1440, 900])
      assert.ok(page.width > 1400, `the window fills the screen: ${page.width}`)
      assert.ok(page.chrome > 0, 'the window has a browser frame')

      // Questions Chrome would ask in its own dialogs are settled without holding the page.
      const settled = await session1.rpc('tools/call', {
        name: 'browser_evaluate',
        arguments: {
          expression: 'async () => ({ auth: (await fetch("/basic-auth")).status, notifications: await Notification.requestPermission(), location: await new Promise(resolve => navigator.geolocation.getCurrentPosition(() => resolve("allowed"), error => resolve(error.code))), clipboard: await navigator.clipboard.readText().catch(error => error.name) })',
          timeoutMs: 5000,
        },
      })
      assert.deepEqual(settled.result?.structuredContent?.result, {
        auth: 401,
        notifications: 'denied',
        location: 1,
        clipboard: 'NotAllowedError',
      }, `Chrome dialogs never hold the page: ${JSON.stringify(settled)}`)
      const signIn = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/basic-auth`, timeoutMs: 10000 } })
      assert.equal(signIn.result?.structuredContent?.status, 401, `an HTTP sign-in is an ordinary response: ${JSON.stringify(signIn)}`)
      await session1.rpc('tools/call', { name: 'browser_history', arguments: { action: 'back' } })

      // A windowed Chrome restores earlier pages from its back/forward cache.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/whoami` } })
      const back = await session1.rpc('tools/call', { name: 'browser_history', arguments: { action: 'back' } })
      assert.match(back.result?.structuredContent?.url ?? '', /\/login$/, `browser_history returns to the cached page: ${JSON.stringify(back)}`)

      const snap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.equal(snap.result?.isError, undefined, `browser_snapshot succeeded: ${JSON.stringify(snap)}`)
      const snapJson = JSON.stringify(snap.result?.structuredContent)
      assert.ok(!snapJson.includes('inline-script-secret-xyz'), 'snapshot must not expose inline script content')
      assert.ok(!snapJson.includes('hidden-dom-secret-xyz'), 'snapshot must not expose hidden DOM content')
      assert.ok(!snapJson.includes('hidden-attr-secret-xyz'), 'snapshot must not expose [hidden] DOM content')
      assert.ok(!snapJson.includes('link-query-secret-xyz'), 'snapshot must sanitize href query parameters')
      for (const leaked of ['jsess-secret-xyz', 'php-secret-xyz', 'hidden-sid-secret-xyz', 'csrf-secret-xyz'])
        assert.ok(!snapJson.includes(leaked), `snapshot must mask session identifiers (${leaked})`)
      const hiddenSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: { includeHidden: true } })
      const hiddenJson = JSON.stringify(hiddenSnap.result?.structuredContent)
      assert.ok(hiddenJson.includes('"name":"sid"'), `includeHidden lists hidden inputs: ${hiddenJson.slice(0, 300)}`)
      for (const leaked of ['hidden-sid-secret-xyz', 'csrf-secret-xyz', 'jsess-secret-xyz'])
        assert.ok(!hiddenJson.includes(leaked), `includeHidden snapshot must mask session identifiers (${leaked})`)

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
      assert.deepEqual(evalAsync.result?.structuredContent?.result, { links: 2, title: 'Cairn Patchright Smoke' }, `async browser_evaluate under strict CSP: ${JSON.stringify(evalAsync)}`)
      const evalMain = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '() => document.title', world: 'main' } })
      assert.equal(evalMain.result?.structuredContent?.result, 'Cairn Patchright Smoke', `main-world browser_evaluate under script-src 'none': ${JSON.stringify(evalMain)}`)
      const evalTimeout = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '() => new Promise(() => {})', timeoutMs: 200 } })
      assert.equal(evalTimeout.result?.isError, true, 'browser_evaluate enforces its duration limit')
      const evalBig = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '"x".repeat(5000)', maxLength: 1000 } })
      assert.equal(evalBig.result?.structuredContent?.truncated, true, 'browser_evaluate enforces its size limit')
      assert.equal(evalBig.result?.structuredContent?.resultJsonPrefix?.length, 1000)

      // A synchronous infinite loop is interrupted at the deadline, and the page stays usable.
      const evalLoop = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '() => { for (;;) {} }', timeoutMs: 300 } })
      assert.equal(evalLoop.result?.isError, true, `infinite loop times out: ${JSON.stringify(evalLoop)}`)
      const evalAfterLoop = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.title' } })
      assert.equal(evalAfterLoop.result?.structuredContent?.result, 'Cairn Patchright Smoke', `evaluate works after an interrupted loop: ${JSON.stringify(evalAfterLoop)}`)

      // Owner decision (ADR-0101): browser_press types into a focused password field.
      await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#pw' } })
      const typedKey = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'a' } })
      assert.equal(typedKey.result?.isError, undefined, `browser_press types into a password field: ${JSON.stringify(typedKey)}`)
      const allowedEnter = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'Enter' } })
      assert.equal(allowedEnter.result?.isError, undefined, 'browser_press allows Enter on a focused password field')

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

      // Secrets typed by browser_fill secret are masked in browser_evaluate results. With one
      // granted 1Password account, accountId can be omitted.
      const filledSecret = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: '#secret-field', secret: { reference: 'op://Smoke/Portal/password' } } })
      assert.equal(filledSecret.result?.isError, undefined, `browser_fill secret succeeded: ${JSON.stringify(filledSecret)}`)
      assert.deepEqual(secretReads.at(-1), ['--account', 'smoke-account', 'op://Smoke/Portal/password'])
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

      // A popup that closes itself later, with an unrelated tab in between, still hands control to its opener.
      const lateClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#signin-late' } })
      const lateTab = lateClick.result?.structuredContent?.newTabs?.[0]
      assert.equal(lateTab?.url, `${baseUrl}/popup?late=1`, `late popup reported: ${JSON.stringify(lateClick)}`)
      await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: lateTab.index } })
      await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#done' } })
      await new Promise(resolve => setTimeout(resolve, 1500))
      const afterLate = (await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } })).result?.structuredContent?.tabs ?? []
      assert.equal(afterLate.length, 2, `late popup closed: ${JSON.stringify(afterLate)}`)
      assert.equal(afterLate.findIndex(tab => tab.active), 0, `control returns to the opener, not the middle tab: ${JSON.stringify(afterLate)}`)

      // A target=_blank link whose server answers late still saves the download.
      const slowTab = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#dl-slow-tab' } })
      const slowDownload = slowTab.result?.structuredContent?.downloads?.[0]
      assert.equal(slowDownload?.state, 'completed', `delayed download from a new tab saved: ${JSON.stringify(slowTab)}`)
      assert.equal(slowDownload?.fileName, 'slow.csv')
      await rm(slowDownload.path)
      await session1.rpc('tools/call', { name: 'browser_downloads', arguments: { clear: true } })
      const tabsAfterSlow = (await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } })).result?.structuredContent?.tabs ?? []
      for (const tab of tabsAfterSlow.slice(2).reverse())
        await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'close', index: tab.index } })
      await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: 0 } })

      // browser_save_session reopens every HTTP(S) tab in order with the same active tab.
      await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: 1 } })
      const savedTabs = await session1.rpc('tools/call', { name: 'browser_save_session', arguments: {} })
      assert.equal(savedTabs.result?.isError, undefined, `browser_save_session succeeded: ${JSON.stringify(savedTabs)}`)
      assert.equal(savedTabs.result?.structuredContent?.restoredTabs, 2)
      assert.equal(savedTabs.result?.structuredContent?.activeTabIndex, 1)
      const restoredTabs = (await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } })).result?.structuredContent?.tabs ?? []
      assert.deepEqual(restoredTabs.map(tab => [tab.url, tab.active]), [[`${baseUrl}/app?signed=1`, false], [`${baseUrl}/docs`, true]], `tabs restored after save: ${JSON.stringify(restoredTabs)}`)

      // Child-frame human verification wording ("Verify that you are human") must be detected and reported.
      // A two-factor page is not a human-verification gate: codes are typed.
      const otpNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/otp` } })
      assert.equal(otpNav.result?.structuredContent?.humanVerification, undefined, `2FA page is not a CAPTCHA: ${JSON.stringify(otpNav)}`)
      const singleCode = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: '#code', value: '123456' } })
      assert.equal(singleCode.result?.isError, undefined, `one-time code typed in a single field: ${JSON.stringify(singleCode)}`)
      assert.equal(singleCode.result?.structuredContent?.humanVerification, undefined)
      await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '.digit >> nth=0' } })
      for (const digit of '987654') {
        const pressed = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: digit } })
        assert.equal(pressed.result?.isError, undefined, `digit typed in a split code field: ${JSON.stringify(pressed)}`)
      }

      const typedCodes = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '({ single: document.querySelector("#code").value, split: [...document.querySelectorAll(".digit")].map(i => i.value).join("") })' } })
      assert.deepEqual(typedCodes.result?.structuredContent?.result, { single: '123456', split: '987654' }, `codes typed: ${JSON.stringify(typedCodes)}`)
      const otpSnap = JSON.stringify((await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })).result?.structuredContent)
      assert.ok(!otpSnap.includes('123456'), 'snapshot masks the single-field code')
      assert.ok(!/"value":"[4-9]"/.test(otpSnap), 'snapshot masks split code digits')
      assert.equal(JSON.parse(otpSnap).humanVerification, undefined, 'snapshot does not flag the 2FA page')

      // 1Password TOTP: the reference reaches the plugin unchanged and the current code is typed.
      const totpFill = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: '#totp', secret: { reference: totpReference } } })
      assert.equal(totpFill.result?.isError, undefined, `TOTP filled from 1Password: ${JSON.stringify(totpFill)}`)
      assert.deepEqual(secretReads.at(-1), ['--account', 'smoke-account', totpReference])
      const totpValue = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '({ totp: document.querySelector("#totp").value.length, masked: document.querySelector("#totp").value })' } })
      assert.deepEqual(totpValue.result?.structuredContent?.result, { totp: 6, masked: '[REDACTED]' }, `TOTP code typed and masked: ${JSON.stringify(totpValue)}`)

      // Plain text goes into password and card fields; a .env key fills a password without showing it.
      const plainCard = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: '#card', value: '4111 1111 1111 1111' } })
      assert.equal(plainCard.result?.isError, undefined, `card number typed: ${JSON.stringify(plainCard)}`)
      const envFile = path.join(uploadDir, '.env')
      await writeFile(envFile, 'SMOKE_PASSWORD="File Secret 77"\n')
      const fileSecret = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: '#pw', secret: { file: envFile, key: 'SMOKE_PASSWORD' } } })
      assert.equal(fileSecret.result?.isError, undefined, `browser_fill secret file succeeded: ${JSON.stringify(fileSecret)}`)
      const fileSecretValue = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.querySelector("#pw").value' } })
      assert.equal(fileSecretValue.result?.structuredContent?.result, '[REDACTED]', `file secret typed and masked: ${JSON.stringify(fileSecretValue)}`)
      await rm(envFile)

      const frameCaptcha = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/captcha-frame` } })
      assert.equal(frameCaptcha.result?.structuredContent?.humanVerification?.humanVerificationRequired, true, 'child-frame verification challenge detected')
      // Interactive child-frame controls are exposed in snapshots and clickable by ref, like page controls.
      const frameSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      const frameButton = frameSnap.result?.structuredContent?.elements?.find(element => element.label === 'Continue')
      assert.ok(frameButton?.ref, `child-frame button appears in snapshot: ${JSON.stringify(frameSnap)}`)
      const frameClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { ref: frameButton.ref } })
      assert.equal(frameClick.result?.isError, undefined, `child-frame CAPTCHA button clicks: ${JSON.stringify(frameClick)}`)
      const frameAfter = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.ok(frameAfter.result?.structuredContent?.text?.includes('Challenge solved'), `child-frame interaction took effect: ${JSON.stringify(frameAfter)}`)
      // Wait selectors can observe visible child-frame content (read-only), while actions on frames use refs.
      const frameSelectorWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { selector: '#challenge-continue', timeoutMs: 2000 } })
      assert.equal(frameSelectorWait.result?.isError, undefined, `child-frame selector wait succeeds: ${JSON.stringify(frameSelectorWait)}`)
      const framePress = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'Enter' } })
      assert.equal(framePress.result?.isError, undefined, `browser_press works on child-frame verification gate: ${JSON.stringify(framePress)}`)

      // CAPTCHA / human verification gate is detected and reported while interactions remain allowed.
      const captcha = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/captcha` } })
      assert.equal(captcha.result?.structuredContent?.humanVerification?.humanVerificationRequired, true, 'CAPTCHA gate detected')
      const captchaFill = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: '#captcha-answer', value: 'smoke-answer' } })
      assert.equal(captchaFill.result?.isError, undefined, `browser_fill works on CAPTCHA widget: ${JSON.stringify(captchaFill)}`)
      const captchaPress = await session1.rpc('tools/call', { name: 'browser_press', arguments: { key: 'Enter' } })
      assert.equal(captchaPress.result?.isError, undefined, `browser_press works on CAPTCHA gate: ${JSON.stringify(captchaPress)}`)
      const captchaClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#captcha-submit' } })
      assert.equal(captchaClick.result?.isError, undefined, `browser_click works on CAPTCHA control: ${JSON.stringify(captchaClick)}`)
      const captchaAnswer = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.querySelector("#captcha-answer").value' } })
      assert.equal(captchaAnswer.result?.structuredContent?.result, 'smoke-answer', `CAPTCHA answer typed: ${JSON.stringify(captchaAnswer)}`)

      // Review regressions: cross-origin child frames, secret target safety, waits, quotas and hidden frames.
      const crossNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/frame-operations` } })
      assert.equal(crossNav.result?.isError, undefined, `cross-origin frame page navigated: ${JSON.stringify(crossNav)}`)
      const crossSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      const crossElements = crossSnap.result?.structuredContent?.elements ?? []
      const crossButton = crossElements.find(element => element.label === 'Click me')
      const crossTextField = crossElements.find(element => element.name === 'widget_text')
      const crossSelectField = crossElements.find(element => element.name === 'widget_select')
      const crossFileField = crossElements.find(element => element.name === 'widget_file')
      assert.ok(crossButton?.ref && crossTextField?.ref && crossSelectField?.ref && crossFileField?.ref, `cross-origin child-frame controls appear in snapshot: ${JSON.stringify(crossSnap)}`)
      assert.equal(crossButton.frameUrl, `${crossOriginUrl}/widget`, 'child-frame elements include their sanitized origin URL')
      assert.ok(crossSnap.result?.structuredContent?.text?.includes(`[frame ${crossOriginUrl}/widget]`), `child-frame text is delimited and labelled: ${JSON.stringify(crossSnap)}`)
      const crossText = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { ref: crossTextField.ref, value: 'cross-value' } })
      assert.equal(crossText.result?.isError, undefined, `cross-origin frame fill by ref works: ${JSON.stringify(crossText)}`)
      assert.equal(crossText.result?.structuredContent?.frameUrl, `${crossOriginUrl}/widget`, 'cross-frame fill reports frameUrl')
      const crossSelect = await session1.rpc('tools/call', { name: 'browser_select', arguments: { ref: crossSelectField.ref, value: 'b' } })
      assert.equal(crossSelect.result?.isError, undefined, `cross-origin frame select by ref works: ${JSON.stringify(crossSelect)}`)
      assert.equal(crossSelect.result?.structuredContent?.frameUrl, `${crossOriginUrl}/widget`, 'cross-frame select reports frameUrl')
      const crossUploadFile = path.join(uploadDir, 'cross.txt')
      await writeFile(crossUploadFile, 'cross')
      const crossUpload = await session1.rpc('tools/call', { name: 'browser_upload', arguments: { ref: crossFileField.ref, paths: [crossUploadFile] } })
      assert.equal(crossUpload.result?.isError, undefined, `cross-origin frame upload by ref works: ${JSON.stringify(crossUpload)}`)
      assert.equal(crossUpload.result?.structuredContent?.files?.[0]?.fileName, 'cross.txt')
      assert.equal(crossUpload.result?.structuredContent?.frameUrl, `${crossOriginUrl}/widget`, 'cross-frame upload reports frameUrl')
      const crossClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { ref: crossButton.ref } })
      assert.equal(crossClick.result?.isError, undefined, `cross-origin frame click by ref works: ${JSON.stringify(crossClick)}`)
      assert.equal(crossClick.result?.structuredContent?.frameUrl, `${crossOriginUrl}/widget`, 'cross-frame click reports frameUrl')
      const crossSecretSelector = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: '#widget-password', secret: { reference: 'op://Smoke/Cross/selector' }, timeoutMs: 400 } })
      assert.equal(crossSecretSelector.result?.isError, true, `secret selector does not fall into child frame: ${JSON.stringify(crossSecretSelector)}`)
      assert.match(crossSecretSelector.result?.content?.[0]?.text ?? '', /child-frame field|snapshot|ref/i)
      const crossWidened = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { text: 'widget-clicked', timeoutMs: 3000 } })
      assert.equal(crossWidened.result?.isError, undefined, `cross-origin frame text wait works: ${JSON.stringify(crossWidened)}`)
      const crossSnap2 = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.ok(crossSnap2.result?.structuredContent?.text?.includes('widget-clicked'), 'cross-origin frame text reflects interactions')
      const crossPassword = crossSnap2.result?.structuredContent?.elements?.find(element => element.name === 'widget_password')
      assert.ok(crossPassword?.ref, 'cross-origin password field appears in snapshot')
      const crossSecret = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { ref: crossPassword.ref, secret: { reference: 'op://Smoke/Cross/widget-password' } } })
      assert.equal(crossSecret.result?.isError, undefined, `cross-origin frame secret fill by ref works: ${JSON.stringify(crossSecret)}`)
      const crossSnap3 = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.equal(crossSnap3.result?.structuredContent?.elements?.find(element => element.name === 'widget_password')?.value, '[REDACTED]', 'cross-origin secret field value is masked')
      assert.ok(!JSON.stringify(crossSnap3).includes('4242'), 'cross-origin secret never appears in snapshot output')

      // A secret selector must never fall back into a child frame while the main-page field is delayed.
      const delayedNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/delayed-main` } })
      assert.equal(delayedNav.result?.isError, undefined, 'delayed main page navigated')
      const delayedSecret = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: 'input[type="password"]', secret: { reference: 'op://Smoke/Delayed/main-password' } } })
      assert.equal(delayedSecret.result?.isError, undefined, `delayed main-field secret fill succeeds: ${JSON.stringify(delayedSecret)}`)
      const delayedLength = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.querySelector("#delayed-main-password")?.value.length || 0' } })
      assert.equal(delayedLength.result?.structuredContent?.result, smokeSecret.length, 'secret filled the delayed main-page field')
      const delayedPlain = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { selector: 'input[name="widget_text"]', value: 'plain-main-value' } })
      assert.equal(delayedPlain.result?.isError, undefined, `delayed main plaintext fill succeeds: ${JSON.stringify(delayedPlain)}`)
      const delayedPlainCheck = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '({ main: document.querySelector("#delayed-main-text")?.value || "", framePassword: "" })' } })
      assert.equal(delayedPlainCheck.result?.structuredContent?.result?.main, 'plain-main-value', 'plaintext selector filled the delayed main page field')
      const delayedSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.equal(delayedSnap.result?.structuredContent?.elements?.find(element => element.name === 'widget_password')?.value, '', 'secret selector did not fall back into the child-frame password field')
      assert.equal(delayedSnap.result?.structuredContent?.elements?.find(element => element.name === 'widget_text' && element.frameUrl === `${crossOriginUrl}/widget`)?.value, '', 'plaintext selector did not fall back into the child-frame text field')

      // A child-frame navigation during secret retrieval cancels the fill without typing the secret.
      const navigatingNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/navigating-frame` } })
      assert.equal(navigatingNav.result?.isError, undefined, 'navigating frame page navigated')
      const navigatingSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      const navigatingInput = navigatingSnap.result?.structuredContent?.elements?.find(element => element.name === 'widget_nav_secret')
      assert.ok(navigatingInput?.ref, 'navigating frame input appears in snapshot')
      const navigatingSecret = await session1.rpc('tools/call', { name: 'browser_fill', arguments: { ref: navigatingInput.ref, secret: { reference: slowSecretReference } } })
      widgetNavigationRequested = false
      assert.equal(navigatingSecret.result?.isError, true, `secret fill fails when its frame navigates: ${JSON.stringify(navigatingSecret)}`)
      assert.match(navigatingSecret.result?.content?.[0]?.text ?? '', /page changed/i)
      const navigatedWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { selector: '#widget-password', timeoutMs: 3000 } })
      assert.equal(navigatedWait.result?.isError, undefined, 'child frame navigated to its replacement document')
      const navigatedSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.equal(navigatedSnap.result?.structuredContent?.elements?.find(element => element.name === 'widget_password')?.value, '', 'secret was not typed into the replacement frame document')
      assert.ok(!JSON.stringify(navigatedSnap).includes('4242'), 'aborted secret is absent from snapshot')

      // Snapshot refs do not act on an inactive tab.
      const beforeTabs = (await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } })).result?.structuredContent?.tabs ?? []
      const activeTabIndex = beforeTabs.findIndex(tab => tab.active)
      const otherTabIndex = beforeTabs.findIndex(tab => !tab.active)
      assert.ok(activeTabIndex >= 0 && otherTabIndex >= 0, 'two tabs are available for inactive-ref test')
      const staleSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      const staleRef = staleSnap.result?.structuredContent?.elements?.[0]?.ref
      assert.ok(staleRef, 'snapshot exposes a ref for stale-tab test')
      await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: otherTabIndex } })
      const staleClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { ref: staleRef } })
      assert.equal(staleClick.result?.isError, true, `stale tab ref click is refused: ${JSON.stringify(staleClick)}`)
      assert.match(staleClick.result?.content?.[0]?.text ?? '', /snapshot|inactive tab/i)
      await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: activeTabIndex } })

      // browser_wait ignores hidden child text and keeps waiting while a child frame detaches.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/wait-hidden-frame` } })
      const hiddenWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { text: 'Success', timeoutMs: 3000 } })
      assert.equal(hiddenWait.result?.isError, undefined, `wait ignores hidden frame text and sees main text: ${JSON.stringify(hiddenWait)}`)
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/wait-detached-frame` } })
      const detachedWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { text: 'hidden-frame-only-word', timeoutMs: 3000 } })
      assert.equal(detachedWait.result?.isError, undefined, `wait survives a detaching child frame: ${JSON.stringify(detachedWait)}`)

      // A read-only selector wait observes a late child frame, then snapshot refs act on its control.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/late-frame` } })
      const lateFrameWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { selector: '#widget-button', timeoutMs: 3000 } })
      assert.equal(lateFrameWait.result?.isError, undefined, `late child-frame selector wait succeeds: ${JSON.stringify(lateFrameWait)}`)
      const lateFrameSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      const lateFrameButton = lateFrameSnap.result?.structuredContent?.elements?.find(element => element.label === 'Click me')
      assert.ok(lateFrameButton?.ref, 'late child-frame button appears in snapshot after the wait')
      const lateFrameClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { ref: lateFrameButton.ref } })
      assert.equal(lateFrameClick.result?.isError, undefined, `late child-frame ref click succeeds: ${JSON.stringify(lateFrameClick)}`)
      const lateFrameAfter = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.ok(lateFrameAfter.result?.structuredContent?.text?.includes('widget-clicked'), 'late child-frame click took effect')

      // Invalid selectors fail immediately instead of spinning until the wait timeout.
      const invalidStarted = Date.now()
      const invalidWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { selector: 'input[[', timeoutMs: 4000 } })
      assert.equal(invalidWait.result?.isError, true, `invalid selector wait errors: ${JSON.stringify(invalidWait)}`)
      assert.ok(Date.now() - invalidStarted < 2000, `invalid selector failed immediately (${Date.now() - invalidStarted}ms)`)

      // Dense main pages still reserve snapshot quota for child frames and flag truncation.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/dense` } })
      const denseSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: { maxLength: 500 } })
      assert.equal(denseSnap.result?.structuredContent?.truncated, true, 'dense snapshot reports truncation')
      assert.ok((denseSnap.result?.structuredContent?.elements?.length ?? 0) <= 200, 'snapshot respects global element cap')
      assert.ok(denseSnap.result?.structuredContent?.elements?.some(element => element.frameUrl === `${crossOriginUrl}/widget` && element.label === 'Click me'), `dense page snapshot reserves child-frame elements: ${JSON.stringify(denseSnap)}`)
      assert.ok(denseSnap.result?.structuredContent?.text?.includes(`[frame ${crossOriginUrl}/widget]`), `dense page snapshot reserves child-frame text: ${JSON.stringify(denseSnap)}`)

      // Hidden iframes are omitted by default and included with includeHidden.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/hidden-frame` } })
      const hiddenFrameSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.ok(!JSON.stringify(hiddenFrameSnap.result?.structuredContent).includes('hidden-frame-only-word'), 'hidden iframe content is omitted by default')
      assert.ok(!hiddenFrameSnap.result?.structuredContent?.elements?.some(element => element.frameUrl), 'hidden iframe elements are omitted by default')
      const hiddenIncludedSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: { includeHidden: true } })
      assert.ok(hiddenIncludedSnap.result?.structuredContent?.text?.includes('hidden-frame-only-word'), 'includeHidden includes hidden iframe text')
      assert.ok(hiddenIncludedSnap.result?.structuredContent?.elements?.some(element => element.frameUrl === `${crossOriginUrl}/hidden-only`), 'includeHidden includes hidden iframe elements')

      // 25 hidden iframes before the CAPTCHA do not consume snapshot frame slots or hide it.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/hidden-frames-before-captcha` } })
      const hiddenFramesSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.ok(hiddenFramesSnap.result?.structuredContent?.elements?.some(element => element.label === 'Click me' && element.frameUrl === `${crossOriginUrl}/widget`), `visible CAPTCHA frame is indexed after hidden iframes: ${JSON.stringify(hiddenFramesSnap)}`)
      const hiddenFramesWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { selector: '#widget-button', timeoutMs: 3000 } })
      assert.equal(hiddenFramesWait.result?.isError, undefined, `visible CAPTCHA selector is found after hidden iframes: ${JSON.stringify(hiddenFramesWait)}`)

      // An iframe made visible inside a hidden wrapper is listed; the ones hidden with it are not.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/visible-frames-in-hidden-wrappers` } })
      const wrappersSnap = (await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })).result?.structuredContent
      assert.equal(wrappersSnap?.elements?.filter(element => element.label === 'Click me').length, 3, `visible iframes in hidden wrappers are listed: ${JSON.stringify(wrappersSnap)}`)
      assert.ok(!wrappersSnap.elements.some(element => element.frameUrl === `${crossOriginUrl}/hidden-only`), 'iframes hidden by their wrapper are omitted')
      const wrappersWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { selector: '#widget-button', timeoutMs: 3000 } })
      assert.equal(wrappersWait.result?.isError, undefined, `wait finds a visible iframe in a hidden wrapper: ${JSON.stringify(wrappersWait)}`)

      // Unused frame budget returns to the main page when iframes are empty.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/empty-frame` } })
      const emptyFrameSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: { maxLength: 12000 } })
      assert.equal(emptyFrameSnap.result?.structuredContent?.elements?.length, 190, 'empty iframe does not consume main-page element quota')
      assert.ok((emptyFrameSnap.result?.structuredContent?.text?.length ?? 0) > 10000, `empty iframe does not consume main-page text quota: ${emptyFrameSnap.result?.structuredContent?.text?.length}`)

      // One ad iframe with many links cannot consume all shared budget before the CAPTCHA frame.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/dense-frames` } })
      const denseFramesSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.ok(denseFramesSnap.result?.structuredContent?.elements?.some(element => element.label === 'Click me' && element.frameUrl === `${crossOriginUrl}/widget`), `per-frame fair share keeps the later CAPTCHA frame visible: ${JSON.stringify(denseFramesSnap)}`)

      // Empty iframes after a form give their unused share back to it.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/form-before-empty-frames` } })
      const formSnap = (await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })).result?.structuredContent
      assert.equal(formSnap?.elements?.length, 32, `every form control is listed beside empty iframes: ${JSON.stringify(formSnap)}`)
      assert.ok(formSnap.elements.some(element => element.label === 'Submit form'), 'the last form control is reachable')
      assert.ok(formSnap.text.includes('Field 29'), 'the whole form text is returned')
      assert.equal(formSnap.truncated, undefined, 'nothing was cut')

      // Long frame URLs do not crowd out the text of the frames or of the page.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/long-url-frames` } })
      const longUrlSnap = (await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })).result?.structuredContent
      for (let index = 0; index < 16; index += 1)
        assert.ok(longUrlSnap?.text?.includes(`instruction ${index};`), `text of long-URL frame ${index} is returned`)
      assert.ok(longUrlSnap.text.length > 11500, `unused frame text budget returns to the page: ${longUrlSnap.text.length}`)

      // A page that replaces its input while the secret is typed is still submitted, once.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/remounting-input` } })
      const remountFill = await session1.rpc('tools/call', {
        name: 'browser_fill',
        arguments: {
          selector: '#remount',
          secret: { reference: slowSecretReference },
          submit: true,
          timeoutMs: 5000,
        },
      })
      assert.equal(remountFill.result?.isError, undefined, `secret submits through a replaced input: ${JSON.stringify(remountFill)}`)
      const remountTitle = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.title' } })
      assert.match(remountTitle.result?.structuredContent?.result, /^Submitted [1-9]/, 'the filled value was submitted')

      // A valid ref waits for a busy page within the action timeout, then reports it as busy.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/busy-page` } })
      const busySnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      const busyRef = busySnap.result?.structuredContent?.elements?.find(element => element.label === 'Busy action')?.ref
      // The page blocks after a delay so browser_evaluate itself has already returned.
      const blockFor = async (ms) => {
        await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: `() => { setTimeout(() => { const end = Date.now() + ${ms}; while (Date.now() < end); }, 700); return true }` } })
        await new Promise(resolve => setTimeout(resolve, 800))
      }

      await blockFor(2500)
      const busyTimeout = await session1.rpc('tools/call', { name: 'browser_click', arguments: { ref: busyRef, timeoutMs: 500 } })
      assert.match(JSON.stringify(busyTimeout), /stayed busy/, 'a busy page is not reported as a stale ref')
      await blockFor(2500)
      const busyClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { ref: busyRef } })
      assert.equal(busyClick.result?.isError, undefined, `ref click waits for a busy page: ${JSON.stringify(busyClick)}`)

      // data: iframe URLs are reduced to their scheme and bounded in snapshot output.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/data-frame` } })
      const dataFrameSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: { maxLength: 500 } })
      assert.ok(JSON.stringify(dataFrameSnap.result?.structuredContent).length < 100000, 'data: iframe URL cannot inflate snapshot output')
      assert.ok(dataFrameSnap.result?.structuredContent?.elements?.some(element => element.frameUrl === 'data:'), 'data: frameUrl is reduced to its scheme')
      assert.ok(dataFrameSnap.result?.structuredContent?.text?.includes('[frame data:]'), 'data: frame text label uses the bounded URL')

      // Nested iframes inside hidden parent frames are still hidden unless includeHidden is set.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/nested-hidden-frame` } })
      const nestedHiddenSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      assert.ok(!JSON.stringify(nestedHiddenSnap.result?.structuredContent).includes('widget-clicked'), 'nested hidden iframe content is omitted')
      assert.ok(!nestedHiddenSnap.result?.structuredContent?.elements?.some(element => element.label === 'Click me'), 'nested hidden iframe elements are omitted')
      const nestedIncludedSnap = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: { includeHidden: true } })
      assert.ok(nestedIncludedSnap.result?.structuredContent?.elements?.some(element => element.label === 'Click me'), 'includeHidden includes nested hidden iframe elements')

      // A blocked iframe thread does not stall click/captcha inspection beyond its bounded timeout.
      const blockedNav = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/blocked-frame`, waitUntil: 'commit' } })
      assert.equal(blockedNav.result?.isError, undefined, `blocked-frame page commits: ${JSON.stringify(blockedNav)}`)
      await new Promise(resolve => setTimeout(resolve, 400))
      const blockedWait = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { selector: '#main-button', timeoutMs: 3000 } })
      assert.equal(blockedWait.result?.isError, undefined, `main button is usable beside a blocked iframe: ${JSON.stringify(blockedWait)}`)
      const blockedStarted = Date.now()
      const blockedClick = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#main-button', timeoutMs: 3000 } })
      const blockedElapsed = Date.now() - blockedStarted
      assert.equal(blockedClick.result?.isError, undefined, `main click succeeds beside a blocked iframe: ${JSON.stringify(blockedClick)}`)
      assert.ok(blockedElapsed < 8000, `blocked iframe does not stall the action (${blockedElapsed}ms)`)
      const mainAfterBlocked = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.title' } })
      assert.equal(mainAfterBlocked.result?.structuredContent?.result, 'Main clicked', 'main page interaction took effect beside blocked iframe')

      // Masking cannot be verified in a blocked iframe: fail closed without holding later calls.
      const blockedShot = await session1.rpc('tools/call', { name: 'browser_screenshot', arguments: {} })
      assert.equal(blockedShot.result?.isError, true, 'screenshot fails closed beside a blocked iframe')
      assert.match(JSON.stringify(blockedShot), /no screenshot was taken/, 'screenshot explains the unresponsive frame')

      // Several blocked iframes neither hide content that appears elsewhere nor extend the wait.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/blocked-frames-late-content`, waitUntil: 'commit' } })
      const lateFrame = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { text: 'frame ready now', timeoutMs: 10000 } })
      assert.equal(lateFrame.result?.isError, undefined, `late text in a healthy frame is found beside blocked iframes: ${JSON.stringify(lateFrame)}`)
      for (const target of [{ text: 'main ready now' }, { selector: '#late-main' }]) {
        await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { world: 'main', expression: '() => { document.querySelector("#late-main")?.remove(); window.showLate(); return true }' } })
        const lateMain = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { ...target, timeoutMs: 1500 } })
        assert.equal(lateMain.result?.isError, undefined, `late main-page content is found beside blocked iframes: ${JSON.stringify(lateMain)}`)
      }

      const lateStarted = Date.now()
      const lateMissing = await session1.rpc('tools/call', { name: 'browser_wait', arguments: { selector: '#never', timeoutMs: 500 } })
      assert.match(JSON.stringify(lateMissing), /Timeout 500ms exceeded/, 'missing content still times out')
      assert.ok(Date.now() - lateStarted < 1500, `blocked iframes do not extend the wait (${Date.now() - lateStarted}ms)`)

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
      // Dialogs of Chrome itself neither stop the browser nor hold later downloads. The
      // page keeps its state, which a restarted browser would lose. An IP address cannot
      // ask for a passkey, hence the host name.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl.replace('127.0.0.1', 'localhost')}/files` } })
      const dialogs = {
        file: 'showOpenFilePicker()',
        folder: 'showDirectoryPicker()',
        save: 'showSaveFilePicker()',
        screen: 'navigator.mediaDevices.getDisplayMedia()',
        payment: 'new PaymentRequest([{ supportedMethods: location.origin + "/pay", data: {} }], { total: { label: "x", amount: { currency: "EUR", value: "1" } } }).show()',
        wallet: 'navigator.credentials.get({ digital: { requests: [{ protocol: "openid4vp-v1-unsigned", data: {} }] } })',
        app: 'Promise.reject(location = "zoommtg://join")',
        mail: 'Promise.reject(location = "mailto:someone@example.test")',
        passkey: 'navigator.credentials.get({ publicKey: { challenge: new Uint8Array(16), timeout: 60000 } })',
      }
      const dialogButtons = Object.entries(dialogs).map(([name, request]) => `["${name}", () => ${request}]`).join(',')
      await session1.rpc('tools/call', {
        name: 'browser_evaluate',
        arguments: {
          world: 'main',
          expression: `() => {
        window.answers = {}
        for (const [name, request] of [${dialogButtons}]) {
          const button = document.body.appendChild(document.createElement('button'))
          button.id = 'ask-' + name
          button.onclick = () => request().then(() => { window.answers[name] = 'accepted' }, (error) => { window.answers[name] = error.name })
        }
        const label = document.body.appendChild(document.createElement('label'))
        label.id = 'ask-label'
        label.htmlFor = 'hidden-file'
        label.textContent = 'Attach'
        return true
      }`,
        },
      })
      for (const name of ['label', ...Object.keys(dialogs)]) {
        const asked = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: `#ask-${name}` } })
        assert.equal(asked.result?.isError, undefined, `${name} request clicked: ${JSON.stringify(asked)}`)
        await new Promise(resolve => setTimeout(resolve, 500))
      }

      const answers = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { world: 'main', expression: 'window.answers' } })
      assert.deepEqual(answers.result?.structuredContent?.result, {
        file: 'AbortError',
        folder: 'AbortError',
        save: 'AbortError',
        screen: 'NotAllowedError',
        payment: 'NotSupportedError',
        wallet: 'NotAllowedError',
      }, 'every dialog but the passkey one is refused at once')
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

      // A PDF inside a page is saved too: Chrome shows only a placeholder for it.
      const embedded = await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/embedded-pdfs` } })
      const embeddedFiles = embedded.result?.structuredContent?.downloads ?? []
      assert.deepEqual(embeddedFiles.map(item => item.state), ['completed', 'completed', 'completed'], `embedded PDFs are saved: ${JSON.stringify(embedded)}`)
      for (const file of embeddedFiles)
        assert.equal(await readFile(file.path, 'utf8'), pdfBytes)

      // So is one the page generated, under the name the server gave it, and only once.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/generated-pdfs` } })
      const invoice = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#generate' } })
      assert.deepEqual(invoice.result?.structuredContent?.downloads?.map(item => [item.state, item.fileName]), [['completed', 'Invoice 12.pdf']], `PDF of a form is saved: ${JSON.stringify(invoice)}`)
      const preview = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#blob' } })
      const previewFile = preview.result?.structuredContent?.downloads?.[0]
      assert.equal(previewFile?.state, 'completed', `PDF of a script is saved: ${JSON.stringify(preview)}`)
      assert.equal(await readFile(previewFile.path, 'utf8'), '%PDF-1.4 blob')

      // The same holds in a frame of another site and behind a service worker.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/viewer` } })
      await session1.rpc('tools/call', { name: 'browser_wait', arguments: { text: 'Open the app', timeoutMs: 5000 } })
      const viewer = await session1.rpc('tools/call', { name: 'browser_snapshot', arguments: {} })
      const generateRef = viewer.result?.structuredContent?.elements?.find(element => element.label === 'Generate')?.ref
      const framedInvoice = await session1.rpc('tools/call', { name: 'browser_click', arguments: { ref: generateRef } })
      assert.deepEqual(framedInvoice.result?.structuredContent?.downloads?.map(item => item.state), ['completed'], `PDF in a frame of another site is saved: ${JSON.stringify(framedInvoice)}`)
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/worker/page` } })
      for (let attempt = 0; attempt < 50; attempt += 1) {
        const title = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.title' } })
        if (title.result?.structuredContent?.result === 'Controlled')
          break
        await new Promise(resolve => setTimeout(resolve, 100))
      }

      const worked = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: 'button' } })
      assert.deepEqual(worked.result?.structuredContent?.downloads?.map(item => item.state), ['completed'], `PDF behind a service worker is saved: ${JSON.stringify(worked)}`)
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/generated-pdfs` } })

      // Neither a form nor a server redirect to an application leaves the page or holds it.
      for (const selector of ['#mail', '#app', '#generate']) {
        const applied = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector, timeoutMs: 5000 } })
        assert.equal(applied.result?.isError, undefined, `${selector} answers: ${JSON.stringify(applied)}`)
        assert.match(applied.result.structuredContent.url, /generated-pdfs$/)
      }

      // A popup has the size its page asks for.
      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/embedded-pdfs` } })
      const popup = await session1.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#popup' } })
      const popupIndex = popup.result?.structuredContent?.newTabs?.[0]?.index
      await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: popupIndex } })
      const popupSize = await session1.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '[location.pathname, innerWidth]' } })
      assert.deepEqual(popupSize.result?.structuredContent?.result, ['/whoami', 500])
      await session1.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'close', index: popupIndex } })

      await session1.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/files` } })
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
    // This one keeps Chrome's own sandbox where the host allows it, like a native node.
    const session2 = spawnMcp({ CAIRN_BROWSER_NO_SANDBOX: undefined, CAIRN_MCP_ORIGIN: baseUrl, CAIRN_MCP_RUN_TOKEN: runToken })
    try {
      await session2.rpc('initialize', { protocolVersion: '2025-03-26' })
      const whoami = await session2.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/whoami` } })
      assert.equal(whoami.result?.isError, undefined, `session 2 navigate succeeded: ${JSON.stringify(whoami)}`)
      const check = await session2.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '() => ({ cookie: document.querySelector("#cookie").textContent, session: document.querySelector("#session").textContent, ls: localStorage.getItem("cairn_smoke_ls") })' } })
      assert.equal(check.result?.structuredContent?.result?.session, 'SESSION_KEPT', `session 2 restored a cookie without expiry: ${JSON.stringify(check)}`)
      assert.equal(check.result?.structuredContent?.result?.cookie, 'LOGGED_IN', `session 2 restored HttpOnly cookie from persisted profile: ${JSON.stringify(check)}`)
      assert.equal(check.result?.structuredContent?.result?.ls, 'persisted-ls-ok', 'session 2 restored localStorage from persisted profile')
      // Closing the last tab does not end the session of a cookie without expiry.
      const tabs = await session2.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'list' } })
      for (const { index } of tabs.result.structuredContent.tabs.toReversed())
        await session2.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'close', index } })
      await session2.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/whoami` } })
      const reopened = await session2.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.querySelector("#session").textContent' } })
      assert.equal(reopened.result?.structuredContent?.result, 'SESSION_KEPT', `closing the last tab keeps the session: ${JSON.stringify(reopened)}`)

      // Nor does a page that closes the last tab itself.
      await session2.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/closing` } })
      await session2.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#open' } })
      await session2.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'select', index: 1 } })
      await session2.rpc('tools/call', { name: 'browser_tabs', arguments: { action: 'close', index: 0 } })
      const selfClosed = await session2.rpc('tools/call', { name: 'browser_click', arguments: { selector: '#close' } })
      assert.equal(selfClosed.result?.structuredContent?.activeTabClosed, true, `the last tab closed itself: ${JSON.stringify(selfClosed)}`)
      await session2.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/whoami` } })
      const signedIn = await session2.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: 'document.querySelector("#session").textContent' } })
      assert.equal(signedIn.result?.structuredContent?.result, 'SESSION_KEPT', `a self-closing last tab keeps the session: ${JSON.stringify(signedIn)}`)
      const closed = await session2.rpc('tools/call', { name: 'browser_close', arguments: {} })
      assert.equal(closed.result?.isError, undefined, 'session 2 closed cleanly')
    }
    finally {
      session2.rl.close()
      session2.child.stdin.end()
      if (session2.child.exitCode === null && session2.child.signalCode === null)
        await new Promise(resolve => session2.child.once('exit', resolve))
    }

    await displaysStopped('every virtual screen stops with its browser')

    // Even a killed server leaves no virtual screen behind.
    const killed = spawnMcp({ CAIRN_MCP_ORIGIN: baseUrl, CAIRN_MCP_RUN_TOKEN: runToken })
    await killed.rpc('initialize', { protocolVersion: '2025-03-26' })
    await killed.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/whoami` } })
    assert.equal((await displayDirectories()).length, 1)
    killed.child.kill('SIGKILL')
    await displaysStopped('a killed server leaves no virtual screen behind')
    // A killed server never releases its lease: the installation lets it expire.
    activeLease = null
    upload = null

    // A native unit stops by signalling all its processes at once, the screen's included.
    const stopped = spawnMcp({ CAIRN_MCP_ORIGIN: baseUrl, CAIRN_MCP_RUN_TOKEN: runToken })
    await stopped.rpc('initialize', { protocolVersion: '2025-03-26' })
    await stopped.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/whoami` } })
    assert.equal((await displayDirectories()).length, 1)
    const processes = await runningProcesses()
    const unit = [stopped.child.pid]
    for (const parent of unit)
      unit.push(...processes.filter(item => item.parent === parent).map(item => item.pid))
    const stoppedExit = new Promise(resolve => stopped.child.once('exit', (code, signal) => resolve({ code, signal })))
    for (const pid of unit) {
      try {
        process.kill(pid, 'SIGTERM')
      }
      catch {}
    }

    await displaysStopped('a stopped unit leaves no virtual screen behind')
    // The screen goes first: the server still saves the profile and releases its
    // lease. The next server opens the profile only after that, as in the product.
    const stoppedExited = await stoppedExit
    stopped.rl.close()
    assert.equal(stoppedExited.code, 0, `a stopped unit saves its profile and exits cleanly (code=${stoppedExited.code}, signal=${stoppedExited.signal}, stderr=${stopped.getStderr()})`)
    assert.equal(activeLease, null, 'a stopped unit releases its browser profile lease')

    // Node's own directory holds the server's runtime but not Xvfb.
    const headless = spawnMcp({ CAIRN_MCP_ORIGIN: baseUrl, CAIRN_MCP_RUN_TOKEN: runToken, PATH: path.dirname(process.execPath) })
    try {
      await headless.rpc('initialize', { protocolVersion: '2025-03-26' })
      const degraded = await headless.rpc('tools/call', { name: 'browser_navigate', arguments: { url: `${baseUrl}/whoami` } })
      assert.equal(degraded.result?.isError, undefined, `Chrome opens without Xvfb: ${JSON.stringify(degraded)}`)
      assert.match(degraded.result.structuredContent.displayWarning ?? '', /Xvfb is not installed/)
      const degradedSize = await headless.rpc('tools/call', { name: 'browser_evaluate', arguments: { expression: '[outerWidth, outerHeight]' } })
      assert.deepEqual(degradedSize.result?.structuredContent?.result, [1440, 900])
    }
    finally {
      headless.rl.close()
      headless.child.stdin.end()
      if (headless.child.exitCode === null && headless.child.signalCode === null)
        await new Promise(resolve => headless.child.once('exit', resolve))
    }

    assert.equal(headless.child.exitCode, 0, `the last server saves its profile and exits cleanly (signal=${headless.child.signalCode}, stderr=${headless.getStderr()})`)
    assert.equal(activeLease, null, 'the last server releases its browser profile lease')

    process.stdout.write('Patchright offline MCP smoke passed (run-token guard, windowed Chrome on a private virtual screen, headless fallback, snapshot masking, strict-CSP browser_evaluate in both worlds, popup/new-tab reporting, multi-tab save restore, downloads and uploads, one-time codes and secret fills, CAPTCHA and cross-origin child-frame solving regressions, SIGTERM persist + cross-session cookie restore).\n')
  }
  finally {
    server.close()
    crossOrigin.close()
    await rm(downloadDir, { recursive: true, force: true })
    await rm(uploadDir, { recursive: true, force: true })
    await rm(temporaryDir, { recursive: true, force: true })
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
