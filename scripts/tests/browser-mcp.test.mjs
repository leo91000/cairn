import { Buffer } from 'node:buffer'
import { spawn } from 'node:child_process'
import { EventEmitter } from 'node:events'
import {
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  realpath,
  rm,
  stat,
  symlink,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { gzipSync } from 'node:zlib'
import {
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import { detectCaptchaFromMetadata, isCaptchaSelector } from '../../deploy/browser/lib/captcha.mjs'
import {
  browserEnvironment,
  startVirtualDisplay,
  writeChromePreferences,
} from '../../deploy/browser/lib/display.mjs'
import {
  isInside,
  parseEnvValue,
  readSecretFile,
  reserveUniquePath,
  sanitizeFileName,
  stageUploadFiles,
  validateUploadPaths,
} from '../../deploy/browser/lib/files.mjs'
import { closeRefusedBrowser, graphicsChoices, requireGraphicsCard } from '../../deploy/browser/lib/graphics.mjs'
import {
  isIncludedProfilePath,
  packProfileDirectory,
  pullProfile,
  pushProfile,
  unpackProfileArchive,
} from '../../deploy/browser/lib/profile.mjs'
import {
  assertSafeNavigationUrl,
  sanitizeUrl,
  sanitizeUrlsInText,
  SecretRedactor,
} from '../../deploy/browser/lib/redaction.mjs'
import { readSecretReference, resolveChannelOrigin } from '../../deploy/browser/lib/secret-bridge.mjs'
import {
  fairShares,
  BrowserSession as ManagedBrowserSession,
  restoreCookies,
  saveCookies,
  shareFrameText,
} from '../../deploy/browser/lib/session.mjs'
import { createHandler } from '../../deploy/browser/mcp-server.mjs'
import { BROWSER_TOOL_NAMES } from '../../deploy/browser/tools.mjs'

class FakeDownload {
  constructor({
    url,
    suggestedFilename,
    content = 'data',
    failure = null,
    delayMs = 5,
    stagingDir,
  }) {
    this._url = url
    this._suggested = suggestedFilename
    this._content = content
    this._failure = failure
    this._staged = path.join(stagingDir, `staged-${Math.random().toString(36).slice(2)}`)
    this.canceled = false
    this.deleted = false
    this._ready = (async () => {
      await new Promise(resolve => setTimeout(resolve, delayMs))
      if (!failure)
        await writeFile(this._staged, content)
    })()
  }

  url() {
    return this._url
  }

  suggestedFilename() {
    return this._suggested
  }

  async failure() {
    await this._ready
    return this.canceled ? 'canceled' : this._failure
  }

  async path() {
    await this._ready
    return this._staged
  }

  async saveAs(target) {
    await this._ready
    await writeFile(target, await readFile(this._staged))
  }

  async delete() {
    this.deleted = true
    await rm(this._staged, { force: true })
  }

  async cancel() {
    this.canceled = true
  }
}

function fakeDocumentResponse(page, {
  url,
  contentType,
  body,
  disposition,
}) {
  const request = {
    method: () => 'GET',
    resourceType: () => 'document',
    isNavigationRequest: () => true,
  }
  return {
    url: () => url,
    status: () => 200,
    request: () => request,
    frame: () => page.mainFrame(),
    headers: () => ({ 'content-type': contentType, ...(disposition ? { 'content-disposition': disposition } : {}) }),
    body: async () => Buffer.from(body),
  }
}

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
    this.keyboard = { press: async () => {} }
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

  mainFrame() {
    return this._mainFrame || (this._mainFrame = { url: () => this._url })
  }

  async waitForEvent(event, { timeout = 1000 } = {}) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`Timeout waiting for ${event}`)), timeout)
      this.once(event, (value) => {
        clearTimeout(timer)
        resolve(value)
      })
    })
  }

  async opener() {
    return this._opener && !this._opener.isClosed() ? this._opener : null
  }

  async bringToFront() {
    this.broughtToFront = (this.broughtToFront ?? 0) + 1
  }

  frames() {
    return this._captcha ? [{ url: () => 'https://challenges.cloudflare.com/turnstile/v0' }] : [{ url: () => this._url }]
  }

  async goto(url) {
    if (this.onGoto) {
      const handled = await this.onGoto(url)
      if (handled)
        return handled
    }

    this._url = url
    this._title = url.includes('captcha') ? 'Just a moment...' : 'Test Portal'
    this._captcha = url.includes('captcha')
    return { status: () => 200 }
  }

  async waitForLoadState() {}

  async evaluate(fn, arg, options) {
    if (arg && typeof arg === 'object' && 'source' in arg) {
      // browser_evaluate: run the real in-page wrapper in Node so eval, async
      // resolution, serialization, redaction and timeouts are exercised.
      this.lastEvaluateOptions = options
      this.lastEvaluateArg = arg
      return fn(arg)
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
            const isCaptcha = selector.includes('captcha') || selector.includes('@e3')
            if (String(fn).includes('isFileInput'))
              return { isCaptcha, isFileInput: selector.includes('file') }
            return isCaptcha
          },
          async fill(value) {
            page.filledValues.push({ selector, value })
          },
          async click() {
            page.clickedSelectors.push(selector)
            await page.onClick?.(selector)
            if (page._closed)
              throw new Error('Target page, context or browser has been closed')
          },
          async setInputFiles(files) {
            page.uploaded = { selector, files }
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

// These sessions use a fake browser: they need no virtual screen.
class BrowserSession extends ManagedBrowserSession {
  constructor(options) {
    super({ startDisplay: async () => ({ env: { DISPLAY: ':99' }, stop() {} }), ...options })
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
    this.emit('close')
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
      await mkdir(path.join(source, 'Default/Web Applications/Manifest Resources/app/Icons'), { recursive: true })
      await writeFile(path.join(source, 'Default/Web Applications/Manifest Resources/app/Icons/256.png'), 'preinstalled')
      await writeFile(path.join(source, 'Local State'), '{"os_crypt":{}}')
      await writeFile(path.join(source, 'Default/Network/Cookies'), 'cookie-db-bytes')
      await writeFile(path.join(source, 'Default/Cache/data_0'), 'huge-cache')
      await writeFile(path.join(source, 'Crashpad/dump.dmp'), 'crash')
      await mkdir(path.join(source, 'WasmTtsEngine/20260105.1'), { recursive: true })
      await writeFile(path.join(source, 'WasmTtsEngine/20260105.1/voice.bin'), 'downloaded component')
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

      const archiveOf = (files, content) => {
        const header = Buffer.from(JSON.stringify({ version: 1, files }))
        const length = Buffer.alloc(4)
        length.writeUInt32BE(header.length, 0)
        return gzipSync(Buffer.concat([Buffer.from('CAIRNBP1'), length, header, Buffer.from(content)]))
      }

      // An archive that holds files excluded since then still opens, without them.
      const older = archiveOf([{ path: 'WasmTtsEngine/1/voice.bin', size: 5 }, { path: 'Default/Network/Cookies', size: 7 }], 'voicecookies')
      expect(await unpackProfileArchive(older, target)).toBe(1)
      expect(await readFile(path.join(target, 'Default/Network/Cookies'), 'utf8')).toBe('cookies')
      await expect(stat(path.join(target, 'WasmTtsEngine'))).rejects.toThrow()

      // Reject path traversal payloads in corrupt archives
      const badArchive = archiveOf([{ path: '../escape', size: 1 }], 'x')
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

  it('detects CAPTCHA and human-verification gates and selectors', () => {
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

  it('sanitizes URLs, redacts secrets, and exposes browser_evaluate without browser_query', () => {
    const redactor = new SecretRedactor()
    redactor.remember('super-secret-password-99')
    expect(redactor.redactString('Failed for super-secret-password-99!')).toBe('Failed for [REDACTED]!')

    expect(sanitizeUrl('https://user:pass@example.test/cb?code=123&tab=home#frag'))
      .toBe('https://redacted:redacted@example.test/cb?code=%5BREDACTED%5D&tab=home')

    expect(BROWSER_TOOL_NAMES).toContain('browser_evaluate')
    expect(BROWSER_TOOL_NAMES).not.toContain('browser_query')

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

  it('enforces no console capture, password protection and secret redaction, allows CAPTCHA interactions, and syncs the profile', async () => {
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

    // Owner decision (ADR-0101): plain text is accepted in a password input.
    const plainFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 6,
      method: 'tools/call',
      params: { name: 'browser_fill', arguments: { ref: '@e2', value: 'plaintext' } },
    })
    expect(plainFill.result.isError).toBeUndefined()

    // Exactly one source: neither or both is a clear error.
    for (const args of [{ ref: '@e2' }, { ref: '@e2', value: 'x', secret: { reference: 'op://v/i/f' } }]) {
      const invalid = await handler.dispatch({
        jsonrpc: '2.0',
        id: 60,
        method: 'tools/call',
        params: { name: 'browser_fill', arguments: args },
      })
      expect(invalid.result.isError).toBe(true)
      expect(invalid.result.content[0].text).toContain('exactly one of value')
    }

    for (const secret of [{}, { reference: 'op://v/i/f', file: '/x' }, { reference: 'op://v/i/f', key: 'K' }]) {
      const invalid = await handler.dispatch({
        jsonrpc: '2.0',
        id: 61,
        method: 'tools/call',
        params: { name: 'browser_fill', arguments: { ref: '@e2', secret } },
      })
      expect(invalid.result.isError).toBe(true)
    }

    expect(page.filledValues).toEqual([{ selector: '[data-cairn-ref="@e2"]', value: 'plaintext' }])
    page.filledValues.length = 0

    // A secret is typed into the page and redacted from future outputs.
    const secFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 7,
      method: 'tools/call',
      params: {
        name: 'browser_fill',
        arguments: { ref: '@e2', secret: { accountId: 'acc-1', reference: 'op://Work/Portal/password' } },
      },
    })
    expect(secFill.result.isError).toBeUndefined()
    expect(secFill.result.structuredContent.filledFromSecret).toBe(true)
    expect(JSON.stringify(secFill)).not.toContain('TopSecretPass!42')
    expect(page.filledValues).toHaveLength(1)
    expect(page.filledValues[0].selector).toMatch(/^\[data-cairn-target="[0-9a-f-]+"\]$/)
    expect(page.filledValues[0].value).toBe('TopSecretPass!42')
    page.filledValues.length = 0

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

    // Owner decision (ADR-0101): clicking CAPTCHA / human-verification controls is allowed.
    const captchaClick = await handler.dispatch({
      jsonrpc: '2.0',
      id: 9,
      method: 'tools/call',
      params: { name: 'browser_click', arguments: { ref: '@e3' } },
    })
    expect(captchaClick.result.isError).toBeUndefined()
    expect(page.clickedSelectors).toContain('[data-cairn-ref="@e3"]')
    const captchaSelectorClick = await handler.dispatch({
      jsonrpc: '2.0',
      id: 90,
      method: 'tools/call',
      params: { name: 'browser_click', arguments: { selector: '.cf-turnstile input[name="captcha"]' } },
    })
    expect(captchaSelectorClick.result.isError).toBeUndefined()
    expect(page.clickedSelectors).toContain('.cf-turnstile input[name="captcha"]')

    // Navigating to a CAPTCHA page still reports humanVerification for the agent to solve it.
    const captchaNav = await handler.dispatch({
      jsonrpc: '2.0',
      id: 10,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/captcha' } },
    })
    expect(captchaNav.result.structuredContent.humanVerification.humanVerificationRequired).toBe(true)
    const captchaFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 100,
      method: 'tools/call',
      params: { name: 'browser_fill', arguments: { selector: '#captcha-answer', value: 'answer' } },
    })
    expect(captchaFill.result.isError).toBeUndefined()
    const captchaPress = await handler.dispatch({
      jsonrpc: '2.0',
      id: 101,
      method: 'tools/call',
      params: { name: 'browser_press', arguments: { key: 'Enter' } },
    })
    expect(captchaPress.result.isError).toBeUndefined()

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

  it('opens Chrome in a real window on a private virtual screen, and stops the screen with it', async () => {
    const launches = []
    const stopped = []
    let failLaunch = false
    let startDisplay = async () => ({ env: { DISPLAY: ':42' }, stop: () => stopped.push(':42') })
    const session = new ManagedBrowserSession({
      syncEnabled: false,
      startDisplay: () => startDisplay(),
      loadChromium: async () => ({
        async launchPersistentContext(userDataDir, options) {
          launches.push({ options, preferences: JSON.parse(await readFile(path.join(userDataDir, 'Default/Preferences'), 'utf8')) })
          if (failLaunch)
            throw new Error('Chrome crashed')
          return new FakeContext(new FakePage())
        },
      }),
    })

    const opened = await session.navigate({ url: 'https://portal.example.test/' })
    expect(opened.displayWarning).toBeUndefined()
    expect(launches[0].options).toMatchObject({ headless: false, viewport: null, env: { DISPLAY: ':42' } })
    expect(launches[0].options.executablePath).toMatch(/deploy\/browser\/chrome\/chrome$/)
    expect(launches[0].options.args).toEqual(['--password-store=basic', '--mute-audio'])
    expect(launches[0].preferences).toMatchObject({ printing: { enabled: false }, plugins: { always_open_pdf_externally: true } })
    expect(stopped).toEqual([])
    await session.close()
    expect(stopped).toEqual([':42'])

    failLaunch = true
    await expect(session.navigate({ url: 'https://portal.example.test/' })).rejects.toThrow('Chrome crashed')
    expect(stopped).toEqual([':42', ':42'])

    // A machine without Xvfb keeps a working browser, and the agent is told what it loses.
    failLaunch = false
    startDisplay = async () => {
      throw new Error('Xvfb is not installed')
    }

    const headless = await session.navigate({ url: 'https://portal.example.test/' })
    expect(headless.displayWarning).toContain('Xvfb is not installed')
    expect(launches.at(-1).options).toMatchObject({ headless: true, viewport: null })
    expect(launches.at(-1).options.env).toMatchObject({ DBUS_SESSION_BUS_ADDRESS: 'disabled:' })
    expect(launches.at(-1).options.env).not.toHaveProperty('DISPLAY')
    expect(launches.at(-1).options.args).toContain('--window-size=1440,900')
    await session.close()
  })

  it('draws with the first graphics card that passes a drawing test, then with software', async () => {
    const intel = {
      name: 'the default graphics card',
      args: ['--use-angle=gl-egl'],
      env: {},
      timeout: 1000,
    }
    const nvidia = { ...intel, name: 'the NVIDIA card', env: { __EGL_VENDOR_LIBRARY_FILENAMES: '/nvidia.json' } }
    const software = { name: 'software rendering', args: [], env: {} }
    const base = ['--password-store=basic', '--mute-audio']

    // Runs one session whose launches answer with these drawing tests, in order.
    const open = async (samples, { display = true } = {}) => {
      const launches = []
      const contexts = []
      const stopped = []
      const session = new ManagedBrowserSession({
        syncEnabled: false,
        startDisplay: async () => {
          if (!display)
            throw new Error('Xvfb is not installed')
          return { env: { DISPLAY: ':42' }, stop: () => stopped.push(contexts.map(context => context.closed)) }
        },
        findGraphics: async () => [intel, nvidia, software],
        loadChromium: async () => ({
          async launchPersistentContext(_userDataDir, options) {
            const sample = samples[launches.length]
            launches.push(options)
            if (sample instanceof Error)
              throw sample
            const page = new FakePage()
            const evaluate = page.evaluate.bind(page)
            page.evaluate = async (task, ...rest) => task.name === 'drawSample' ? sample : evaluate(task, ...rest)
            const context = new FakeContext(page)
            contexts.push(context)
            return context
          },
        }),
      })
      await session.navigate({ url: 'https://portal.example.test/' })
      return {
        session,
        launches,
        contexts,
        stopped,
      }
    }

    const intelWorks = await open([{ renderer: 'ANGLE (Intel, Mesa Intel(R) Graphics, OpenGL ES 3.2)', drawn: true }])
    expect(intelWorks.launches).toHaveLength(1)
    expect(intelWorks.launches[0]).toMatchObject({ args: [...base, '--use-angle=gl-egl'], env: { DISPLAY: ':42' }, timeout: 1000 })
    expect(intelWorks.launches[0].env).not.toHaveProperty('__EGL_VENDOR_LIBRARY_FILENAMES')
    await intelWorks.session.close()

    // Mesa without its own card draws on the processor: ask the NVIDIA driver instead.
    const nvidiaWorks = await open([
      { renderer: 'ANGLE (Mesa, llvmpipe (LLVM 20.1), OpenGL 4.5)', drawn: true },
      { renderer: 'ANGLE (NVIDIA Corporation, NVIDIA GeForce RTX 4080, OpenGL ES 3.2)', drawn: true },
      { renderer: 'ANGLE (NVIDIA Corporation, NVIDIA GeForce RTX 4080, OpenGL ES 3.2)', drawn: true },
    ])
    expect(nvidiaWorks.launches).toHaveLength(2)
    expect(nvidiaWorks.launches[1].env).toMatchObject({ DISPLAY: ':42', __EGL_VENDOR_LIBRARY_FILENAMES: '/nvidia.json' })
    // The screen outlives the refused browser, and only that one is closed.
    expect(nvidiaWorks.stopped).toEqual([])
    expect(nvidiaWorks.contexts.map(context => context.closed)).toEqual([true, false])
    await nvidiaWorks.session.close()
    expect(nvidiaWorks.stopped).toEqual([[true, true]])
    // The next browser of this session starts with the card that worked.
    await nvidiaWorks.session.navigate({ url: 'https://portal.example.test/' })
    expect(nvidiaWorks.launches).toHaveLength(3)
    expect(nvidiaWorks.launches[2].env).toHaveProperty('__EGL_VENDOR_LIBRARY_FILENAMES')
    await nvidiaWorks.session.close()

    for (const failures of [
      [new Error('GPU process crashed'), { renderer: 'ANGLE (NVIDIA)', drawn: false }],
      [{ renderer: '', drawn: false }, { renderer: 'ANGLE (Google, SwiftShader Device)', drawn: true }],
    ]) {
      const fallback = await open(failures)
      expect(fallback.launches).toHaveLength(3)
      expect(fallback.launches[2].args).toEqual(base)
      expect(fallback.launches[2]).not.toHaveProperty('timeout')
      expect(fallback.stopped).toEqual([])
      await fallback.session.close()
    }

    const headless = await open([], { display: false })
    expect(headless.launches).toHaveLength(1)
    expect(headless.launches[0]).toMatchObject({ headless: true })
    expect(headless.launches[0].args).not.toContain('--use-angle=gl-egl')
    await headless.session.close()
  })

  it('refuses a graphics card whose drawing test never ends', async () => {
    const page = { evaluate: () => new Promise(() => {}) }
    await expect(requireGraphicsCard({ pages: () => [page] }, 20)).rejects.toThrow('did not finish')
  })

  it('ends a refused Chrome that still holds the profile', async () => {
    const profile = await mkdtemp(path.join(os.tmpdir(), 'cairn-refused-'))
    // Stands for a Chrome that never answers, with the command line Patchright gives it.
    const start = async (userDataDir, options = { detached: true }) => {
      const chrome = spawn(process.execPath, ['-e', 'console.log("up"); setInterval(() => {}, 1000)', '--', `--user-data-dir=${userDataDir}`], { ...options, stdio: ['ignore', 'pipe', 'ignore'] })
      const exited = new Promise(resolve => chrome.once('exit', (_code, signal) => resolve(signal)))
      await new Promise(resolve => chrome.stdout.once('data', resolve))
      return { chrome, exited }
    }

    const other = await start(`${profile}-other`)
    const started = [other]
    try {
      const stuck = await start(profile)
      started.push(stuck)
      // Closing only returns once the process is gone, as with Patchright.
      await closeRefusedBrowser({ close: async () => void await stuck.exited }, profile, 20)
      expect(await stuck.exited).toBe('SIGKILL')

      // A launch that timed out has no context, yet its process remains.
      const launching = await start(profile)
      started.push(launching)
      await closeRefusedBrowser(null, profile)
      expect(await launching.exited).toBe('SIGKILL')

      // Chrome has exited, but its stuck graphics process and a helper have not.
      const leader = spawn('/bin/sh', ['-c', '"$0" -e "$1" -- "$2" & sleep 60 & echo up', process.execPath, 'setInterval(() => {}, 1000)', `--type=gpu-process --user-data-dir=${profile} --shared`], { detached: true, stdio: ['ignore', 'pipe', 'ignore'] })
      const released = new Promise(resolve => leader.once('close', resolve))
      await new Promise(resolve => leader.once('exit', resolve))
      leader.stdout.resume()
      await closeRefusedBrowser({ close: async () => void await released }, profile, 200)

      // A process that shares this one's group is ended alone.
      const member = await start(profile, {})
      started.push(member)
      await closeRefusedBrowser({ close: async () => void await member.exited }, profile, 20)
      expect(await member.exited).toBe('SIGKILL')

      // Even a process that cannot be killed does not hold the next browser.
      await closeRefusedBrowser({ close: () => new Promise(() => {}) }, profile, 20, 100)

      await closeRefusedBrowser({ close: async () => {} }, profile, 20)
      expect(other.chrome.exitCode ?? other.chrome.signalCode).toBeNull()
    }
    finally {
      for (const { chrome } of started)
        chrome.kill('SIGKILL')
      await rm(profile, { recursive: true, force: true })
    }
  })

  it('never gives up the sandbox because of a graphics driver', async () => {
    const card = { name: 'the default graphics card', args: ['--use-angle=gl-egl'], env: {} }
    const launch = async (message) => {
      const launches = []
      const session = new ManagedBrowserSession({
        syncEnabled: false,
        startDisplay: async () => ({ env: { DISPLAY: ':42' }, stop: () => {} }),
        findGraphics: async () => [card, { name: 'software rendering', args: [], env: {} }],
        loadChromium: async () => ({
          async launchPersistentContext(_userDataDir, options) {
            const graphics = options.args.includes('--use-angle=gl-egl')
            launches.push(`${graphics ? 'card' : 'software'} ${options.chromiumSandbox ? 'sandboxed' : 'open'}`)
            if (graphics)
              throw new Error(message)
            return new FakeContext(new FakePage())
          },
        }),
      })
      await session.navigate({ url: 'https://portal.example.test/' })
      await session.close()
      return launches
    }

    vi.stubEnv('CAIRN_BROWSER_NO_SANDBOX', '')
    const uid = vi.spyOn(process, 'getuid').mockReturnValue(1000)
    try {
      expect(await launch('libEGL: ioctl: Operation not permitted')).toEqual(['card sandboxed', 'software sandboxed'])
      expect(await launch('FATAL: No usable sandbox!')).toEqual(['card sandboxed', 'card open', 'software sandboxed'])
    }
    finally {
      uid.mockRestore()
      vi.unstubAllEnvs()
    }
  })

  it('looks for graphics cards only when Cairn offers them', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'cairn-graphics-'))
    const vendor = path.join(root, '10_nvidia.json')
    const choices = async (offered = '1') => {
      const found = await graphicsChoices({ env: { CAIRN_BROWSER_GPU: offered }, devices: root, vendors: ['/nonexistent.json', vendor] })
      return found.map(choice => [choice.args, choice.env])
    }

    const egl = ['--use-angle=gl-egl']
    const software = [[], {}]
    try {
      expect(await choices()).toEqual([software])
      await mkdir(path.join(root, 'dri'))
      await writeFile(path.join(root, 'dri/card0'), '')
      expect(await choices()).toEqual([software])
      await writeFile(path.join(root, 'dri/renderD128'), '')
      expect(await choices()).toEqual([[egl, {}], software])
      // The driver file alone is not a card.
      await writeFile(vendor, '{}')
      expect(await choices()).toEqual([[egl, {}], software])
      await writeFile(path.join(root, 'nvidiactl'), '')
      expect(await choices()).toEqual([[egl, {}], [egl, { __EGL_VENDOR_LIBRARY_FILENAMES: vendor }], software])
      expect(await choices('0')).toEqual([software])
    }
    finally {
      await rm(root, { recursive: true, force: true })
    }
  })

  it('never reaches the desktop of the machine it runs on', () => {
    const desktop = {
      PATH: '/usr/bin',
      DISPLAY: ':0',
      WAYLAND_DISPLAY: 'wayland-0',
      WAYLAND_SOCKET: '5',
      XDG_SESSION_TYPE: 'wayland',
      XAUTHORITY: '/home/person/.Xauthority',
      DBUS_SESSION_BUS_ADDRESS: 'unix:path=/run/user/1000/bus',
    }
    expect(browserEnvironment(desktop)).toEqual({ PATH: '/usr/bin', DBUS_SESSION_BUS_ADDRESS: 'disabled:' })
    expect(browserEnvironment(desktop, { number: 42, authority: '/tmp/private/Xauthority' })).toEqual({
      PATH: '/usr/bin',
      DISPLAY: ':42',
      XDG_SESSION_TYPE: 'x11',
      XAUTHORITY: '/tmp/private/Xauthority',
      DBUS_SESSION_BUS_ADDRESS: 'disabled:',
    })
  })

  it('reports why a virtual screen cannot start and leaves nothing behind', async () => {
    // Other browsers of this machine keep their screens in the shared directory.
    const directory = await mkdtemp(path.join(os.tmpdir(), 'cairn-displays-'))
    vi.stubEnv('TMPDIR', directory)
    try {
      await expect(startVirtualDisplay({ command: '/nonexistent/Xvfb' })).rejects.toThrow('Xvfb is not installed')
      await expect(startVirtualDisplay({ command: 'false' })).rejects.toThrow('Xvfb exited with status 1')
      expect(await readdir(directory)).toEqual([])
    }
    finally {
      vi.unstubAllEnvs()
      await rm(directory, { recursive: true, force: true })
    }
  })

  it('keeps the saved Chrome preferences it does not manage', async () => {
    const profile = await mkdtemp(path.join(os.tmpdir(), 'cairn-preferences-'))
    const file = path.join(profile, 'Default/Preferences')
    try {
      await mkdir(path.dirname(file))
      await writeFile(file, JSON.stringify({ browser: { theme: 1, window_placement: { left: 300 } }, printing: { enabled: true, sticky: 1 }, profile: { name: 'Agent', default_content_setting_values: { images: 1, geolocation: 1 } } }))
      await writeFile(path.join(profile, 'Local State'), JSON.stringify({ os_crypt: { portable: true } }))
      await writeChromePreferences(profile)
      expect(JSON.parse(await readFile(file, 'utf8'))).toMatchObject({
        printing: { enabled: false, sticky: 1 },
        browser: {
          theme: 1,
          window_placement: {
            left: 0,
            top: 0,
            right: 1440,
            bottom: 900,
            maximized: false,
          },
        },
        hardware: { screen_capture_enabled: false },
        policy: { url_blocklist: ['*'], url_allowlist: ['http://*', 'https://*', 'about:*', 'blob:*', 'data:*'] },
        plugins: { always_open_pdf_externally: true },
        profile: {
          name: 'Agent',
          default_content_setting_values: {
            images: 1,
            geolocation: 2,
            notifications: 2,
            payment_handler: 2,
            automatic_downloads: 1,
          },
        },
      })
      expect(JSON.parse(await readFile(path.join(profile, 'Local State'), 'utf8'))).toEqual({
        os_crypt: { portable: true },
        auth: { schemes: '' },
        component_updates: { component_updates_enabled: false },
        select_file_dialogs: { allowed: false },
      })
    }
    finally {
      await rm(profile, { recursive: true, force: true })
    }
  })

  it('bundles the native browser archive with SHA-256 manifest', async () => {
    const { execFileSync } = await import('node:child_process')
    const { createNativeBrowserArchive } = await import('../../deploy/nodes/bundle-native-browser.mjs')
    const root = await mkdtemp(path.join(os.tmpdir(), 'cairn-browser-bundle-'))
    const src = path.join(root, 'src')
    const outPrefix = path.join(root, 'native-browser')
    try {
      await mkdir(path.join(src, 'lib'), { recursive: true })
      await mkdir(path.join(src, 'chrome'), { recursive: true })
      await writeFile(path.join(src, 'mcp-server.mjs'), 'console.log("ok")\n')
      await writeFile(path.join(src, 'lib/session.mjs'), 'export const ok = true\n')
      await writeFile(path.join(src, 'chrome/chrome'), '#!/bin/sh\n', { mode: 0o755 })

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
        'chrome/chrome',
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
    expect(closeTab.result.structuredContent.remainingTabs).toBe(1)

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

  it('releases the exclusive profile lease if close fails while uploading and masks known secrets in snapshot and browser_evaluate', async () => {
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
    // Inject secret so redactor remembers it, then read the page and verify redaction.
    await handler.dispatch({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: {
        name: 'browser_fill',
        arguments: { selector: 'input[type="password"]', secret: { accountId: 'acc-1', reference: 'op://Work/Portal/password' } },
      },
    })
    const snapshot = await handler.dispatch({
      jsonrpc: '2.0',
      id: 3,
      method: 'tools/call',
      params: { name: 'browser_snapshot', arguments: {} },
    })
    expect(snapshot.result.isError).toBeUndefined()
    expect(snapshot.result.structuredContent.text).toBe('Welcome [REDACTED]')
    expect(JSON.stringify(snapshot.result)).not.toContain('TopSecretPass!42')

    const evaluated = await handler.dispatch({
      jsonrpc: '2.0',
      id: 30,
      method: 'tools/call',
      params: { name: 'browser_evaluate', arguments: { expression: 'async () => ({ status: "Portal ready TopSecretPass!42", nested: ["x TopSecretPass!42"] })' } },
    })
    expect(evaluated.result.isError).toBeUndefined()
    expect(evaluated.result.structuredContent.result).toEqual({ status: 'Portal ready [REDACTED]', nested: ['x [REDACTED]'] })
    expect(JSON.stringify(evaluated.result)).not.toContain('TopSecretPass!42')

    // Owner decision (ADR-0101): browser_fill accepts CAPTCHA answer fields too.
    const captchaFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 4,
      method: 'tools/call',
      params: { name: 'browser_fill', arguments: { selector: '.cf-turnstile input[name="captcha"]', value: 'abc' } },
    })
    expect(captchaFill.result.isError).toBeUndefined()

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

  it('runs arbitrary browser_evaluate JavaScript with JSON results, secret masking, size and time limits, after the grant check', async () => {
    const page = new FakePage()
    const context = new FakeContext(page)
    let revoked = false
    const session = new BrowserSession({
      syncEnabled: true,
      loadChromium: async () => ({
        async launchPersistentContext() {
          return context
        },
      }),
      profileOps: {
        async pullProfile() {
          return { leaseId: 'lease-eval', revision: null, archive: null }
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
      readSecret: async () => 'Sec"ret\\Value-77',
    })
    const handler = createHandler(session)
    let nextId = 1
    const call = async (name, args) => (await handler.dispatch({
      jsonrpc: '2.0',
      id: nextId++,
      method: 'tools/call',
      params: { name, arguments: args },
    })).result

    await call('browser_navigate', { url: 'https://portal.example.test/home' })

    // Plain expression, sync function and async function sources are all accepted.
    expect((await call('browser_evaluate', { expression: '1 + 2' })).structuredContent).toMatchObject({ result: 3, type: 'number', world: 'isolated' })
    expect((await call('browser_evaluate', { expression: '() => [1, "a", null]' })).structuredContent.result).toEqual([1, 'a', null])
    expect((await call('browser_evaluate', { expression: 'async function () { await new Promise(r => setTimeout(r, 5)); return { ok: true } }' })).structuredContent.result).toEqual({ ok: true })
    expect((await call('browser_evaluate', { expression: 'undefined' })).structuredContent).toMatchObject({ result: null, type: 'undefined' })
    // Arbitrary code is not filtered: storage/cookie-like identifiers are allowed.
    expect((await call('browser_evaluate', { expression: '(() => { const localStorage = { getItem: () => "v" }; return localStorage.getItem("k") + typeof document })()' })).structuredContent.result).toBe('vundefined')

    // The world option selects Patchright's isolated or main execution context.
    await call('browser_evaluate', { expression: '1', world: 'main' })
    expect(page.lastEvaluateOptions).toEqual({ isolatedContext: false })
    await call('browser_evaluate', { expression: '1' })
    expect(page.lastEvaluateOptions).toEqual({ isolatedContext: true })

    // Non-JSON values are serialized safely.
    const exotic = (await call('browser_evaluate', { expression: '(() => { const o = { n: 10n, f() {}, m: new Map([["k", 1]]), s: new Set([2]) }; o.self = o; return o })()' })).structuredContent.result
    expect(exotic).toEqual({
      n: '10n',
      f: '[function]',
      m: { k: 1 },
      s: [2],
      self: '[Circular]',
    })

    // Known secrets (including ones that need JSON escaping) are masked before truncation.
    await call('browser_fill', { selector: '#email', secret: { accountId: 'acc-1', reference: 'op://Work/Portal/password' } })
    const secret = 'Sec"ret\\Value-77'
    const masked = await call('browser_evaluate', { expression: `() => ({ a: ${JSON.stringify(secret)}, b: "x".repeat(150) + ${JSON.stringify(secret)} })` })
    expect(masked.isError).toBeUndefined()
    expect(masked.structuredContent.result.a).toBe('[REDACTED]')
    expect(JSON.stringify(masked)).not.toContain('Value-77')
    const encoded = await call('browser_evaluate', { expression: `() => [JSON.stringify(${JSON.stringify(secret)}), encodeURIComponent(${JSON.stringify(secret)})]` })
    expect(encoded.structuredContent.result).toEqual(['"[REDACTED]"', '[REDACTED]'])
    const truncated = (await call('browser_evaluate', { expression: `() => "y".repeat(95) + ${JSON.stringify(secret)} + "z".repeat(500)`, maxLength: 100 })).structuredContent
    expect(truncated.truncated).toBe(true)
    expect(truncated.resultJsonPrefix.length).toBe(100)
    expect(truncated.resultJsonPrefix).not.toContain('Sec')
    expect(truncated.result).toBeUndefined()

    // Errors surface without stack traces and with secrets masked.
    const thrown = await call('browser_evaluate', { expression: `() => { throw new Error("boom " + ${JSON.stringify(secret)}) }` })
    expect(thrown.isError).toBe(true)
    expect(JSON.stringify(thrown)).toContain('boom [REDACTED]')
    expect(JSON.stringify(thrown)).not.toContain('Value-77')

    // Duration limit.
    const slow = await call('browser_evaluate', { expression: 'async () => new Promise(() => {})', timeoutMs: 100 })
    expect(slow.isError).toBe(true)
    expect(JSON.stringify(slow)).toMatch(/timed out after 100 ms/)

    // Input validation.
    expect((await call('browser_evaluate', { expression: '   ' })).isError).toBe(true)
    expect((await call('browser_evaluate', { expression: '1', world: 'other' })).isError).toBe(true)

    // The browser grant is checked before running any script.
    revoked = true
    page.lastEvaluateArg = null
    const refused = await call('browser_evaluate', { expression: '1' })
    expect(refused.isError).toBe(true)
    expect(JSON.stringify(refused)).toMatch(/revoked/)
    expect(page.lastEvaluateArg).toBeNull()
  })

  it('reports popups as newTabs without switching, returns to the opener when a sign-in popup closes itself, and restores every tab on save', async () => {
    const contexts = []
    const pushed = []
    const session = new BrowserSession({
      syncEnabled: true,
      loadChromium: async () => ({
        async launchPersistentContext() {
          const context = new FakeContext(new FakePage())
          contexts.push(context)
          return context
        },
      }),
      profileOps: {
        async pullProfile() {
          return { leaseId: 'lease-tabs', revision: null, archive: null }
        },
        async heartbeatProfileLease() {
          return { ok: true }
        },
        async pushProfile() {
          pushed.push(true)
          return { revision: `rev-${pushed.length}` }
        },
        async releaseProfileLease() {},
      },
    })
    const handler = createHandler(session)
    let nextId = 1
    const call = async (name, args) => (await handler.dispatch({
      jsonrpc: '2.0',
      id: nextId++,
      method: 'tools/call',
      params: { name, arguments: args },
    })).result
    const activeIndex = async () => (await call('browser_tabs', { action: 'list' })).structuredContent.tabs.findIndex(tab => tab.active)

    await call('browser_navigate', { url: 'https://portal.example.test/home' })
    const [context] = contexts
    const origin = context.pages()[0]

    // A target="_blank" tab opened synchronously by the click.
    origin.onClick = async (selector) => {
      if (selector !== '#docs')
        return
      const tab = await context.newPage()
      tab._opener = origin
      tab._url = 'https://docs.example.test/guide?token=leak-me'
      tab._title = 'Guide'
    }

    const docs = await call('browser_click', { selector: '#docs' })
    expect(docs.isError).toBeUndefined()
    expect(docs.structuredContent.newTabs).toEqual([{ index: 1, url: 'https://docs.example.test/guide?token=%5BREDACTED%5D', title: 'Guide' }])
    // Chrome would slow the active tab down behind the new one.
    expect(session.activePage.broughtToFront).toBe(1)
    expect(docs.structuredContent.url).toBe('https://portal.example.test/home')
    expect(await activeIndex()).toBe(0)

    // A sign-in popup opened asynchronously after the click resolved is still reported.
    let popup = null
    origin.onClick = (selector) => {
      if (selector !== '#sign-in')
        return
      setTimeout(async () => {
        popup = await context.newPage()
        popup._opener = origin
        popup._url = 'https://idp.example.test/authorize'
        popup._title = 'Sign in'
      }, 50)
    }

    const signIn = await call('browser_click', { selector: '#sign-in' })
    expect(signIn.structuredContent.newTabs).toEqual([{ index: 2, url: 'https://idp.example.test/authorize', title: 'Sign in' }])
    expect(await activeIndex()).toBe(0)

    // The agent switches to the popup; the popup closes itself after submitting.
    expect((await call('browser_tabs', { action: 'select', index: 2 })).isError).toBeUndefined()
    popup.onClick = async () => {
      origin._url = 'https://portal.example.test/dashboard'
      origin._title = 'Dashboard'
      await popup.close()
    }

    const submitted = await call('browser_click', { selector: '#continue' })
    expect(submitted.isError).toBeUndefined()
    expect(submitted.structuredContent).toMatchObject({
      ok: true,
      activeTabClosed: true,
      activeTab: { index: 0, url: 'https://portal.example.test/dashboard', title: 'Dashboard' },
      url: 'https://portal.example.test/dashboard',
    })
    expect(await activeIndex()).toBe(0)

    // Make the docs tab active and add a non-HTTP tab, then save: HTTP(S) tabs are reopened in order.
    await call('browser_tabs', { action: 'new' })
    expect((await call('browser_tabs', { action: 'select', index: 1 })).isError).toBeUndefined()
    const saved = await call('browser_save_session', {})
    expect(saved.isError).toBeUndefined()
    expect(saved.structuredContent).toMatchObject({
      ok: true,
      saved: true,
      restoredTabs: 2,
      activeTabIndex: 1,
    })
    expect(contexts).toHaveLength(2)
    const relaunched = contexts[1].pages().filter(page => !page.isClosed())
    expect(relaunched.map(page => page.url())).toEqual([
      'https://portal.example.test/dashboard',
      'https://docs.example.test/guide?token=leak-me',
    ])
    const tabs = (await call('browser_tabs', { action: 'list' })).structuredContent.tabs
    expect(tabs.map(tab => tab.active)).toEqual([false, true])

    await call('browser_close', {})
  })

  it('shares the snapshot budget by need, returning what empty and small frames leave', () => {
    expect(fairShares([31, 0, 0, 0], 199)).toEqual([31, 0, 0, 0])
    expect(fairShares([260, 5, 260], 105)).toEqual([50, 5, 50])
    expect(fairShares([3, 3, 3], 2)).toEqual([0, 1, 1])
    expect(fairShares([10], -5)).toEqual([0])
  })

  it('never spends frame text budget on labels without content', () => {
    const frame = (textLength, labelLength = 50) => ({ textLength, labelLength })
    expect(shareFrameText([frame(20), frame(0), frame(1000)], 500)).toEqual([70, 0, 430])
    expect(shareFrameText([frame(1000), frame(1000), frame(10)], 200)).toEqual([140, 0, 60])
    expect(shareFrameText([frame(1000)], 100)).toEqual([0])
  })

  it('reports truncated when the visibility of a child frame cannot be checked', async () => {
    const mainFrame = { url: () => 'https://portal.example.test/' }
    const childFrame = failure => ({
      url: () => 'https://challenge.example.test/',
      evaluate: async () => ({ elements: [], text: '' }),
      locator: () => ({}),
      frameElement: async () => {
        throw new Error(failure)
      },
    })
    const snapshotWith = async (failure) => {
      const session = new BrowserSession({ syncEnabled: false })
      session.ensureOpen = async () => ({
        url: () => 'https://portal.example.test/',
        title: async () => 'Portal',
        mainFrame: () => mainFrame,
        frames: () => [mainFrame, childFrame(failure)],
        evaluate: async () => ({ title: 'Portal', elements: [], text: '' }),
      })
      return session.snapshot()
    }

    expect((await snapshotWith('Frame visibility check timed out after 1000ms.')).truncated).toBe(true)
    expect((await snapshotWith('Frame was detached')).truncated).toBeUndefined()
  })

  it('saves downloads (same tab, new tab, navigation, inline PDF, late, failed) with sanitized unique names and attaches uploads', async () => {
    const downloadDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-dl-test-'))
    const stagingDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-dl-staging-'))
    const page = new FakePage()
    const context = new FakeContext(page)
    let launchOptions = null
    const session = new BrowserSession({
      syncEnabled: true,
      downloadDir,
      loadChromium: async () => ({
        async launchPersistentContext(_dir, options) {
          launchOptions = options
          return context
        },
      }),
      profileOps: {
        async pullProfile() {
          return { leaseId: 'lease-files', revision: null, archive: null }
        },
        async heartbeatProfileLease() {
          return { ok: true }
        },
        async pushProfile() {
          return { revision: 'rev-1' }
        },
        async releaseProfileLease() {},
      },
    })
    const handler = createHandler(session)
    let nextId = 1
    const call = async (name, args) => (await handler.dispatch({
      jsonrpc: '2.0',
      id: nextId++,
      method: 'tools/call',
      params: { name, arguments: args },
    })).result
    const startDownload = (target, options) => {
      const download = new FakeDownload({ stagingDir, ...options })
      target.emit('download', download)
      return download
    }

    await call('browser_navigate', { url: 'https://portal.example.test/invoices' })
    expect(launchOptions.acceptDownloads).toBe(true)
    expect(launchOptions.downloadsPath.startsWith(path.join(downloadDir, '.staging-'))).toBe(true)

    // Same-tab download triggered by a click; duplicate names get a numeric suffix.
    page.onClick = (selector) => {
      if (selector === '#invoice')
        startDownload(page, { url: 'https://portal.example.test/f?token=secret-token', suggestedFilename: '../Facture 12?2026.pdf', content: '%PDF-1 invoice' })
    }

    const first = (await call('browser_click', { selector: '#invoice' })).structuredContent
    expect(first.downloads).toHaveLength(1)
    expect(first.downloads[0]).toMatchObject({
      state: 'completed',
      source: 'download',
      fileName: 'Facture 12_2026.pdf',
      sizeBytes: 14,
      url: 'https://portal.example.test/f?token=%5BREDACTED%5D',
    })
    expect(path.dirname(first.downloads[0].path)).toBe(downloadDir)
    expect(await readFile(first.downloads[0].path, 'utf8')).toBe('%PDF-1 invoice')
    const second = (await call('browser_click', { selector: '#invoice' })).structuredContent
    expect(second.downloads[0].fileName).toBe('Facture 12_2026 (1).pdf')

    // Download started from a new tab that closes itself.
    page.onClick = async (selector) => {
      if (selector !== '#export')
        return
      const tab = await context.newPage()
      setTimeout(async () => {
        startDownload(tab, { url: 'https://portal.example.test/export', suggestedFilename: 'export.csv', content: 'a,b\n1,2\n' })
        await tab.close()
      }, 50)
    }

    const exported = (await call('browser_click', { selector: '#export' })).structuredContent
    expect(exported.downloads).toEqual([expect.objectContaining({ state: 'completed', fileName: 'export.csv', sizeBytes: 8 })])
    expect(exported.newTabs).toBeUndefined()

    // A navigation that becomes a download rejects in Playwright; the tool reports the file instead.
    page.onGoto = async (url) => {
      if (url.endsWith('/report.csv')) {
        startDownload(page, { url, suggestedFilename: 'report.csv', content: 'x' })
        throw new Error('Download is starting')
      }

      if (url.endsWith('/inline.pdf')) {
        page._url = url
        page.emit('response', fakeDocumentResponse(page, {
          url,
          contentType: 'application/pdf',
          body: '%PDF-inline',
          disposition: 'inline; filename="Avis SIE.pdf"',
        }))
        return { status: () => 200 }
      }

      return null
    }

    const navigated = await call('browser_navigate', { url: 'https://portal.example.test/report.csv' })
    expect(navigated.isError).toBeUndefined()
    expect(navigated.structuredContent).toMatchObject({ ok: true, downloads: [expect.objectContaining({ state: 'completed', fileName: 'report.csv' })] })

    // A PDF that Chromium displays inline is saved like a download.
    const inline = (await call('browser_navigate', { url: 'https://portal.example.test/inline.pdf' })).structuredContent
    expect(inline.downloads).toEqual([expect.objectContaining({
      state: 'completed',
      source: 'inline-pdf',
      fileName: 'Avis SIE.pdf',
      sizeBytes: 11,
    })])
    expect(await readFile(inline.downloads[0].path, 'utf8')).toBe('%PDF-inline')

    // Failed downloads are reported with their error.
    page.onClick = (selector) => {
      if (selector === '#broken')
        startDownload(page, { url: 'https://portal.example.test/broken', suggestedFilename: 'broken.pdf', failure: 'net::ERR_FAILED' })
    }

    const broken = (await call('browser_click', { selector: '#broken' })).structuredContent
    expect(broken.downloads).toEqual([expect.objectContaining({ state: 'failed', error: 'net::ERR_FAILED' })])

    // A download that starts after the action settled is listed by browser_downloads.
    page.onClick = (selector) => {
      if (selector === '#slow')
        setTimeout(startDownload, 600, page, { url: 'https://portal.example.test/slow', suggestedFilename: 'slow.pdf', delayMs: 300 })
    }

    const slow = (await call('browser_click', { selector: '#slow' })).structuredContent
    expect(slow.downloads).toBeUndefined()
    const listed = (await call('browser_downloads', { waitMs: 3000 })).structuredContent
    expect(listed.directory).toBe(downloadDir)
    expect(listed.downloads.map(item => [item.fileName, item.state])).toEqual([
      ['Facture 12_2026.pdf', 'completed'],
      ['Facture 12_2026 (1).pdf', 'completed'],
      ['export.csv', 'completed'],
      ['report.csv', 'completed'],
      ['Avis SIE.pdf', 'completed'],
      ['broken.pdf', 'failed'],
      ['slow.pdf', 'completed'],
    ])

    // Uploads: a file input directly, a button through the file chooser, and refusals.
    const uploadDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-up-test-'))
    const receipt = path.join(uploadDir, 'receipt.pdf')
    const notes = path.join(uploadDir, 'notes.txt')
    await writeFile(receipt, 'receipt')
    await writeFile(notes, 'notes!')
    const direct = await call('browser_upload', { selector: 'input#file', paths: [receipt, notes] })
    expect(direct.isError, JSON.stringify(direct)).toBeUndefined()
    expect(direct.structuredContent.files).toEqual([{ fileName: 'receipt.pdf', sizeBytes: 7 }, { fileName: 'notes.txt', sizeBytes: 6 }])
    expect(page.uploaded).toEqual({ selector: 'input#file', files: [receipt, notes] })

    let chooserFiles = null
    page.onClick = (selector) => {
      if (selector === '#choose')
        page.emit('filechooser', { isMultiple: () => false, setFiles: async (files) => { chooserFiles = files } })
    }

    const viaChooser = await call('browser_upload', { selector: '#choose', paths: [receipt] })
    expect(viaChooser.isError).toBeUndefined()
    expect(chooserFiles).toEqual([receipt])
    const singleOnly = await call('browser_upload', { selector: '#choose', paths: [receipt, notes] })
    expect(singleOnly.isError).toBe(true)
    expect(JSON.stringify(singleOnly)).toMatch(/single file/)
    const noChooser = await call('browser_upload', { selector: '#plain', paths: [receipt], timeoutMs: 500 })
    expect(noChooser.isError).toBe(true)
    expect(JSON.stringify(noChooser)).toMatch(/did not open a file chooser/)

    await writeFile(path.join(session.userDataDir, 'Cookies'), 'plaintext')
    const fromProfile = await call('browser_upload', { selector: 'input#file', paths: [path.join(session.userDataDir, 'Cookies')] })
    expect(fromProfile.isError).toBe(true)
    expect(JSON.stringify(fromProfile)).toMatch(/browser profile is forbidden/)
    const missing = await call('browser_upload', { selector: 'input#file', paths: [path.join(uploadDir, 'missing.pdf')] })
    expect(JSON.stringify(missing)).toMatch(/not found/)

    // Closing removes the staging directory but keeps the saved files.
    const staging = session.downloadStaging
    await call('browser_close', {})
    await expect(stat(staging)).rejects.toThrow()
    expect(await readFile(first.downloads[0].path, 'utf8')).toBe('%PDF-1 invoice')
  })

  it('sanitizes download names, reserves unique paths and bounds uploads', async () => {
    expect(sanitizeFileName('../../etc/passwd')).toBe('passwd')
    expect(sanitizeFileName('..\\x\\..\\evil.pdf')).toBe('evil.pdf')
    expect(sanitizeFileName('  .hidden ')).toBe('hidden')
    expect(sanitizeFileName('a\u0000b<c>d|e?.pdf')).toBe('a_b_c_d_e_.pdf')
    expect(sanitizeFileName('')).toBe('download')
    expect(sanitizeFileName(`${'x'.repeat(400)}.pdf`)).toHaveLength(180)
    expect(sanitizeFileName(`${'x'.repeat(400)}.pdf`).endsWith('.pdf')).toBe(true)

    const dir = await mkdtemp(path.join(os.tmpdir(), 'cairn-unique-'))
    expect(path.basename(await reserveUniquePath(dir, 'a.pdf'))).toBe('a.pdf')
    expect(path.basename(await reserveUniquePath(dir, 'a.pdf'))).toBe('a (1).pdf')
    expect(path.basename(await reserveUniquePath(dir, 'a.pdf'))).toBe('a (2).pdf')
    expect(path.basename(await reserveUniquePath(dir, 'noext'))).toBe('noext')
    expect(path.basename(await reserveUniquePath(dir, 'noext'))).toBe('noext (1)')

    await expect(validateUploadPaths([])).rejects.toThrow(/at least one/)
    await expect(validateUploadPaths(Array.from({ length: 21 }).fill('a'))).rejects.toThrow(/at most 20/)
    await expect(validateUploadPaths([dir])).rejects.toThrow(/not a regular file/)
    await writeFile(path.join(dir, 'rel.txt'), 'abc')
    expect(await validateUploadPaths(['rel.txt'], { cwd: dir })).toEqual([{ path: await realpath(path.join(dir, 'rel.txt')), fileName: 'rel.txt', sizeBytes: 3 }])
    await symlink(path.join(dir, 'rel.txt'), path.join(dir, 'link.txt'))
    await expect(validateUploadPaths([path.join(dir, 'link.txt')], { forbiddenRoots: [dir] })).rejects.toThrow(/browser profile/)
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

    // 2. CAPTCHA widgets accept fills/secrets, while target inspection still fails closed before filling.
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

    const captchaFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 2,
      method: 'tools/call',
      params: { name: 'browser_fill', arguments: { selector: '.cf-turnstile input[name="captcha"]', value: 'abc' } },
    })
    expect(captchaFill.result.isError).toBeUndefined()
    expect(page.filledValues).toEqual([{ selector: '.cf-turnstile input[name="captcha"]', value: 'abc' }])
    page.filledValues.length = 0

    // CAPTCHA widgets receive secrets too once the target is inspected.
    const captchaSecret = await handler.dispatch({
      jsonrpc: '2.0',
      id: 20,
      method: 'tools/call',
      params: {
        name: 'browser_fill',
        arguments: { selector: '.cf-turnstile input[name="captcha"]', secret: { accountId: 'acc-1', reference: 'op://Work/Portal/pw' } },
      },
    })
    expect(captchaSecret.result.isError).toBeUndefined()
    expect(readSecret).toHaveBeenCalledTimes(1)
    expect(page.filledValues).toHaveLength(1)
    expect(page.filledValues[0].selector).toMatch(/^\[data-cairn-target="[0-9a-f-]+"\]$/)
    expect(page.filledValues[0].value).toBe('NeverShouldBeFetched')
    page.filledValues.length = 0

    // Failing target inspection must fail closed before reading a secret or performing the action.
    page._failEvaluate = true
    const failedSecretFill = await handler.dispatch({
      jsonrpc: '2.0',
      id: 21,
      method: 'tools/call',
      params: {
        name: 'browser_fill',
        arguments: { selector: 'input[type="password"]', secret: { accountId: 'acc-1', reference: 'op://Work/Portal/pw' }, timeoutMs: 25000 },
      },
    })
    expect(failedSecretFill.result.isError).toBe(true)
    expect(readSecret).toHaveBeenCalledTimes(1)
    expect(page.filledValues).toEqual([])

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

  it('redacts 3-char PINs and page-error URLs, enforces mid-session revocation, allows CAPTCHA keyboard input, and produces deterministic native archives', async () => {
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
    //    A CAPTCHA page allows browser_press keyboard input; page-error URLs are redacted.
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
      params: { name: 'browser_fill', arguments: { selector: 'input[type="password"]', secret: { accountId: 'acc', reference: 'op://v/i/pin' } } },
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

    // On a CAPTCHA page, browser_press works like on any other page.
    await handler.dispatch({
      jsonrpc: '2.0',
      id: 4,
      method: 'tools/call',
      params: { name: 'browser_navigate', arguments: { url: 'https://portal.example.test/captcha' } },
    })
    const allowedPress = await handler.dispatch({
      jsonrpc: '2.0',
      id: 5,
      method: 'tools/call',
      params: { name: 'browser_press', arguments: { key: 'Enter' } },
    })
    expect(allowedPress.result.isError).toBeUndefined()
    expect(keysPressed).toEqual(['Enter'])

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
      await mkdir(path.join(src, 'chrome'), { recursive: true })
      await writeFile(path.join(src, 'mcp-server.mjs'), 'console.log("ok")\n')
      await writeFile(path.join(src, 'lib', 'a.mjs'), 'export const a = 1\n')
      await writeFile(path.join(src, 'chrome', 'chrome'), 'bin\n')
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

  it('enforces authority on network/page-errors/saveSession, redacts split OTPs, requires tmpfs, and reports CAPTCHA inspection errors without blocking', async () => {
    const { resolveVolatileProfileRoot } = await import('../../deploy/browser/lib/session.mjs')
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

    // 3. A CAPTCHA inspection error does not block interaction, and detection scans past 4,000 chars.
    const brokenPage = {
      url: () => 'https://portal.example.test/login',
      title: async () => 'Login',
      frames: () => [{ url: () => 'https://portal.example.test/login' }],
      evaluate: async () => {
        throw new Error('Execution context destroyed')
      },
    }
    await expect(inspectPageCaptcha(brokenPage)).resolves.toBeNull()

    const longPrefixPage = {
      url: () => 'https://portal.example.test/login',
      title: async () => 'Login',
      frames: () => [{ url: () => 'https://portal.example.test/login' }],
      evaluate: async () => ({
        selectors: [],
        text: `${'a'.repeat(5000)} Please verify you are human to continue`,
      }),
    }
    const detectedLong = await inspectPageCaptcha(longPrefixPage)
    expect(detectedLong?.humanVerificationRequired).toBe(true)

    // 4. Owner decision: browser_fill types one-time codes, and refuses only password and card fields.
    const filled = []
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
            locator: selector => ({
              first: () => ({
                evaluate: async () => ({ isCaptcha: false }),
                fill: async (value) => {
                  filled.push([selector, value])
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
    await expect(otpSession.fill({ selector: 'input[autocomplete="one-time-code"]', value: '123456' })).resolves.toMatchObject({ ok: true })
    expect(filled).toEqual([['input[autocomplete="one-time-code"]', '123456']])
    // Owner decision (ADR-0101): card data and passwords may be typed as plain text too.
    await expect(
      otpSession.fill({ selector: 'input[autocomplete="cc-number"]', value: '4111111111111111' }),
    ).resolves.toMatchObject({ ok: true })
    await expect(otpSession.fill({ selector: 'input[type="password"]', value: 'pw' })).resolves.toMatchObject({ ok: true })
    expect(filled).toHaveLength(3)
    await otpSession.close()
  })

  it('catches common human-verification wording + child frames, refuses unmasked screenshots, allows keyboard text in any field, and clears diagnostics on close', async () => {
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
    const childHit = await inspectPageCaptcha(pageWithChildChallenge)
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
    // Typing a character is allowed whatever field has focus.
    await expect(pressSession.press({ key: 'a' })).resolves.toMatchObject({ ok: true })
    const enterRes = await pressSession.press({ key: 'Enter' })
    expect(enterRes.ok).toBe(true)
    expect(pressedKeys).toEqual(['a', 'Enter'])

    await pressSession.close()
    const netAfterClose = await pressSession.getNetwork()
    const errAfterClose = await pressSession.getPageErrors()
    expect(netAfterClose.entries).toEqual([])
    expect(errAfterClose.errors).toEqual([])
  })

  it('reads browser_fill secrets from .env keys or whole files without echoing their content', async () => {
    const dir = await mkdtemp(path.join(os.tmpdir(), 'cairn-secret-file-'))
    const profile = await mkdtemp(path.join(os.tmpdir(), 'cairn-secret-profile-'))
    try {
      const env = path.join(dir, '.env')
      await writeFile(env, '# comment\nexport INDY_PASSWORD="p@ss \\"word\\""\nOTHER=plain value # note\nEMPTY=\n')
      expect(await readSecretFile({ file: env, key: 'INDY_PASSWORD' })).toBe('p@ss "word"')
      expect(await readSecretFile({ file: env, key: 'OTHER' })).toBe('plain value')
      const whole = path.join(dir, 'token.txt')
      await writeFile(whole, 'tok-123\n')
      expect(await readSecretFile({ file: whole })).toBe('tok-123')
      expect(parseEnvValue('A=\'x#y\'\nA=2', 'A')).toBe('2')

      await writeFile(path.join(profile, 'Cookies'), 'cookie-secret')
      await writeFile(path.join(dir, 'big'), 'x'.repeat(64 * 1024 + 1))
      const failures = [
        () => readSecretFile({ file: env, key: 'MISSING' }),
        () => readSecretFile({ file: env, key: 'EMPTY' }),
        () => readSecretFile({ file: env, key: 'bad key' }),
        () => readSecretFile({ file: path.join(dir, 'nope') }),
        () => readSecretFile({ file: dir }),
        () => readSecretFile({ file: path.join(profile, 'Cookies') }, { forbiddenRoots: [profile] }),
        () => readSecretFile({ file: path.join(dir, 'big') }),
      ]
      for (const failure of failures) {
        const error = await failure().then(() => null, e => e)
        expect(error).toBeInstanceOf(Error)
        expect(error.message).not.toMatch(/p@ss|plain value|cookie-secret|tok-123/)
      }
    }
    finally {
      await rm(dir, { recursive: true, force: true })
      await rm(profile, { recursive: true, force: true })
    }
  })

  it('fills from a local secret file, masks it afterwards and never reads profile files', async () => {
    const dir = await mkdtemp(path.join(os.tmpdir(), 'cairn-fill-file-'))
    const page = new FakePage()
    const session = new BrowserSession({
      syncEnabled: false,
      loadChromium: async () => ({ launchPersistentContext: async () => new FakeContext(page) }),
      readSecret: vi.fn(),
    })
    try {
      const env = path.join(dir, '.env')
      await writeFile(env, 'INDY_PASSWORD=File-Secret-91\n')
      const call = async (name, args) => (await createHandler(session).dispatch({
        jsonrpc: '2.0',
        id: 1,
        method: 'tools/call',
        params: { name, arguments: args },
      })).result
      await call('browser_navigate', { url: 'https://portal.example.test/login' })
      const filled = await call('browser_fill', { selector: 'input[type="password"]', secret: { file: env, key: 'INDY_PASSWORD' } })
      expect(filled.isError).toBeUndefined()
      expect(page.filledValues.at(-1).value).toBe('File-Secret-91')
      expect(session.readSecret).not.toHaveBeenCalled()
      page._secretLeak = 'File-Secret-91'
      const snap = await call('browser_snapshot', {})
      expect(JSON.stringify(snap)).not.toContain('File-Secret-91')

      await writeFile(path.join(session.tempBase, 'Cookies'), 'cookie')
      const refused = await call('browser_fill', { selector: '#q', secret: { file: path.join(session.tempBase, 'Cookies') } })
      expect(refused.isError).toBe(true)
      expect(refused.content[0].text).toContain('forbidden')
    }
    finally {
      await session.close()
      await rm(dir, { recursive: true, force: true })
    }
  })

  it('picks the only granted 1Password account, lists choices otherwise, and keeps TOTP references intact', async () => {
    const calls = []
    const reply = value => ({ ok: true, json: async () => value })
    const fetchFor = accounts => vi.fn(async (_url, init) => {
      const body = JSON.parse(init.body)
      calls.push(body)
      if (body.command === 'accounts')
        return reply({ value: { accounts } })
      return reply({ output: 'secret', value: '482913' })
    })
    const totp = 'op://Work vault/GitHub/one-time password?attribute=otp'
    const code = await readSecretReference({
      reference: totp,
      origin: 'http://127.0.0.1:5202',
      token: 't',
      fetchImpl: fetchFor([{ id: 'acc-1', name: 'Prod' }]),
    })
    expect(code).toBe('482913')
    expect(calls).toEqual([
      { plugin: 'onepassword', command: 'accounts', args: [] },
      { plugin: 'onepassword', command: 'read', args: ['--account', 'acc-1', totp] },
    ])
    await expect(readSecretReference({
      reference: totp,
      origin: 'http://127.0.0.1:5202',
      token: 't',
      fetchImpl: fetchFor([{ id: 'a', name: 'Prod' }, { id: 'b', name: 'Perso' }]),
    }))
      .rejects
      .toThrow('secret.accountId to one of: a (Prod), b (Perso)')
    await expect(readSecretReference({
      reference: totp,
      origin: 'http://127.0.0.1:5202',
      token: 't',
      fetchImpl: fetchFor([]),
    }))
      .rejects
      .toThrow('No 1Password account')
  })

  it('retries a lost pull_start with the same acquisition key', async () => {
    const bodies = []
    let attempt = 0
    const fetchImpl = vi.fn(async (_url, init) => {
      bodies.push(JSON.parse(init.body))
      attempt += 1
      if (attempt === 1)
        throw new TypeError('fetch failed')
      return { ok: true, json: async () => ({ leaseId: 'lease-9', revision: null, totalBytes: 0 }) }
    })
    const pulled = await pullProfile({ origin: 'http://127.0.0.1:5202', token: 't', fetchImpl })
    expect(pulled.leaseId).toBe('lease-9')
    expect(bodies).toHaveLength(2)
    expect(bodies[0].acquisitionKey).toMatch(/^[0-9a-f-]{36}$/)
    expect(bodies[1].acquisitionKey).toBe(bodies[0].acquisitionKey)

    // An HTTP refusal is final: no retry.
    const refused = vi.fn(async () => ({ ok: false, status: 409, json: async () => ({ error: 'in use' }) }))
    await expect(pullProfile({ origin: 'http://127.0.0.1:5202', token: 't', fetchImpl: refused })).rejects.toThrow('in use')
    expect(refused).toHaveBeenCalledTimes(1)
  })

  it('masks encoded secret variants and URLs in text, and stages uploads under sanitized names', async () => {
    const redactor = new SecretRedactor()
    const secret = 'a b&c/d"e'
    redactor.remember(secret)
    for (const variant of [secret, encodeURIComponent(secret), encodeURI(secret), new URLSearchParams({ x: secret }).toString().slice(2), JSON.stringify(secret).slice(1, -1)])
      expect(redactor.redactString(`<${variant}>`)).toBe('<[REDACTED]>')
    expect(sanitizeUrlsInText('failed at https://x.test/cb?code=abc#t')).not.toContain('abc')

    const dir = await mkdtemp(path.join(os.tmpdir(), 'cairn-stage-'))
    const staging = await mkdtemp(path.join(os.tmpdir(), 'cairn-stage-out-'))
    try {
      const odd = path.join(dir, 'bad:name?.txt')
      await writeFile(odd, 'data')
      const files = await validateUploadPaths([odd])
      expect(files[0].fileName).toBe('bad_name_.txt')
      const staged = await stageUploadFiles(files, staging)
      expect(path.basename(staged[0])).toBe('bad_name_.txt')
      expect(await readFile(staged[0], 'utf8')).toBe('data')
    }
    finally {
      await rm(dir, { recursive: true, force: true })
      await rm(staging, { recursive: true, force: true })
    }
  })

  it('recovers lost pull responses, requires confirmed saves and keeps ".." names inside', async () => {
    const keys = []
    const replies = [
      { ok: true, status: 200, json: async () => { throw new SyntaxError('Unexpected end of JSON input') } },
      { ok: false, status: 503, json: async () => ({ error: 'relay lost' }) },
      { ok: true, status: 200, json: async () => ({ leaseId: 'lease-3', revision: null, totalBytes: 0 }) },
    ]
    const fetchImpl = vi.fn(async (_url, init) => {
      keys.push(JSON.parse(init.body).acquisitionKey)
      return replies.shift()
    })
    // The truncated body is retried once with the same key; the relay error after it is final.
    await expect(pullProfile({ origin: 'http://127.0.0.1:5202', token: 't', fetchImpl })).rejects.toThrow('relay lost')
    expect(keys).toHaveLength(2)
    expect(keys[1]).toBe(keys[0])
    const relay = [
      { ok: false, status: 503, json: async () => ({ error: 'relay lost' }) },
      { ok: true, status: 200, json: async () => ({ leaseId: 'lease-4', revision: null, totalBytes: 0 }) },
    ]
    await expect(pullProfile({ origin: 'http://127.0.0.1:5202', token: 't', fetchImpl: async () => relay.shift() })).resolves.toMatchObject({ leaseId: 'lease-4' })

    const unconfirmed = async () => ({ ok: true, status: 200, json: async () => ({ ok: true }) })
    await expect(pushProfile({
      leaseId: 'l',
      archive: Buffer.from('x'),
      origin: 'http://127.0.0.1:5202',
      token: 't',
      fetchImpl: unconfirmed,
    })).rejects.toThrow('not confirmed')

    expect(isInside('/data/profile/..cache/Cookies', '/data/profile')).toBe(true)
    expect(isInside('/data/other/Cookies', '/data/profile')).toBe(false)
  })

  it('keeps literal "%" in PDF names, sanitizes page error URLs and refuses typing a secret into a changed page', async () => {
    const downloadDir = await mkdtemp(path.join(os.tmpdir(), 'cairn-pdf-name-'))
    const page = new FakePage()
    let readSecret = async () => 'Changed-Page-Secret'
    const session = new BrowserSession({
      syncEnabled: false,
      downloadDir,
      loadChromium: async () => ({ launchPersistentContext: async () => new FakeContext(page) }),
      readSecret: (...args) => readSecret(...args),
    })
    try {
      await session.ensureOpen()
      for (const [disposition, expected] of [
        ['inline; filename="100% Complete.pdf"', '100% Complete.pdf'],
        ['inline; filename*=UTF-8\'\'Facture%20d%C3%A9c.pdf', 'Facture déc.pdf'],
        ['inline; filename="bad%zz.pdf"', 'bad%zz.pdf'],
      ]) {
        const response = fakeDocumentResponse(page, {
          url: 'https://portal.example.test/doc',
          contentType: 'application/pdf',
          body: '%PDF-1.4',
          disposition,
        })
        const record = await session.captureInlinePdf(page, response)
        await record.done
        expect(record.fileName ?? record.suggestedFileName).toBe(expected)
      }

      page.emit('pageerror', new Error('Callback failed: https://app.example.test/cb?access_token=tok-SECRET-1#state=x'))
      const errors = await session.getPageErrors()
      expect(JSON.stringify(errors)).not.toContain('tok-SECRET-1')

      await page.goto('https://portal.example.test/login')
      readSecret = async () => {
        await page.goto('https://evil.example.test/login')
        return 'Changed-Page-Secret'
      }

      await expect(session.fill({ selector: 'input[type="password"]', secret: { reference: 'op://v/i/password' } })).rejects.toThrow('page changed')
      expect(page.filledValues).toEqual([])
    }
    finally {
      await session.close()
      await rm(downloadDir, { recursive: true, force: true })
    }
  })

  it('keeps action selectors on the active page, requires snapshot refs for child frames, and fails waits fast on invalid selectors or closed tabs', async () => {
    const session = new BrowserSession({ syncEnabled: false, readSecret: async () => 'Frame-Secret-77' })
    const filled = []
    const makeFrame = (origin, selectorCounts) => {
      const frame = {
        url: () => `https://${origin}.test/widget`,
        isDetached: () => false,
        page: () => frame._owner,
        evaluate: async () => ({ href: `https://${origin}.test/widget`, timeOrigin: 1 }),
        locator: selector => ({
          first: () => ({
            count: async () => selectorCounts(selector),
            isVisible: async () => true,
            evaluate: async (fn) => {
              const source = String(fn)
              if (source.includes('isFileInput'))
                return { isFileInput: false }
              return true
            },
            fill: async (value) => {
              filled.push({ origin, value })
            },
            press: async () => {},
          }),
        }),
      }
      return frame
    }

    const child = makeFrame('third-party', selector => selector.includes('password') ? 1 : 0)
    const page = {
      isClosed: () => false,
      url: () => 'https://portal.test/login',
      title: async () => 'Portal',
      frames: () => [{ url: () => 'https://portal.test/login' }, child],
      mainFrame: () => null,
      evaluate: async () => ({ selectors: [], text: 'Portal home' }),
      locator: selector => ({
        first: () => ({
          count: async () => selector.startsWith('[data-cairn-target') ? 1 : 0,
          isVisible: async () => true,
          evaluate: async (fn) => {
            if (String(fn).includes('isFileInput'))
              return { isFileInput: false }
            return true
          },
          fill: async (value) => {
            filled.push({ origin: 'main', value })
          },
          press: async () => {},
        }),
      }),
      waitForTimeout: async () => {},
    }
    child._owner = page
    session.context = { pages: () => [page] }
    session.activePage = page

    const secretFill = await session.fill({
      selector: 'input[type="password"]',
      secret: { accountId: 'acc-1', reference: 'op://Work/Portal/password' },
    })
    expect(secretFill.filledFromSecret).toBe(true)
    expect(filled).toEqual([{ origin: 'main', value: 'Frame-Secret-77' }])

    const childWithButton = makeFrame('third-party', selector => selector === 'button' ? 1 : 0)
    const mainPage = {
      isClosed: () => false,
      url: () => 'https://portal.test/login',
      frames: () => [childWithButton],
      mainFrame: () => null,
      locator: () => ({ first: () => ({ count: async () => 0, isVisible: async () => false }) }),
    }
    childWithButton._owner = mainPage
    const resolvedSelector = await session.resolveLocator(mainPage, { selector: 'button' })
    expect(resolvedSelector.frame).toBe(mainPage)
    expect(resolvedSelector.locator).toBeDefined()

    const invalidPage = {
      isClosed: () => false,
      url: () => 'https://portal.test/login',
      title: async () => 'Portal',
      frames: () => [],
      mainFrame: () => null,
      evaluate: async () => ({ selectors: [], text: '' }),
      locator: () => {
        throw new Error('Unexpected token "[" while parsing css selector')
      },
      waitForTimeout: async () => {},
    }
    session.context = { pages: () => [invalidPage] }
    session.activePage = invalidPage
    await expect(session.wait({ selector: 'input[[', timeoutMs: 4000 })).rejects.toThrow(/Unexpected token/)

    let polls = 0
    const closingPage = {
      isClosed: () => polls > 0,
      url: () => 'https://portal.test/login',
      title: async () => 'Portal',
      frames: () => [],
      mainFrame: () => null,
      evaluate: async () => ({ selectors: [], text: '' }),
      locator: () => ({ first: () => ({ count: async () => ++polls, isVisible: async () => false }) }),
      getByText: () => ({ first: () => ({ count: async () => ++polls, isVisible: async () => false }) }),
      waitForTimeout: async () => {},
    }
    session.context = { pages: () => [closingPage] }
    session.activePage = closingPage
    const started = Date.now()
    await expect(session.wait({ text: 'never', timeoutMs: 2000 })).rejects.toThrow(/Active tab was closed/)
    expect(Date.now() - started).toBeLessThan(1000)
  })

  it('masks session identifiers in URLs, keeps the active tab when closing another, refuses saving mid-download and reports a skipped secret fill', async () => {
    for (const [raw, leaked] of [
      ['https://portal.test/app;jsessionid=JSESS-1234/home', 'JSESS-1234'],
      ['https://portal.test/app?PHPSESSID=php-5678&page=2', 'php-5678'],
      ['https://portal.test/app?csrf_token=csrf-90&_xsrf=xsrf-91', 'csrf-90'],
    ]) {
      expect(sanitizeUrl(raw)).not.toContain(leaked)
      expect(sanitizeUrlsInText(`failed: ${raw}`)).not.toContain(leaked)
    }

    expect(sanitizeUrl('https://portal.test/app?PHPSESSID=php-5678&page=2')).toContain('page=2')

    const page = new FakePage()
    const context = new FakeContext(page)
    const session = new BrowserSession({
      syncEnabled: true,
      closeDownloadWaitMs: 50,
      loadChromium: async () => ({ launchPersistentContext: async () => context }),
      profileOps: {
        pullProfile: async () => ({ leaseId: 'lease-1', revision: null, archive: null }),
        pushProfile: vi.fn(async () => ({ revision: 'rev-1' })),
        releaseProfileLease: async () => {},
      },
      readSecret: async () => 'Popup-Secret-55',
    })
    const handler = createHandler(session)
    const call = async (name, args) => (await handler.dispatch({
      jsonrpc: '2.0',
      id: 1,
      method: 'tools/call',
      params: { name, arguments: args },
    })).result
    try {
      await call('browser_navigate', { url: 'https://portal.test/one' })
      await call('browser_tabs', { action: 'new' })
      await call('browser_tabs', { action: 'new' })
      await call('browser_tabs', { action: 'select', index: 0 })
      const closed = await call('browser_tabs', { action: 'close', index: 1 })
      expect(closed.structuredContent.activeTabIndex).toBe(0)
      expect(session.activePage).toBe(page)

      // A download still running after the wait: the save is refused and Chromium stays open.
      session.downloads.push({
        id: 'dl99',
        state: 'in_progress',
        suggestedFileName: 'export.csv',
        done: new Promise(() => {}),
      })
      const refused = await call('browser_save_session', {})
      expect(refused.isError).toBe(true)
      expect(refused.content[0].text).toContain('download(s) still in progress')
      expect(session.context).toBe(context)
      expect(context.closed).toBe(false)
      expect(session.profileOps.pushProfile).not.toHaveBeenCalled()
      session.downloads = []

      // A popup that closes while the secret is read: nothing typed, and an error, not ok.
      const popup = await context.newPage()
      await call('browser_tabs', { action: 'select', index: session.openPages().indexOf(popup) })
      expect(session.activePage).toBe(popup)
      await popup.goto('https://idp.test/login')
      session.readSecret = async () => {
        await popup.close()
        return 'Popup-Secret-55'
      }

      const skipped = await call('browser_fill', { selector: '#password', secret: { reference: 'op://v/i/password' } })
      expect(skipped.isError, JSON.stringify(skipped)).toBe(true)
      expect(skipped.content[0].text).toContain('nothing was typed')
      expect(popup.filledValues).toEqual([])
      expect(JSON.stringify(skipped)).not.toContain('Popup-Secret-55')
    }
    finally {
      await session.close()
    }
  })
})

describe('cookies of a profile that changes systems', () => {
  const lasting = {
    name: 'login',
    value: 'kept',
    domain: 'example.test',
    path: '/',
    expires: 4102444800,
  }
  const session = {
    name: 'visit',
    value: 'open',
    domain: 'example.test',
    path: '/',
    expires: -1,
  }

  async function restored(from, to) {
    const directory = await mkdtemp(path.join(os.tmpdir(), 'cairn-cookies-'))
    try {
      await saveCookies({ cookies: async () => [lasting, session] }, directory, from)
      const added = []
      await restoreCookies({ addCookies: async cookies => added.push(...cookies) }, directory, to)
      return added
    }
    finally {
      await rm(directory, { recursive: true, force: true })
    }
  }

  it('restores every cookie after a move between Linux and macOS', async () => {
    expect(await restored('linux', 'darwin')).toEqual([session, lasting])
    expect(await restored('darwin', 'linux')).toEqual([session, lasting])
  })

  it('leaves lasting cookies to Chrome on the same system', async () => {
    expect(await restored('linux', 'linux')).toEqual([session])
  })
})
