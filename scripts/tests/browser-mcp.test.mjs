import { Buffer } from 'node:buffer'
import { EventEmitter } from 'node:events'
import {
  mkdir,
  mkdtemp,
  readFile,
  rm,
  stat,
  symlink,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { gzipSync } from 'node:zlib'
import {
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import { detectCaptchaFromMetadata, isCaptchaSelector } from '../../deploy/browser/lib/captcha.mjs'
import {
  isIncludedProfilePath,
  packProfileDirectory,
  pullProfile,
  unpackProfileArchive,
} from '../../deploy/browser/lib/profile.mjs'
import {
  assertSafeNavigationUrl,
  sanitizeUrl,
  SecretRedactor,
} from '../../deploy/browser/lib/redaction.mjs'
import { readSecretReference, resolveChannelOrigin } from '../../deploy/browser/lib/secret-bridge.mjs'
import { BrowserSession } from '../../deploy/browser/lib/session.mjs'
import { createHandler } from '../../deploy/browser/mcp-server.mjs'
import { BROWSER_TOOL_NAMES } from '../../deploy/browser/tools.mjs'

class FakePage extends EventEmitter {
  constructor() {
    super()
    this._url = 'about:blank'
    this._title = ''
    this._closed = false
    this._evalResult = null
    this._captcha = false
    this._failEvaluate = false
    this.filledValues = []
    this.clickedSelectors = []
    this.listenedEvents = []
  }

  on(event, listener) {
    this.listenedEvents.push(event)
    return super.on(event, listener)
  }

  url() {
    return this._url
  }

  async title() {
    return this._title
  }

  isClosed() {
    return this._closed
  }

  frames() {
    return this._captcha ? [{ url: () => 'https://challenges.cloudflare.com/turnstile/v0' }] : [{ url: () => this._url }]
  }

  async goto(url) {
    this._url = url
    this._title = url.includes('captcha') ? 'Just a moment...' : 'Test Portal'
    this._captcha = url.includes('captcha')
    return { status: () => 200 }
  }

  async waitForLoadState() {}

  async evaluate(fn, arg) {
    if (arg && typeof arg === 'object' && 'selector' in arg) {
      return {
        totalCount: 1,
        truncated: false,
        matches: [
          {
            tag: 'div',
            id: 'status',
            role: 'status',
            name: '',
            text: `Portal ready ${this._secretLeak || ''}`.trim(),
            visible: true,
          },
        ],
      }
    }

    if (arg && typeof arg === 'object' && 'maxLength' in arg) {
      return {
        title: this._title,
        elements: [
          {
            ref: '@e1',
            tag: 'input',
            type: 'email',
            name: 'email',
            value: '',
          },
          {
            ref: '@e2',
            tag: 'input',
            type: 'password',
            name: 'password',
            value: '[PASSWORD]',
          },
          {
            ref: '@e3',
            tag: 'button',
            label: 'Verify human',
            isCaptcha: true,
          },
        ],
        text: `Welcome ${this._secretLeak || ''}`.trim(),
      }
    }

    return { selectors: this._captcha ? ['.cf-turnstile'] : [], text: this._captcha ? 'Verify you are human' : 'Portal home' }
  }

  locator(selector) {
    const page = this
    return {
      first() {
        return {
          async evaluate(fn, _arg, options) {
            if (page._failEvaluate)
              throw new Error('Timeout waiting for element')
            page.lastEvaluateOptions = options
            const isPassword = selector.includes('password') || selector.includes('@e2')
            const isCaptcha = selector.includes('captcha') || selector.includes('@e3')
            if (String(fn).includes('isPassword'))
              return { isPassword, isCaptcha }
            return isCaptcha
          },
          async fill(value) {
            page.filledValues.push({ selector, value })
          },
          async click() {
            page.clickedSelectors.push(selector)
          },
          async press() {},
          async selectOption() {},
          async waitFor() {},
        }
      },
    }
  }

  async close() {
    this._closed = true
    this.emit('close')
  }
}

class FakeContext extends EventEmitter {
  constructor(page) {
    super()
    this._pages = [page]
    this.closed = false
  }

  setDefaultTimeout() {}

  pages() {
    return this._pages
  }

  async newPage() {
    const page = new FakePage()
    this._pages.push(page)
    this.emit('page', page)
    return page
  }

  async close() {
    this.closed = true
  }
}

describe('patchright browser MCP helpers', () => {
  it('packs only persistent session files and rejects traversal or caches', async () => {
    const source = await mkdtemp(path.join(os.tmpdir(), 'cairn-bp-src-'))
    const target = await mkdtemp(path.join(os.tmpdir(), 'cairn-bp-dst-'))
    try {
      await mkdir(path.join(source, 'Default/Network'), { recursive: true })
      await mkdir(path.join(source, 'Default/Cache'), { recursive: true })
      await mkdir(path.join(source, 'Crashpad'), { recursive: true })
      await writeFile(path.join(source, 'Local State'), '{"os_crypt":{}}')
      await writeFile(path.join(source, 'Default/Network/Cookies'), 'cookie-db-bytes')
      await writeFile(path.join(source, 'Default/Cache/data_0'), 'huge-cache')
      await writeFile(path.join(source, 'Crashpad/dump.dmp'), 'crash')
      await writeFile(path.join(source, 'SingletonLock'), 'lock')
      await symlink('/etc/hosts', path.join(source, 'Default/evil-link'))

      const archive = await packProfileDirectory(source)
      const count = await unpackProfileArchive(archive, target)
      expect(count).toBe(2)
      expect(await readFile(path.join(target, 'Local State'), 'utf8')).toBe('{"os_crypt":{}}')
      expect(await readFile(path.join(target, 'Default/Network/Cookies'), 'utf8')).toBe('cookie-db-bytes')
      await expect(stat(path.join(target, 'Default/Cache/data_0'))).rejects.toThrow()
      await expect(stat(path.join(target, 'SingletonLock'))).rejects.toThrow()
      await expect(stat(path.join(target, 'Default/evil-link'))).rejects.toThrow()

      // Reject path traversal payloads in corrupt archives
      const badHeader = Buffer.from(JSON.stringify({ version: 1, files: [{ path: '../escape', size: 1 }] }))
      const len = Buffer.alloc(4)
      len.writeUInt32BE(badHeader.length, 0)
      const badArchive = gzipSync(Buffer.concat([Buffer.from('CAIRNBP1'), len, badHeader, Buffer.from('x')]))
      await expect(unpackProfileArchive(badArchive, target)).rejects.toThrow(/Unsafe browser profile path/)
    }
    finally {
      await rm(source, { recursive: true, force: true })
      await rm(target, { recursive: true, force: true })
    }
  })

  it('filters excluded paths properly', () => {
    expect(isIncludedProfilePath('Default/Network/Cookies')).toBe(true)
    expect(isIncludedProfilePath('Default/Local Storage/leveldb/000003.log')).toBe(true)
    expect(isIncludedProfilePath('Default/Cache/f_0001')).toBe(false)
    expect(isIncludedProfilePath('SingletonSocket')).toBe(false)
    expect(isIncludedProfilePath('../secret')).toBe(false)
    expect(isIncludedProfilePath('/etc/passwd')).toBe(false)
  })

  it('detects CAPTCHA and human-verification gates and blocks CAPTCHA selectors', () => {
    expect(detectCaptchaFromMetadata({ frameUrls: ['https://challenges.cloudflare.com/turnstile'] }).required).toBe(true)
    expect(detectCaptchaFromMetadata({ frameUrls: ['https://www.google.com/recaptcha/api2/anchor'] }).required).toBe(true)
    expect(detectCaptchaFromMetadata({ selectors: ['[data-sitekey]'] }).required).toBe(true)
    expect(detectCaptchaFromMetadata({ selectors: ['[data-captcha]'] }).required).toBe(true)
    expect(detectCaptchaFromMetadata({ selectors: ['iframe[src*="challenges.cloudflare.com"]'] }).required).toBe(true)
    expect(detectCaptchaFromMetadata({ selectors: ['iframe[src*="captcha-delivery.com"]'] }).required).toBe(true)
    expect(detectCaptchaFromMetadata({ text: 'Veuillez compléter le CAPTCHA pour continuer.' }).required).toBe(true)
    expect(detectCaptchaFromMetadata({ title: 'Just a moment...' }).required).toBe(true)
    // Ordinary body copy containing "just a moment" must not false-positive.
    expect(detectCaptchaFromMetadata({ title: 'Support Article', text: 'Please wait just a moment while your receipt loads.' }).required).toBe(false)
    expect(detectCaptchaFromMetadata({ url: 'https://portal.example.test/dashboard', title: 'Dashboard', text: 'Invoices' }).required).toBe(false)
    expect(isCaptchaSelector('.cf-turnstile input')).toBe(true)
    expect(isCaptchaSelector('#g-recaptcha')).toBe(true)
    expect(isCaptchaSelector('[data-sitekey]')).toBe(true)
    expect(isCaptchaSelector('button.submit')).toBe(false)
  })

  it('sanitizes URLs, redacts secrets, and omits arbitrary JavaScript eval tools', () => {
    const redactor = new SecretRedactor()
    redactor.remember('super-secret-password-99')
    expect(redactor.redactString('Failed for super-secret-password-99!')).toBe('Failed for [REDACTED]!')

    expect(sanitizeUrl('https://user:pass@example.test/cb?code=123&tab=home#frag'))
      .toBe('https://redacted:redacted@example.test/cb?code=%5BREDACTED%5D&tab=home')

    expect(BROWSER_TOOL_NAMES).toContain('browser_query')
    expect(BROWSER_TOOL_NAMES).not.toContain('browser_evaluate')

    expect(() => assertSafeNavigationUrl('file:///etc/passwd')).toThrow()
    expect(() => assertSafeNavigationUrl('https://user:pass@example.test/')).toThrow()
    expect(assertSafeNavigationUrl('https://example.test/login')).toBe('https://example.test/login')
  })

  it('validates loopback channel origin and calls /plugin-command for 1Password references', async () => {
    expect(resolveChannelOrigin('http://127.0.0.1:5202')).toBe('http://127.0.0.1:5202')
    expect(() => resolveChannelOrigin('https://evil.example.com')).toThrow()
    expect(() => resolveChannelOrigin('http://127.0.0.1:0')).toThrow()

    const fetchImpl = vi.fn(async (url, init) => {
      expect(url).toBe('http://127.0.0.1:5202/plugin-command')
      expect(init.headers.authorization).toBe('Bearer run-tok')
      expect(JSON.parse(init.body)).toEqual({
        plugin: 'onepassword',
        command: 'read',
        args: ['--account', 'acc-1', 'op://Work/Portal/password'],
      })
      return {
        ok: true,
        async json() {
          return { output: 'secret', value: 'my-secret-value' }
        },
      }
    })
    const secret = await readSecretReference({
      accountId: 'acc-1',
      reference: 'op://Work/Portal/password',
      origin: 'http://127.0.0.1:5202',
      token: 'run-tok',
      fetchImpl,
    })
    expect(secret).toBe('my-secret-value')
  })

  it('enforces no console capture, password protection, secret redaction, CAPTCHA refusal, and profile sync', async () => {
    const page = new FakePage()
    const context = new FakeContext(page)
    let pushed = null
    let launchedDir = null

    const session = new BrowserSession({
      syncEnabled: true,
      loadChromium: async () => ({
        async launchPersistentContext(userDataDir) {
          launchedDir = userDataDir
          await writeFile(path.join(userDataDir, 'Local State'), '{"saved":true}')
          return context
        },
      }),
      profileOps: {
        pullProfile: async () => ({ leaseId: 'lease-1', revision: 'rev-0', archive: null }),
        pushProfile: async (payload) => {
          pushed = payload
          return { revision: 'rev-1' }
        },
        releaseProfileLease: async () => {},
      },
      readSecret: async () => 'TopSecretPass!42',
    })

    const handler = createHandler(session)
    const init = await handler.dispatch({
      jsonrpc: '2.0',
      id: 1,
      method: 'initialize',
      params: { protocolVersion: '2025-03-26' },
    })
    expect(init.result.serverInfo.name).toBe('cairn_browser')

    const listed = await handler.dispatch({ jsonrpc: '2.0', id: 2, method: 'tools/list' })
    expect(listed.result.tools.map(t => t.name)).toEqual(BROWSER_TOOL_NAMES)
    expect(BROWSER_TOOL_NAMES.some(name => name.includes('console'))).toBe(false)

    // Navigate and verify no console listener was attached
    const nav = await handler.dispatch({
      jsonrpc: '2.0',
      id: 3,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/login' } },
    })
    expect(nav.result.isError).toBeUndefined()
    expect(page.listenedEvents).not.toContain('console')
    expect(page.listenedEvents).toContain('pageerror')

    // Emit page error and verify it is captured
    page.emit('pageerror', new Error('Uncaught ReferenceError: boom'))
    const errs = await handler.dispatch({
      jsonrpc: '2.0',
      id: 4,
      method: 'tools/call',
      params: { name: 'browser_page_errors', arguments: {} },
    })
    expect(errs.result.structuredContent.errors).toHaveLength(1)
    expect(errs.result.structuredContent.errors[0].message).toContain('ReferenceError: boom')

    // Snapshot to collect @e refs
    const snap = await handler.dispatch({
      jsonrpc: '2.0',
      id: 5,
      method: 'tools/call',
      params: { name: 'browser_snapshot', arguments: {} },
    })
    expect(snap.result.structuredContent.elements).toHaveLength(3)

    // Refuses browser_fill on password input
    const badFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 6,
      method: 'tools/call',
      params: { name: 'browser_fill', arguments: { ref: '@e2', value: 'plaintext' } },
    })
    expect(badFill.result.isError).toBe(true)
    expect(badFill.result.content[0].text).toContain('browser_fill_secret')

    // Injects secret via browser_fill_secret and redacts it from future outputs
    const secFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 7,
      method: 'tools/call',
      params: {
        name: 'browser_fill_secret',
        arguments: { ref: '@e2', accountId: 'acc-1', reference: 'op://Work/Portal/password' },
      },
    })
    expect(secFill.result.isError).toBeUndefined()
    expect(JSON.stringify(secFill)).not.toContain('TopSecretPass!42')
    expect(page.filledValues).toEqual([{ selector: '[data-cairn-ref="@e2"]', value: 'TopSecretPass!42' }])

    // If the page somehow echoes the secret, snapshot redacts it
    page._secretLeak = 'TopSecretPass!42'
    const redactedSnap = await handler.dispatch({
      jsonrpc: '2.0',
      id: 8,
      method: 'tools/call',
      params: { name: 'browser_snapshot', arguments: {} },
    })
    expect(JSON.stringify(redactedSnap)).not.toContain('TopSecretPass!42')
    expect(redactedSnap.result.structuredContent.text).toContain('[REDACTED]')

    // Refuses clicking a CAPTCHA element
    const captchaClick = await handler.dispatch({
      jsonrpc: '2.0',
      id: 9,
      method: 'tools/call',
      params: { name: 'browser_click', arguments: { ref: '@e3' } },
    })
    expect(captchaClick.result.isError).toBe(true)
    expect(captchaClick.result.content[0].text).toContain('ask_questions')

    // Navigating to a CAPTCHA page reports humanVerification
    const captchaNav = await handler.dispatch({
      jsonrpc: '2.0',
      id: 10,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/captcha' } },
    })
    expect(captchaNav.result.structuredContent.humanVerification.humanVerificationRequired).toBe(true)

    // Closing persists encrypted profile and deletes temp directory
    const closed = await handler.dispatch({
      jsonrpc: '2.0',
      id: 11,
      method: 'tools/call',
      params: { name: 'browser_close', arguments: {} },
    })
    expect(closed.result.structuredContent.saved).toBe(true)
    expect(pushed.leaseId).toBe('lease-1')
    expect(pushed.release).toBe(true)
    expect(pushed.archive.length).toBeGreaterThan(0)
    await expect(stat(launchedDir)).rejects.toThrow()
  })

  it('bundles the native browser archive with SHA-256 manifest', async () => {
    const { execFileSync } = await import('node:child_process')
    const { createNativeBrowserArchive } = await import('../../deploy/nodes/bundle-native-browser.mjs')
    const root = await mkdtemp(path.join(os.tmpdir(), 'cairn-browser-bundle-'))
    const src = path.join(root, 'src')
    const outPrefix = path.join(root, 'native-browser')
    try {
      await mkdir(path.join(src, 'lib'), { recursive: true })
      await mkdir(path.join(src, 'browsers/chromium-1234'), { recursive: true })
      await writeFile(path.join(src, 'mcp-server.mjs'), 'console.log("ok")\n')
      await writeFile(path.join(src, 'lib/session.mjs'), 'export const ok = true\n')
      await writeFile(path.join(src, 'browsers/chromium-1234/chrome'), '#!/bin/sh\n', { mode: 0o755 })

      const archive = await createNativeBrowserArchive(src, outPrefix, '1.66.1')

      const manifestRaw = execFileSync(
        'python3',
        ['-c', 'import sys,zipfile; print(zipfile.ZipFile(sys.argv[1]).read("manifest.json").decode())', archive],
        { encoding: 'utf8' },
      )
      const manifest = JSON.parse(manifestRaw)
      expect(manifest.version).toBe(1)
      expect(manifest.patchright).toBe('1.66.1')
      expect(manifest.files.map(file => file.path)).toEqual([
        'browsers/chromium-1234/chrome',
        'lib/session.mjs',
        'mcp-server.mjs',
      ])
      expect(manifest.files[0].mode).toBe('0555')
      expect(manifest.files[0].sha256).toMatch(/^[a-f0-9]{64}$/)
    }
    finally {
      await rm(root, { recursive: true, force: true })
    }
  })

  it('recovers from closing the last tab, falls back when Chromium sandbox is unavailable, and cleans up after saveSession failure', async () => {
    const launchCalls = []
    let currentDir = null
    const failPush = true
    let releasedLease = null
    const session = new BrowserSession({
      syncEnabled: true,
      loadChromium: async () => ({
        async launchPersistentContext(userDataDir, options) {
          launchCalls.push({ userDataDir, options })
          // Simulate UID-1000 Ubuntu 24.04 AppArmor userns block on first sandboxed launch.
          if (launchCalls.length === 1 && options.chromiumSandbox === true)
            throw new Error('Failed to launch: No usable sandbox! Move to user namespace failed.')
          currentDir = userDataDir
          const ctx = new FakeContext(new FakePage())
          await mkdir(path.join(userDataDir, 'Default/Network'), { recursive: true })
          await writeFile(path.join(userDataDir, 'Default/Network/Cookies'), 'cookie-data')
          return ctx
        },
      }),
      profileOps: {
        async pullProfile() {
          return { leaseId: 'lease-recovery', revision: null, archive: null }
        },
        async pushProfile() {
          if (failPush)
            throw new Error('Simulated upload failure')
          return { revision: 'rev-ok' }
        },
        async releaseProfileLease({ leaseId }) {
          releasedLease = leaseId
        },
      },
    })
    const handler = createHandler(session)

    // Opening succeeds via automatic sandbox fallback.
    const nav1 = await handler.dispatch({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/login' } },
    })
    expect(nav1.result.isError).toBeUndefined()
    expect(launchCalls.some(call => call.options.chromiumSandbox === false)).toBe(true)

    // Closing the only tab succeeds and next navigation opens a fresh tab cleanly.
    const closeTab = await handler.dispatch({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: { name: 'browser_tabs', arguments: { action: 'close', index: 0 } },
    })
    expect(closeTab.result.isError).toBeUndefined()
    expect(closeTab.result.structuredContent.remainingTabs).toBe(0)

    const nav2 = await handler.dispatch({
      jsonrpc: '2.0',
      id: 3,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/dashboard' } },
    })
    expect(nav2.result.isError).toBeUndefined()

    // Failed saveSession must wipe the volatile directory and release the lease immediately
    // without relaunching Chromium or revisiting authenticated URLs.
    const firstDir = currentDir
    const failedSave = await handler.dispatch({
      jsonrpc: '2.0',
      id: 4,
      method: 'tools/call',
      params: { name: 'browser_save_session', arguments: {} },
    })
    expect(failedSave.result.isError).toBe(true)
    await expect(stat(firstDir)).rejects.toThrow()
    expect(releasedLease).toBe('lease-recovery')

    // Subsequent close is a clean no-op and handler.drain() resolves.
    const closed = await handler.dispatch({
      jsonrpc: '2.0',
      id: 5,
      method: 'tools/call',
      params: { name: 'browser_close', arguments: {} },
    })
    await handler.drain()
    expect(closed.result.isError).toBeUndefined()
  })

  it('releases the exclusive profile lease if close fails while uploading and supports structured browser_query', async () => {
    const page = new FakePage()
    page._secretLeak = 'TopSecretPass!42'
    const context = new FakeContext(page)
    let releasedLease = null
    let openedDir = null

    const session = new BrowserSession({
      syncEnabled: true,
      loadChromium: async () => ({
        async launchPersistentContext(userDataDir) {
          openedDir = userDataDir
          await writeFile(path.join(userDataDir, 'Local State'), '{"dirty":true}')
          return context
        },
      }),
      profileOps: {
        async pullProfile() {
          return { leaseId: 'lease-close-fail', revision: null, archive: null }
        },
        async pushProfile() {
          throw new Error('Simulated 413 profile too large')
        },
        async releaseProfileLease({ leaseId }) {
          releasedLease = leaseId
        },
      },
      readSecret: async () => 'TopSecretPass!42',
    })
    const handler = createHandler(session)

    await handler.dispatch({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/login' } },
    })
    // Inject secret so redactor remembers it, then query structured DOM and verify redaction.
    await handler.dispatch({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: {
        name: 'browser_fill_secret',
        arguments: { selector: 'input[type="password"]', accountId: 'acc-1', reference: 'op://Work/Portal/password' },
      },
    })
    const queried = await handler.dispatch({
      jsonrpc: '2.0',
      id: 3,
      method: 'tools/call',
      params: { name: 'browser_query', arguments: { selector: '#status' } },
    })
    expect(queried.result.isError).toBeUndefined()
    expect(queried.result.structuredContent.matches[0].text).toBe('Portal ready [REDACTED]')

    // browser_fill refuses CAPTCHA elements as well as password inputs.
    const captchaFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 4,
      method: 'tools/call',
      params: { name: 'browser_fill', arguments: { selector: '.cf-turnstile input[name="captcha"]', value: 'abc' } },
    })
    expect(captchaFill.result.isError).toBe(true)

    // When close fails during pushProfile, it must release the manager lease and wipe tempDir.
    const failedClose = await handler.dispatch({
      jsonrpc: '2.0',
      id: 5,
      method: 'tools/call',
      params: { name: 'browser_close', arguments: {} },
    })
    expect(failedClose.result.isError).toBe(true)
    expect(releasedLease).toBe('lease-close-fail')
    await expect(stat(openedDir)).rejects.toThrow()
  })

  it('releases the lease if chunked pullProfile fails and fails closed on target inspection', async () => {
    // 1. pullProfile releases the manager's lease if a subsequent pull_chunk fails.
    const calls = []
    const fetchImpl = vi.fn(async (_url, init) => {
      const body = JSON.parse(init.body)
      calls.push(body.action)
      if (body.action === 'pull_start') {
        return {
          ok: true,
          async json() {
            return {
              leaseId: 'lease-pull-fail',
              revision: 'rev-1',
              totalBytes: 100,
              sha256: '0'.repeat(64),
              data: Buffer.from('abc').toString('base64'),
              nextOffset: 3,
            }
          },
        }
      }

      if (body.action === 'pull_chunk') {
        return {
          ok: false,
          status: 502,
          async json() {
            return { error: 'relay interrupted' }
          },
        }
      }

      return {
        ok: true,
        async json() {
          return { released: true }
        },
      }
    })
    await expect(pullProfile({
      origin: 'http://127.0.0.1:5202',
      token: 'run-tok',
      fetchImpl,
    })).rejects.toThrow(/relay interrupted/)
    expect(calls).toEqual(['pull_start', 'pull_chunk', 'release'])

    // 2. click/fill fail closed when target inspection throws, and fillSecret rejects CAPTCHA before reading secrets.
    const page = new FakePage()
    const context = new FakeContext(page)
    const readSecret = vi.fn(async () => 'NeverShouldBeFetched')
    const session = new BrowserSession({
      syncEnabled: false,
      loadChromium: async () => ({
        async launchPersistentContext() {
          return context
        },
      }),
      readSecret,
    })
    const handler = createHandler(session)
    await handler.dispatch({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/login' } },
    })

    // fillSecret against a CAPTCHA element must refuse BEFORE calling readSecret.
    const captchaSecret = await handler.dispatch({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: {
        name: 'browser_fill_secret',
        arguments: { selector: '.cf-turnstile input[name="captcha"]', accountId: 'acc-1', reference: 'op://Work/Portal/pw' },
      },
    })
    expect(captchaSecret.result.isError).toBe(true)
    expect(readSecret).not.toHaveBeenCalled()

    // Failing target inspection must fail closed (never proceed to fill or click).
    page._failEvaluate = true
    const failedFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 3,
      method: 'tools/call',
      params: { name: 'browser_fill', arguments: { selector: 'input[type="password"]', value: 'plain', timeoutMs: 25000 } },
    })
    expect(failedFill.result.isError).toBe(true)
    expect(page.filledValues).toEqual([])

    const failedClick = await handler.dispatch({
      jsonrpc: '2.0',
      id: 4,
      method: 'tools/call',
      params: { name: 'browser_click', arguments: { selector: '#captcha-btn', timeoutMs: 25000 } },
    })
    expect(failedClick.result.isError).toBe(true)
    expect(page.clickedSelectors).toEqual([])
    await session.close()
  })

  it('redacts 3-char PINs and page-error URLs, enforces mid-session revocation and CAPTCHA press stop, and produces deterministic native archives', async () => {
    // 1. SecretRedactor redacts 3-character PINs/CVVs as well as longer secrets.
    const redactor = new SecretRedactor()
    redactor.remember('739')
    expect(redactor.redactString('PIN=739 confirmed')).toBe('PIN=[REDACTED] confirmed')

    // 2. Malformed pullProfile response missing leaseId is rejected explicitly.
    await expect(pullProfile({
      origin: 'http://127.0.0.1:5202',
      token: 'run-tok',
      fetchImpl: async () => ({
        ok: true,
        async json() {
          return { totalBytes: 0 }
        },
      }),
    })).rejects.toThrow(/missing leaseId/)

    // 3. Mid-session heartbeat revocation closes Chromium immediately, wipes tempBase, and blocks further ops;
    //    CAPTCHA page blocks browser_press BEFORE keyboard input; page-error URLs are redacted.
    const page = new FakePage()
    const keysPressed = []
    page.keyboard = {
      async press(key) {
        keysPressed.push(key)
      },
    }
    const context = new FakeContext(page)
    let revoked = false
    let launchedDir = null

    const session = new BrowserSession({
      syncEnabled: true,
      loadChromium: async () => ({
        async launchPersistentContext(userDataDir) {
          launchedDir = userDataDir
          return context
        },
      }),
      profileOps: {
        async pullProfile() {
          return { leaseId: 'lease-hb', revision: null, archive: null }
        },
        async heartbeatProfileLease() {
          if (revoked)
            throw new Error('Browser access revoked')
          return { ok: true }
        },
        async pushProfile() {
          return { revision: 'rev-1' }
        },
        async releaseProfileLease() {},
      },
      readSecret: async () => '739',
    })
    const handler = createHandler(session)

    await handler.dispatch({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/pin?k=739' } },
    })
    await handler.dispatch({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: { name: 'browser_fill_secret', arguments: { selector: 'input[type="password"]', accountId: 'acc', reference: 'op://v/i/pin' } },
    })
    page.emit('pageerror', new Error('boom'))
    const errs = await handler.dispatch({
      jsonrpc: '2.0',
      id: 3,
      method: 'tools/call',
      params: { name: 'browser_page_errors', arguments: {} },
    })
    expect(errs.result.structuredContent.errors[0].url).not.toContain('739')
    expect(errs.result.structuredContent.errors[0].url).toContain('[REDACTED]')

    // On a CAPTCHA page, browser_press must stop BEFORE pressing any key.
    await handler.dispatch({
      jsonrpc: '2.0',
      id: 4,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/captcha' } },
    })
    const blockedPress = await handler.dispatch({
      jsonrpc: '2.0',
      id: 5,
      method: 'tools/call',
      params: { name: 'browser_press', arguments: { key: 'Enter' } },
    })
    expect(blockedPress.result.isError).toBe(true)
    expect(keysPressed).toEqual([])

    // Revoking mid-session must fail the next call, close context, and wipe temp dir immediately.
    revoked = true
    const afterRevoke = await handler.dispatch({
      jsonrpc: '2.0',
      id: 6,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/next' } },
    })
    expect(afterRevoke.result.isError).toBe(true)
    expect(context.closed).toBe(true)
    await expect(stat(launchedDir)).rejects.toThrow()

    // 4. Deterministic native browser ZIP: two builds from identical inputs produce the exact same SHA-256.
    const { createNativeBrowserArchive } = await import('../../deploy/nodes/bundle-native-browser.mjs')
    const tmp = await mkdtemp(path.join(os.tmpdir(), 'cairn-det-zip-'))
    try {
      const src = path.join(tmp, 'src')
      await mkdir(path.join(src, 'lib'), { recursive: true })
      await mkdir(path.join(src, 'browsers', 'chromium-1200'), { recursive: true })
      await writeFile(path.join(src, 'mcp-server.mjs'), 'console.log("ok")\n')
      await writeFile(path.join(src, 'lib', 'a.mjs'), 'export const a = 1\n')
      await writeFile(path.join(src, 'browsers', 'chromium-1200', 'chrome'), 'bin\n')
      const out1 = path.join(tmp, 'b1')
      const out2 = path.join(tmp, 'b2')
      await createNativeBrowserArchive(src, out1, '1.66.1')
      await new Promise(resolve => setTimeout(resolve, 1100))
      await createNativeBrowserArchive(src, out2, '1.66.1')
      const b1 = await readFile(`${out1}.zip`)
      const b2 = await readFile(`${out2}.zip`)
      expect(b1.equals(b2)).toBe(true)
    }
    finally {
      await rm(tmp, { recursive: true, force: true })
    }
  })

  it('enforces authority on network/page-errors/saveSession, redacts split OTPs, requires tmpfs, and fails closed on CAPTCHA inspection', async () => {
    const { BrowserSession, resolveVolatileProfileRoot } = await import('../../deploy/browser/lib/session.mjs')
    const { inspectPageCaptcha } = await import('../../deploy/browser/lib/captcha.mjs')

    // 1. resolveVolatileProfileRoot refuses disk-backed Linux storage and accepts tmpfs.
    await expect(
      resolveVolatileProfileRoot({
        platform: 'linux',
        access: async () => {},
        statfs: async () => ({ type: 0x58465342 }), // XFS (disk-backed)
      }),
    ).rejects.toThrow(/memory-backed/i)

    const tmpfsRoot = await resolveVolatileProfileRoot({
      platform: 'linux',
      access: async () => {},
      statfs: async p => ({ type: p === '/dev/shm' ? 0x01021994 : 0x58465342 }),
    })
    expect(tmpfsRoot).toBe('/dev/shm')

    // 2. Revoked session cannot read network/page-errors and saveSession never relaunches or navigates.
    let revoked = false
    let launchCount = 0
    const navigations = []
    let launchedDir = null

    function makePage(url) {
      return {
        url: () => url,
        title: async () => 'Account',
        isClosed: () => false,
        frames: () => [{ url: () => url }],
        on: () => {},
        goto: async (u) => {
          navigations.push(u)
          url = u
          return { status: () => 200 }
        },
        evaluate: async () => ({ selectors: [], text: '' }),
        keyboard: { press: async () => {} },
      }
    }

    const session = new BrowserSession({
      syncEnabled: true,
      loadChromium: async () => ({
        launchPersistentContext: async (dir) => {
          launchCount += 1
          launchedDir = dir
          const page = makePage('about:blank')
          return {
            setDefaultTimeout: () => {},
            addInitScript: async () => {},
            on: () => {},
            pages: () => [page],
            newPage: async () => page,
            close: async () => {},
          }
        },
      }),
      profileOps: {
        pullProfile: async () => ({ leaseId: 'lease-r6', revision: null, archive: null }),
        heartbeatProfileLease: async () => {
          if (revoked)
            throw new Error('Browser access revoked (HTTP 403)')
          return { ok: true }
        },
        pushProfile: async () => {
          if (revoked)
            throw new Error('Browser access revoked (HTTP 403)')
          return { revision: 'rev-1' }
        },
        releaseProfileLease: async () => {},
      },
    })

    await session.navigate({ url: 'https://portal.example.test/account' })
    expect(launchCount).toBe(1)
    revoked = true
    await expect(session.getNetwork()).rejects.toThrow(/revoked/i)
    await expect(stat(launchedDir)).rejects.toThrow()

    // Separate session where heartbeat passes initially, then pushProfile is denied during saveSession:
    // Chromium must NOT relaunch and must NOT revisit the authenticated URL.
    let denyPush = false
    let saveLaunchCount = 0
    const saveNavs = []
    let saveDir = null
    const saveSession = new BrowserSession({
      syncEnabled: true,
      loadChromium: async () => ({
        launchPersistentContext: async (dir) => {
          saveLaunchCount += 1
          saveDir = dir
          const page = {
            url: () => 'https://portal.example.test/secret-dashboard',
            title: async () => 'Dashboard',
            isClosed: () => false,
            frames: () => [{ url: () => 'https://portal.example.test/secret-dashboard' }],
            on: () => {},
            goto: async (u) => {
              saveNavs.push(u)
              return { status: () => 200 }
            },
            evaluate: async () => ({ selectors: [], text: '' }),
          }
          return {
            setDefaultTimeout: () => {},
            addInitScript: async () => {},
            on: () => {},
            pages: () => [page],
            newPage: async () => page,
            close: async () => {},
          }
        },
      }),
      profileOps: {
        pullProfile: async () => ({ leaseId: 'lease-save', revision: null, archive: null }),
        heartbeatProfileLease: async () => ({ ok: true }),
        pushProfile: async () => {
          if (denyPush)
            throw new Error('Browser lease lost (HTTP 409)')
          return { revision: 'rev-save' }
        },
        releaseProfileLease: async () => {},
      },
    })
    await saveSession.navigate({ url: 'https://portal.example.test/secret-dashboard' })
    expect(saveLaunchCount).toBe(1)
    expect(saveNavs.length).toBe(1)
    denyPush = true
    await expect(saveSession.saveSession()).rejects.toThrow(/lease lost/i)
    expect(saveLaunchCount).toBe(1)
    expect(saveNavs.length).toBe(1)
    await expect(stat(saveDir)).rejects.toThrow()

    // 3. CAPTCHA inspection fails closed on DOM inspection error and scans past 4,000 chars.
    const brokenPage = {
      url: () => 'https://portal.example.test/login',
      title: async () => 'Login',
      frames: () => [{ url: () => 'https://portal.example.test/login' }],
      evaluate: async () => {
        throw new Error('Execution context destroyed')
      },
    }
    await expect(inspectPageCaptcha(brokenPage, { failClosed: true })).rejects.toThrow(/refusing to interact/i)

    const longPrefixPage = {
      url: () => 'https://portal.example.test/login',
      title: async () => 'Login',
      frames: () => [{ url: () => 'https://portal.example.test/login' }],
      evaluate: async () => ({
        selectors: [],
        text: `${'a'.repeat(5000)} Please verify you are human to continue`,
      }),
    }
    const detectedLong = await inspectPageCaptcha(longPrefixPage, { failClosed: true })
    expect(detectedLong?.humanVerificationRequired).toBe(true)

    // 4. browser_fill refuses autocomplete="one-time-code" / sensitive inputs.
    const otpSession = new BrowserSession({
      syncEnabled: false,
      loadChromium: async () => ({
        launchPersistentContext: async () => {
          const page = {
            url: () => 'https://portal.example.test/2fa',
            title: async () => '2FA',
            isClosed: () => false,
            frames: () => [{ url: () => 'https://portal.example.test/2fa' }],
            on: () => {},
            evaluate: async () => ({ selectors: [], text: '' }),
            locator: () => ({
              first: () => ({
                evaluate: async () => ({ isPassword: false, isSensitive: true, isCaptcha: false }),
                fill: async () => {
                  throw new Error('must not reach fill() on OTP field')
                },
              }),
            }),
          }
          return {
            setDefaultTimeout: () => {},
            addInitScript: async () => {},
            on: () => {},
            pages: () => [page],
            newPage: async () => page,
            close: async () => {},
          }
        },
      }),
    })
    await expect(
      otpSession.fill({ selector: 'input[autocomplete="one-time-code"]', value: '123456' }),
    ).rejects.toThrow(/browser_fill_secret/i)
    await otpSession.close()
  })

  it('catches common human-verification wording + child frames, refuses unmasked screenshots, blocks keyboard text in sensitive fields, and clears diagnostics on close', async () => {
    const { BrowserSession } = await import('../../deploy/browser/lib/session.mjs')
    const { detectCaptchaFromMetadata, inspectPageCaptcha } = await import('../../deploy/browser/lib/captcha.mjs')

    // 1. Common human-verification phrases must all trigger detection.
    for (const phrase of [
      'Verify that you are human',
      'Verify you are a human',
      'I am not a robot',
      'Confirm that you are a human',
    ]) {
      const detected = detectCaptchaFromMetadata({ url: 'https://portal.example.test', text: phrase })
      expect(detected.required, `expected CAPTCHA detection for "${phrase}"`).toBe(true)
    }

    // 2. Child frame verification text is inspected and detected.
    const childFrame = {
      url: () => 'https://challenge.example.test/frame',
      isDetached: () => false,
      evaluate: async () => ({ selectors: [], text: 'Please verify that you are human to proceed.' }),
    }
    const pageWithChildChallenge = {
      url: () => 'https://portal.example.test/login',
      title: async () => 'Login',
      mainFrame: () => null,
      frames: () => [{ url: () => 'https://portal.example.test/login' }, childFrame],
      evaluate: async () => ({ selectors: [], text: 'Sign in' }),
    }
    const childHit = await inspectPageCaptcha(pageWithChildChallenge, { failClosed: true })
    expect(childHit?.humanVerificationRequired).toBe(true)

    // 3. Screenshot fails closed when masking throws (never calls page.screenshot).
    let screenshotCalled = false
    const failingMaskSession = new BrowserSession({
      syncEnabled: false,
      loadChromium: async () => ({
        launchPersistentContext: async () => {
          const page = {
            url: () => 'https://portal.example.test/account',
            title: async () => 'Account',
            isClosed: () => false,
            frames: () => [{ url: () => 'https://portal.example.test/account' }],
            on: () => {},
            evaluate: async () => {
              throw new Error('Frame navigated during masking')
            },
            screenshot: async () => {
              screenshotCalled = true
            },
          }
          return {
            setDefaultTimeout: () => {},
            addInitScript: async () => {},
            on: () => {},
            pages: () => [page],
            newPage: async () => page,
            close: async () => {},
          }
        },
      }),
    })
    await expect(failingMaskSession.screenshot()).rejects.toThrow(/Frame navigated/i)
    expect(screenshotCalled).toBe(false)
    await failingMaskSession.close()

    // 4. browser_press refuses printable key on focused sensitive input, permits Enter,
    // and close() clears captured network/page-error diagnostics.
    const pressedKeys = []
    const pressSession = new BrowserSession({
      syncEnabled: false,
      loadChromium: async () => ({
        launchPersistentContext: async () => {
          const page = {
            url: () => 'https://portal.example.test/login',
            title: async () => 'Login',
            isClosed: () => false,
            frames: () => [{ url: () => 'https://portal.example.test/login' }],
            on: () => {},
            evaluate: async (fn) => {
              const src = String(fn)
              if (src.includes('document.activeElement'))
                return true
              return { selectors: [], text: '' }
            },
            keyboard: {
              press: async (k) => {
                pressedKeys.push(k)
              },
            },
          }
          return {
            setDefaultTimeout: () => {},
            addInitScript: async () => {},
            on: () => {},
            pages: () => [page],
            newPage: async () => page,
            close: async () => {},
          }
        },
      }),
    })
    await pressSession.ensureOpen()
    pressSession.network.push({ method: 'GET', url: 'https://portal.example.test/api', status: 200 })
    pressSession.pageErrors.push({ timestamp: Date.now(), url: 'https://portal.example.test', message: 'boom' })
    await expect(pressSession.press({ key: 'a' })).rejects.toThrow(/browser_fill_secret/i)
    expect(pressedKeys).toEqual([])
    const enterRes = await pressSession.press({ key: 'Enter' })
    expect(enterRes.ok).toBe(true)
    expect(pressedKeys).toEqual(['Enter'])

    await pressSession.close()
    const netAfterClose = await pressSession.getNetwork()
    const errAfterClose = await pressSession.getPageErrors()
    expect(netAfterClose.entries).toEqual([])
    expect(errAfterClose.errors).toEqual([])
  })
})
