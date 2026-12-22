// Patchright Chromium session manager for Cairn's cairn_browser MCP server.
// - Persistent encrypted profile synced via Cairn's private run channel.
// - No console log capture (Patchright disables Console.enable).
// - Automatic CAPTCHA / human-verification detection and click refusal.
// - Direct Cairn secret reference injection without exposing plaintext to the model.

import { randomUUID } from 'node:crypto'
import {
  access,
  chmod,
  constants as fsConstants,
  mkdir,
  mkdtemp,
  statfs,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { inspectPageCaptcha, isCaptchaSelector } from './captcha.mjs'
import {
  heartbeatProfileLease,
  packProfileDirectory,
  pullProfile,
  pushProfile,
  releaseProfileLease,
  unpackProfileArchive,
  wipeProfileDirectory,
} from './profile.mjs'
import {
  assertSafeNavigationUrl,
  sanitizeUrl,
  SecretRedactor,
} from './redaction.mjs'
import { readSecretReference } from './secret-bridge.mjs'

const MAX_NETWORK_ENTRIES = 200
const MAX_PAGE_ERRORS = 100
const DEFAULT_TIMEOUT_MS = 15000

async function loadPatchright() {
  const mod = await import('patchright')
  return mod.chromium ?? mod.default?.chromium
}

function shouldDisableSandbox() {
  if (process.env.CAIRN_BROWSER_NO_SANDBOX === '1')
    return true
  if (process.env.CAIRN_BROWSER_NO_SANDBOX === '0')
    return false
  // Root inside a container/microVM cannot use the Chromium userns/SUID sandbox.
  return typeof process.getuid === 'function' && process.getuid() === 0
}

function isSandboxLaunchError(error) {
  const message = String(error?.message || error || '')
  return /no usable sandbox|suid sandbox|user namespace|apparmor|setuid|zygote|operation not permitted|eperm|clone/i.test(message)
}

function buildLaunchOptions(noSandbox) {
  const launchOptions = {
    headless: true,
    acceptDownloads: false,
    viewport: { width: 1280, height: 800 },
    args: [
      '--disable-blink-features=AutomationControlled',
      '--disable-dev-shm-usage',
      '--password-store=basic',
    ],
  }
  if (noSandbox) {
    launchOptions.chromiumSandbox = false
    launchOptions.args.push('--no-sandbox', '--disable-setuid-sandbox')
  }
  else {
    launchOptions.chromiumSandbox = true
  }

  return launchOptions
}

async function launchPersistentContextWithFallback(chromium, userDataDir) {
  const disableSandbox = shouldDisableSandbox()
  try {
    return await chromium.launchPersistentContext(userDataDir, buildLaunchOptions(disableSandbox))
  }
  catch (error) {
    if (!disableSandbox && process.env.CAIRN_BROWSER_NO_SANDBOX !== '0' && isSandboxLaunchError(error)) {
      // Inside Cairn's microVM or native enclave isolation, hosts without SUID sandbox
      // or unprivileged userns (e.g. Ubuntu 24.04 AppArmor) require disabling Chromium's
      // inner sandbox.
      return await chromium.launchPersistentContext(userDataDir, buildLaunchOptions(true))
    }

    throw error
  }
}

// Linux kernel superblock magic values for RAM-backed filesystems (tmpfs, ramfs).
const MEMORY_FS_MAGICS = new Set([0x01021994, 0x858458F6])

export async function resolveVolatileProfileRoot(options = {}) {
  if (typeof options.volatileRoot === 'string' && options.volatileRoot.length > 0)
    return options.volatileRoot

  const platform = options.platform || process.platform
  const checkAccess = options.access || access
  const checkStatfs = options.statfs || statfs
  const candidates = platform === 'linux' ? ['/dev/shm', os.tmpdir()] : [os.tmpdir()]

  if (platform === 'linux') {
    for (const candidate of candidates) {
      try {
        await checkAccess(candidate, fsConstants.W_OK | fsConstants.X_OK)
        const fsInfo = await checkStatfs(candidate)
        if (MEMORY_FS_MAGICS.has(Number(fsInfo?.type)))
          return candidate
      }
      catch {
        // Try next candidate.
      }
    }

    throw new Error(
      'Refusing to open browser profile: no writable memory-backed (tmpfs/ramfs) directory is available at /dev/shm or tmpdir, so decrypted browser storage will not be written to persistent disk.',
    )
  }

  return os.tmpdir()
}

export class BrowserSession {
  constructor(options = {}) {
    this.loadChromium = options.loadChromium || loadPatchright
    this.syncEnabled = options.syncEnabled ?? true
    this.volatileRoot = options.volatileRoot || null
    this.profileOps = options.profileOps || {
      pullProfile,
      pushProfile,
      heartbeatProfileLease,
      releaseProfileLease,
    }
    this.readSecret = options.readSecret || readSecretReference
    this.redactor = new SecretRedactor()

    this.context = null
    this.activePage = null
    this.userDataDir = null
    this.tempBase = null
    this.leaseId = null
    this.profileRevision = null
    this.dirty = false
    this.network = []
    this.pageErrors = []
    this.attachedPages = new WeakSet()
    this.snapshotRefs = new Map()
    this.closing = null
  }

  async terminateRevokedSession() {
    const context = this.context
    const tempBase = this.tempBase
    this.context = null
    this.activePage = null
    this.userDataDir = null
    this.tempBase = null
    this.leaseId = null
    this.dirty = false
    this.network = []
    this.pageErrors = []
    this.snapshotRefs.clear()
    if (context)
      await context.close().catch(() => {})
    await wipeProfileDirectory(tempBase)
  }

  async checkAuthority() {
    if (!this.syncEnabled || !this.leaseId)
      return
    const heartbeat = this.profileOps.heartbeatProfileLease
    if (typeof heartbeat !== 'function')
      return
    try {
      await heartbeat({ leaseId: this.leaseId })
    }
    catch (error) {
      await this.terminateRevokedSession()
      throw error
    }
  }

  async requireNoCaptchaGate(page) {
    const captcha = await inspectPageCaptcha(page, { failClosed: true })
    if (captcha)
      throw new Error(`${captcha.reason} ${captcha.directive}`)
  }

  async ensureOpen() {
    if (this.context) {
      await this.checkAuthority()
      const remaining = this.context.pages().filter(candidate => !candidate.isClosed())
      if (remaining.length > 0) {
        if (!this.activePage || this.activePage.isClosed())
          this.activePage = remaining[remaining.length - 1]
        return this.activePage
      }

      try {
        const freshPage = await this.context.newPage()
        this.attachPage(freshPage)
        this.activePage = freshPage
        return this.activePage
      }
      catch {
        // Chromium may have closed the persistent context when the last tab closed.
        this.context = null
        this.activePage = null
      }
    }

    // Reopen existing local profile dir if a previous context closed without releasing the lease.
    if (this.userDataDir && this.tempBase) {
      await this.checkAuthority()
      try {
        const chromium = await this.loadChromium()
        const context = await launchPersistentContextWithFallback(chromium, this.userDataDir)
        context.setDefaultTimeout(DEFAULT_TIMEOUT_MS)
        await this.installPageErrorHook(context)
        this.context = context
        context.on('page', page => this.attachPage(page))
        for (const page of context.pages())
          this.attachPage(page)
        this.activePage = context.pages()[0] || await context.newPage()
        this.attachPage(this.activePage)
        return this.activePage
      }
      catch (error) {
        if (this.leaseId && this.syncEnabled)
          await this.profileOps.releaseProfileLease({ leaseId: this.leaseId }).catch(() => {})
        await wipeProfileDirectory(this.tempBase)
        this.tempBase = null
        this.userDataDir = null
        this.leaseId = null
        throw error
      }
    }

    const tempRoot = await resolveVolatileProfileRoot({ volatileRoot: this.volatileRoot })
    const tempBase = await mkdtemp(path.join(tempRoot, 'cairn-browser-profile-'))
    await chmod(tempBase, 0o700)
    const userDataDir = path.join(tempBase, 'profile')
    await mkdir(userDataDir, { recursive: true, mode: 0o700 })
    await chmod(userDataDir, 0o700)

    let pulled = { leaseId: null, revision: null, archive: null }
    try {
      if (this.syncEnabled) {
        pulled = await this.profileOps.pullProfile()
        if (pulled.archive)
          await unpackProfileArchive(pulled.archive, userDataDir)
      }

      const chromium = await this.loadChromium()
      const context = await launchPersistentContextWithFallback(chromium, userDataDir)
      context.setDefaultTimeout(DEFAULT_TIMEOUT_MS)
      await this.installPageErrorHook(context)

      this.userDataDir = userDataDir
      this.tempBase = tempBase
      this.leaseId = pulled.leaseId
      this.profileRevision = pulled.revision
      this.context = context

      context.on('page', page => this.attachPage(page))
      for (const page of context.pages())
        this.attachPage(page)

      this.activePage = context.pages()[0] || await context.newPage()
      this.attachPage(this.activePage)
      return this.activePage
    }
    catch (error) {
      if (pulled.leaseId && this.syncEnabled)
        await this.profileOps.releaseProfileLease({ leaseId: pulled.leaseId })
      await wipeProfileDirectory(tempBase)
      throw error
    }
  }

  async installPageErrorHook(context) {
    // Patchright disables Runtime.enable and Console.enable and runs page.evaluate
    // in an isolated world to avoid CDP detection, so CDP Runtime.exceptionThrown
    // does not fire. Capture uncaught window errors and unhandled rejections via a
    // bounded DOM attribute that is drained and removed on read without touching
    // console APIs, cookies, or web storage.
    if (typeof context?.addInitScript !== 'function')
      return
    await context.addInitScript(() => {
      const attr = 'data-cairn-page-errors'
      const push = (message) => {
        const root = document.documentElement
        if (!root)
          return
        let items = []
        try {
          const existing = root.getAttribute(attr)
          if (existing)
            items = JSON.parse(existing)
          if (!Array.isArray(items))
            items = []
        }
        catch {
          items = []
        }

        if (items.length >= 50)
          items.shift()
        items.push({
          timestamp: Date.now(),
          message: String(message || 'Page error').slice(0, 500),
        })
        root.setAttribute(attr, JSON.stringify(items))
      }

      globalThis.addEventListener('error', (event) => {
        push(event?.error?.message || event?.message || 'Uncaught error')
      })
      globalThis.addEventListener('unhandledrejection', (event) => {
        const reason = event?.reason
        push(reason?.message || String(reason || 'Unhandled promise rejection'))
      })
    })
  }

  attachPage(page) {
    if (this.attachedPages.has(page))
      return
    this.attachedPages.add(page)

    // Intentionally do NOT listen to 'console': Patchright omits Console.enable.
    page.on('pageerror', (error) => {
      const message = this.redactor.redactString(String(error?.message || error || 'Page error'))
      this.pageErrors.push({
        timestamp: Date.now(),
        url: sanitizeUrl(page.url()),
        message: message.slice(0, 1000),
      })
      if (this.pageErrors.length > MAX_PAGE_ERRORS)
        this.pageErrors.splice(0, this.pageErrors.length - MAX_PAGE_ERRORS)
    })

    page.on('response', (response) => {
      const request = response.request()
      this.recordNetwork({
        timestamp: Date.now(),
        method: request.method(),
        url: sanitizeUrl(response.url()),
        status: response.status(),
        resourceType: request.resourceType(),
        failed: response.status() >= 400,
        failure: null,
      })
    })

    page.on('requestfailed', (request) => {
      this.recordNetwork({
        timestamp: Date.now(),
        method: request.method(),
        url: sanitizeUrl(request.url()),
        status: null,
        resourceType: request.resourceType(),
        failed: true,
        failure: this.redactor.redactString(request.failure()?.errorText || 'request failed'),
      })
    })

    page.on('close', () => {
      if (this.activePage === page && this.context) {
        const remaining = this.context.pages().filter(candidate => !candidate.isClosed())
        this.activePage = remaining[remaining.length - 1] || null
      }
    })
  }

  recordNetwork(entry) {
    this.network.push(entry)
    if (this.network.length > MAX_NETWORK_ENTRIES)
      this.network.splice(0, this.network.length - MAX_NETWORK_ENTRIES)
  }

  ensureActivePage() {
    if (!this.context)
      throw new Error('Browser session is not open.')
    if (!this.activePage || this.activePage.isClosed()) {
      const remaining = this.context.pages().filter(candidate => !candidate.isClosed())
      this.activePage = remaining[remaining.length - 1] || null
    }

    if (!this.activePage)
      throw new Error('All browser tabs were closed.')
    return this.activePage
  }

  resolveLocator(page, { ref, selector }) {
    if (ref && selector)
      throw new Error('Provide either ref or selector, not both.')
    if (!ref && !selector)
      throw new Error('Provide a snapshot ref (e.g. "@e1") or a CSS selector.')
    if (selector) {
      if (isCaptchaSelector(selector))
        throw new Error('Interacting with CAPTCHA or human-verification widgets is forbidden. Ask the user via cairn_workspace.ask_questions.')
      return page.locator(selector).first()
    }

    const target = this.snapshotRefs.get(ref)
    if (!target)
      throw new Error(`Unknown snapshot reference ${ref}. Call browser_snapshot first.`)
    if (target.isCaptcha)
      throw new Error('Interacting with CAPTCHA or human-verification widgets is forbidden. Ask the user via cairn_workspace.ask_questions.')
    return page.locator(`[data-cairn-ref="${ref}"]`).first()
  }

  async navigate({ url, waitUntil = 'domcontentloaded', timeoutMs = 30000 }) {
    const safeUrl = assertSafeNavigationUrl(url)
    const page = await this.ensureOpen()
    this.dirty = true
    const response = await page.goto(safeUrl, { waitUntil, timeout: timeoutMs })
    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      url: sanitizeUrl(page.url()),
      title: await page.title().catch(() => ''),
      status: response ? response.status() : null,
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async snapshot({ maxLength = 12000, includeHidden = false } = {}) {
    const page = await this.ensureOpen()
    const captcha = await inspectPageCaptcha(page)
    const raw = await page.evaluate(({ maxLength: textLimit, includeHidden: showHidden }) => {
      const captchaWords = ['captcha', 'turnstile', 'recaptcha', 'hcaptcha', 'altcha', 'arkose']
      for (const old of document.querySelectorAll('[data-cairn-ref]'))
        old.removeAttribute('data-cairn-ref')

      const interactiveSelector = 'a[href], button, input, select, textarea, [role="button"], [role="link"], [role="checkbox"], [role="radio"], [role="tab"], [role="menuitem"], [contenteditable="true"]'
      const nodes = [...document.querySelectorAll(interactiveSelector)]
      const elements = []
      let index = 0

      for (const el of nodes) {
        if (elements.length >= 200)
          break
        const style = window.getComputedStyle(el)
        const rect = el.getBoundingClientRect()
        const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0)
        if (!showHidden && !visible)
          continue

        index += 1
        const ref = `@e${index}`
        el.setAttribute('data-cairn-ref', ref)

        const tag = el.tagName.toLowerCase()
        const type = (el.getAttribute('type') || '').toLowerCase()
        const id = el.getAttribute('id') || ''
        const name = el.getAttribute('name') || ''
        const className = typeof el.className === 'string' ? el.className : ''
        const labelText = el.getAttribute('aria-label')
          || (id ? document.querySelector(`label[for="${CSS.escape(id)}"]`)?.textContent?.trim() : '')
          || el.getAttribute('placeholder')
          || el.textContent?.trim()
          || el.getAttribute('title')
          || ''

        const signature = `${id} ${name} ${className} ${labelText}`.toLowerCase()
        const isCaptcha = captchaWords.some(word => signature.includes(word))

        const isSensitiveInput = (() => {
          if (tag !== 'input' && tag !== 'textarea')
            return false
          if (type === 'password')
            return true
          const ac = (el.getAttribute('autocomplete') || '').toLowerCase()
          if (
            ac.includes('one-time-code')
            || ac.includes('password')
            || ac.includes('cc-csc')
            || ac.includes('cc-number')
          ) {
            return true
          }

          const sensitiveRe = /\b(?:otp|totp|2fa|mfa|pin|cvv|cvc|pass(?:word|wd|code)?|secret|token)\b|one[-_\s]?time[-_\s]?code|verification[-_\s]?code|security[-_\s]?code|auth(?:entication)?[-_\s]?code|code\s+de\s+v[ée]rification|code\s+de\s+s[ée]curit[ée]/i
          if (sensitiveRe.test(signature))
            return true
          const maxLenAttr = el.getAttribute('maxlength')
          if (maxLenAttr === '1') {
            const inputMode = (el.getAttribute('inputmode') || '').toLowerCase()
            const pattern = el.getAttribute('pattern') || ''
            if (inputMode === 'numeric' || type === 'tel' || type === 'number' || /0-9|\\d/.test(pattern))
              return true
            const group = el.closest('fieldset, [role="group"], form, div, section')
            if (group) {
              const singleInputs = group.querySelectorAll('input[maxlength="1"]').length
              if (singleInputs >= 4)
                return true
              const groupMeta = `${group.id || ''} ${typeof group.className === 'string' ? group.className : ''} ${group.getAttribute('aria-label') || ''}`
              if (sensitiveRe.test(groupMeta) || /\b(?:code|verif|auth|digit)\b/i.test(groupMeta))
                return true
            }
          }

          return false
        })()

        const entry = {
          ref,
          tag,
          role: el.getAttribute('role') || undefined,
          type: type || undefined,
          name: name || undefined,
          label: labelText.slice(0, 160) || undefined,
          disabled: Boolean(el.disabled) || undefined,
          isCaptcha: isCaptcha || undefined,
          isSensitive: isSensitiveInput || undefined,
        }
        if (tag === 'input' || tag === 'textarea' || tag === 'select') {
          if (isSensitiveInput)
            entry.value = el.value ? '[REDACTED]' : ''
          else if (type === 'checkbox' || type === 'radio')
            entry.checked = Boolean(el.checked)
          else
            entry.value = String(el.value || '').slice(0, 200)
        }

        if (tag === 'a')
          entry.href = el.getAttribute('href')?.slice(0, 300) || undefined
        elements.push(entry)
      }

      const text = (document.body?.textContent || '').replace(/\n{3,}/g, '\n\n').slice(0, textLimit)
      return {
        title: document.title || '',
        elements,
        text,
      }
    }, { maxLength, includeHidden })

    this.snapshotRefs.clear()
    for (const element of raw.elements)
      this.snapshotRefs.set(element.ref, { isCaptcha: Boolean(element.isCaptcha), type: element.type || '' })

    return this.redactor.redactValue({
      url: sanitizeUrl(page.url()),
      title: raw.title,
      elements: raw.elements,
      text: raw.text,
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async inspectTarget(locator, timeoutMs = DEFAULT_TIMEOUT_MS) {
    return locator.evaluate((el) => {
      const tag = String(el.tagName || '').toLowerCase()
      const type = String(el.type || el.getAttribute?.('type') || '').toLowerCase()
      const classAttr = el.getAttribute?.('class') || ''
      const id = el.id || ''
      const labelText = el.getAttribute?.('aria-label')
        || (id ? document.querySelector(`label[for="${CSS.escape(id)}"]`)?.textContent?.trim() : '')
        || el.getAttribute?.('placeholder')
        || el.getAttribute?.('title')
        || ''
      const check = `${id} ${classAttr} ${el.getAttribute?.('name') || ''} ${labelText}`.toLowerCase()
      const isCaptcha = ['captcha', 'turnstile', 'recaptcha', 'hcaptcha', 'altcha', 'arkose'].some(word => check.includes(word))
        || Boolean(el.closest?.('.cf-turnstile, .g-recaptcha, .h-captcha, altcha-widget, #challenge-running, #challenge-stage, [data-captcha], [data-sitekey]'))

      let isSensitive = type === 'password'
      if (!isSensitive && (tag === 'input' || tag === 'textarea')) {
        const ac = String(el.getAttribute?.('autocomplete') || '').toLowerCase()
        const sensitiveRe = /\b(?:otp|totp|2fa|mfa|pin|cvv|cvc|pass(?:word|wd|code)?|secret|token)\b|one[-_\s]?time[-_\s]?code|verification[-_\s]?code|security[-_\s]?code|auth(?:entication)?[-_\s]?code|code\s+de\s+v[ée]rification|code\s+de\s+s[ée]curit[ée]/i
        if (
          ac.includes('one-time-code')
          || ac.includes('password')
          || ac.includes('cc-csc')
          || ac.includes('cc-number')
          || sensitiveRe.test(check)
        ) {
          isSensitive = true
        }
        else if (el.getAttribute?.('maxlength') === '1') {
          const inputMode = String(el.getAttribute?.('inputmode') || '').toLowerCase()
          const pattern = el.getAttribute?.('pattern') || ''
          if (inputMode === 'numeric' || type === 'tel' || type === 'number' || /0-9|\\d/.test(pattern)) {
            isSensitive = true
          }
          else {
            const group = el.closest?.('fieldset, [role="group"], form, div, section')
            if (group) {
              const singleInputs = group.querySelectorAll('input[maxlength="1"]').length
              const groupMeta = `${group.id || ''} ${typeof group.className === 'string' ? group.className : ''} ${group.getAttribute?.('aria-label') || ''}`
              if (singleInputs >= 4 || sensitiveRe.test(groupMeta) || /\b(?:code|verif|auth|digit)\b/i.test(groupMeta))
                isSensitive = true
            }
          }
        }
      }

      return { isPassword: type === 'password', isSensitive, isCaptcha }
    }, undefined, { timeout: timeoutMs })
  }

  async click({ ref, selector, timeoutMs = DEFAULT_TIMEOUT_MS }) {
    const page = await this.ensureOpen()
    await this.requireNoCaptchaGate(page)
    const locator = this.resolveLocator(page, { ref, selector })
    const targetInfo = await this.inspectTarget(locator, timeoutMs)
    if (targetInfo.isCaptcha)
      throw new Error('Interacting with CAPTCHA or human-verification widgets is forbidden. Ask the user via cairn_workspace.ask_questions.')

    this.dirty = true
    await locator.click({ timeout: timeoutMs })
    await page.waitForLoadState('domcontentloaded', { timeout: 3000 }).catch(() => {})
    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      url: sanitizeUrl(page.url()),
      title: await page.title().catch(() => ''),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async fill({
    ref,
    selector,
    value,
    submit = false,
    timeoutMs = DEFAULT_TIMEOUT_MS,
  }) {
    const page = await this.ensureOpen()
    await this.requireNoCaptchaGate(page)
    const locator = this.resolveLocator(page, { ref, selector })
    const targetInfo = await this.inspectTarget(locator, timeoutMs)
    if (targetInfo.isCaptcha)
      throw new Error('Interacting with CAPTCHA or human-verification widgets is forbidden. Ask the user via cairn_workspace.ask_questions.')
    if (targetInfo.isPassword || targetInfo.isSensitive)
      throw new Error('Credential, password, OTP, and PIN inputs cannot be filled with browser_fill. Use browser_fill_secret with a Cairn secret reference (for example 1Password op://...).')

    this.dirty = true
    await locator.fill(value, { timeout: timeoutMs })
    if (submit)
      await locator.press('Enter', { timeout: timeoutMs })
    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      url: sanitizeUrl(page.url()),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async fillSecret({
    ref,
    selector,
    plugin = 'onepassword',
    accountId,
    reference,
    submit = false,
    timeoutMs = DEFAULT_TIMEOUT_MS,
  }) {
    const page = await this.ensureOpen()
    await this.requireNoCaptchaGate(page)
    const locator = this.resolveLocator(page, { ref, selector })
    // Verify target existence and reject CAPTCHA elements BEFORE consuming secret quota.
    const targetInfo = await this.inspectTarget(locator, timeoutMs)
    if (targetInfo.isCaptcha)
      throw new Error('Interacting with CAPTCHA or human-verification widgets is forbidden. Ask the user via cairn_workspace.ask_questions.')

    const secretValue = await this.readSecret({ plugin, accountId, reference })
    this.redactor.remember(secretValue)
    this.dirty = true

    try {
      await locator.fill(secretValue, { timeout: timeoutMs })
      if (submit) {
        await locator.press('Enter', { timeout: timeoutMs })
        await page.waitForLoadState('domcontentloaded', { timeout: 5000 }).catch(() => {})
      }
    }
    catch {
      throw new Error('Failed to inject secret into the target form field.')
    }

    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      filled: true,
      target: ref || selector,
      url: sanitizeUrl(page.url()),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async select({
    ref,
    selector,
    value,
    timeoutMs = DEFAULT_TIMEOUT_MS,
  }) {
    const page = await this.ensureOpen()
    await this.requireNoCaptchaGate(page)
    const locator = this.resolveLocator(page, { ref, selector })
    const targetInfo = await this.inspectTarget(locator, timeoutMs)
    if (targetInfo.isCaptcha)
      throw new Error('Interacting with CAPTCHA or human-verification widgets is forbidden. Ask the user via cairn_workspace.ask_questions.')
    this.dirty = true
    await locator.selectOption(value, { timeout: timeoutMs })
    return { ok: true }
  }

  async press({ key }) {
    const page = await this.ensureOpen()
    await this.requireNoCaptchaGate(page)
    this.dirty = true
    await page.keyboard.press(key)
    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      url: sanitizeUrl(page.url()),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async wait({
    selector,
    text,
    urlContains,
    timeoutMs = 10000,
  } = {}) {
    const page = await this.ensureOpen()
    this.dirty = true
    if (selector) {
      await page.locator(selector).first().waitFor({ state: 'visible', timeout: timeoutMs })
    }
    else if (text) {
      await page.getByText(text).first().waitFor({ state: 'visible', timeout: timeoutMs })
    }
    else if (urlContains) {
      await page.waitForURL(url => url.toString().includes(urlContains), { timeout: timeoutMs })
    }
    else {
      await page.waitForTimeout(Math.min(timeoutMs, 5000))
    }

    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      url: sanitizeUrl(page.url()),
      title: await page.title().catch(() => ''),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async history({ action, timeoutMs = 30000 }) {
    const page = await this.ensureOpen()
    this.dirty = true
    if (action === 'back')
      await page.goBack({ waitUntil: 'domcontentloaded', timeout: timeoutMs })
    else if (action === 'forward')
      await page.goForward({ waitUntil: 'domcontentloaded', timeout: timeoutMs })
    else
      await page.reload({ waitUntil: 'domcontentloaded', timeout: timeoutMs })
    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      url: sanitizeUrl(page.url()),
      title: await page.title().catch(() => ''),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async tabs({ action, index }) {
    await this.ensureOpen()
    const pages = this.context.pages().filter(page => !page.isClosed())
    if (action === 'list') {
      const items = await Promise.all(pages.map(async (page, idx) => ({
        index: idx,
        active: page === this.activePage,
        url: sanitizeUrl(page.url()),
        title: await page.title().catch(() => ''),
      })))
      return this.redactor.redactValue({ tabs: items })
    }

    if (action === 'new') {
      const created = await this.context.newPage()
      this.attachPage(created)
      this.activePage = created
      return { ok: true, index: this.context.pages().length - 1 }
    }

    if (typeof index !== 'number' || index < 0 || index >= pages.length)
      throw new Error('Choose a valid tab index.')
    if (action === 'select') {
      this.activePage = pages[index]
      await this.activePage.bringToFront().catch(() => {})
      return this.redactor.redactValue({ ok: true, index, url: sanitizeUrl(this.activePage.url()) })
    }

    if (action === 'close') {
      await pages[index].close()
      const remaining = this.context ? this.context.pages().filter(candidate => !candidate.isClosed()) : []
      this.activePage = remaining[remaining.length - 1] || null
      return { ok: true, remainingTabs: remaining.length }
    }

    throw new Error(`Unknown tabs action: ${action}`)
  }

  async getNetwork({ limit = 50, statusMin, failedOnly = false } = {}) {
    if (this.context)
      await this.checkAuthority()
    let entries = this.network
    if (failedOnly)
      entries = entries.filter(entry => entry.failed)
    if (typeof statusMin === 'number')
      entries = entries.filter(entry => typeof entry.status === 'number' && entry.status >= statusMin)
    return this.redactor.redactValue({
      entries: entries.slice(-Math.min(limit, MAX_NETWORK_ENTRIES)),
      totalCaptured: this.network.length,
    })
  }

  async getPageErrors({ limit = 50, clear = false } = {}) {
    if (this.context) {
      await this.checkAuthority()
      for (const page of this.context.pages()) {
        if (typeof page.isClosed === 'function' && page.isClosed())
          continue
        if (typeof page.evaluate !== 'function')
          continue
        try {
          const collected = await page.evaluate(() => {
            const root = document.documentElement
            if (!root)
              return []
            const raw = root.getAttribute('data-cairn-page-errors')
            if (!raw)
              return []
            root.removeAttribute('data-cairn-page-errors')
            try {
              const parsed = JSON.parse(raw)
              return Array.isArray(parsed) ? parsed : []
            }
            catch {
              return []
            }
          })
          if (Array.isArray(collected)) {
            const url = sanitizeUrl(page.url())
            for (const item of collected) {
              this.pageErrors.push({
                timestamp: Number(item?.timestamp) || Date.now(),
                url,
                message: this.redactor.redactString(String(item?.message || 'Page error')),
              })
              if (this.pageErrors.length > MAX_PAGE_ERRORS)
                this.pageErrors.shift()
            }
          }
        }
        catch {
          // Page may be navigating or closed; keep already-collected errors.
        }
      }
    }

    const entries = this.pageErrors.slice(-Math.min(limit, MAX_PAGE_ERRORS))
    if (clear)
      this.pageErrors = []
    return this.redactor.redactValue({
      errors: entries,
      note: 'Patchright disables console capture; only uncaught page errors are collected.',
    })
  }

  async screenshot({ path: targetPath, fullPage = false } = {}) {
    const page = await this.ensureOpen()
    const destination = targetPath
      ? path.resolve(targetPath)
      : path.join(os.tmpdir(), `cairn-screenshot-${Date.now()}-${randomUUID().slice(0, 8)}.png`)
    await mkdir(path.dirname(destination), { recursive: true })
    // Temporarily mask password, OTP, PIN, and remembered-secret inputs while capturing PNGs.
    const secrets = [...this.redactor.secrets]
    const masked = typeof page.evaluate === 'function'
      ? await page.evaluate((knownSecrets) => {
          const restored = []
          const sensitiveRe = /\b(?:otp|totp|2fa|mfa|pin|cvv|cvc|pass(?:word|wd|code)?|secret|token)\b|one[-_\s]?time[-_\s]?code|verification[-_\s]?code|security[-_\s]?code|auth(?:entication)?[-_\s]?code|code\s+de\s+v[ée]rification|code\s+de\s+s[ée]curit[ée]/i
          for (const el of document.querySelectorAll('input, textarea')) {
            const type = String(el.type || el.getAttribute('type') || '').toLowerCase()
            const ac = String(el.getAttribute('autocomplete') || '').toLowerCase()
            const id = el.id || ''
            const label = id ? (document.querySelector(`label[for="${CSS.escape(id)}"]`)?.textContent?.trim() || '') : ''
            const meta = `${el.name || ''} ${id} ${el.getAttribute('aria-label') || ''} ${el.getAttribute('placeholder') || ''} ${label}`
            const val = typeof el.value === 'string' ? el.value : ''
            const hasSecret = val.length > 0 && knownSecrets.some(s => val.includes(s))
            let isSplitCode = false
            if (el.getAttribute('maxlength') === '1') {
              const inputMode = String(el.getAttribute('inputmode') || '').toLowerCase()
              const pattern = el.getAttribute('pattern') || ''
              const group = el.closest('fieldset, [role="group"], form, div, section')
              const singleInputs = group ? group.querySelectorAll('input[maxlength="1"]').length : 0
              const groupMeta = group ? `${group.id || ''} ${typeof group.className === 'string' ? group.className : ''} ${group.getAttribute('aria-label') || ''}` : ''
              isSplitCode = inputMode === 'numeric' || type === 'tel' || type === 'number' || /0-9|\\d/.test(pattern) || singleInputs >= 4 || sensitiveRe.test(groupMeta) || /\b(?:code|verif|auth|digit)\b/i.test(groupMeta)
            }

            if (
              type === 'password'
              || ac.includes('one-time-code')
              || ac.includes('password')
              || ac.includes('cc-csc')
              || ac.includes('cc-number')
              || sensitiveRe.test(meta)
              || isSplitCode
              || hasSecret
            ) {
              const prevColor = el.style.color
              const prevBg = el.style.backgroundColor
              el.style.color = 'transparent'
              el.style.backgroundColor = '#111111'
              restored.push([el, prevColor, prevBg])
            }
          }

          window.__cairnScreenshotRestore = () => {
            for (const [el, prevColor, prevBg] of restored) {
              el.style.color = prevColor
              el.style.backgroundColor = prevBg
            }
          }

          return restored.length
        }, secrets).catch(() => 0)
      : 0
    try {
      await page.screenshot({ path: destination, fullPage, type: 'png' })
    }
    finally {
      if (masked > 0 && typeof page.evaluate === 'function') {
        await page.evaluate(() => {
          if (typeof window.__cairnScreenshotRestore === 'function') {
            window.__cairnScreenshotRestore()
            delete window.__cairnScreenshotRestore
          }
        }).catch(() => {})
      }
    }

    await chmod(destination, 0o600).catch(() => {})
    return this.redactor.redactValue({
      ok: true,
      path: destination,
      url: sanitizeUrl(page.url()),
    })
  }

  async query({
    selector,
    all = false,
    limit = 20,
    attributes = [],
    includeHtml = false,
  }) {
    if (typeof selector !== 'string' || !selector.trim())
      throw new Error('browser_query requires a non-empty CSS selector.')
    const cappedLimit = Math.max(1, Math.min(Number(limit) || 20, 50))
    const requestedAttributes = Array.isArray(attributes)
      ? attributes.filter(name => typeof name === 'string' && name.trim()).slice(0, 20)
      : []
    const page = await this.ensureOpen()
    const raw = await page.evaluate(({
      selector: sel,
      all: matchAll,
      limit: max,
      attributes: attrNames,
      includeHtml: withHtml,
    }) => {
      const nodes = matchAll
        ? Array.from(document.querySelectorAll(sel))
        : (() => {
            const single = document.querySelector(sel)
            return single ? [single] : []
          })()
      const sensitiveRe = /\b(?:otp|totp|2fa|mfa|pin|cvv|cvc|pass(?:word|wd|code)?|secret|token)\b|one[-_\s]?time[-_\s]?code|verification[-_\s]?code|security[-_\s]?code|auth(?:entication)?[-_\s]?code|code\s+de\s+v[ée]rification|code\s+de\s+s[ée]curit[ée]/i
      const isSensitiveNode = (node) => {
        const nodeTag = (node.tagName || '').toLowerCase()
        if (nodeTag !== 'input' && nodeTag !== 'textarea')
          return false
        const nodeType = String(node.type || node.getAttribute?.('type') || '').toLowerCase()
        if (nodeType === 'password')
          return true
        const ac = String(node.getAttribute?.('autocomplete') || '').toLowerCase()
        if (
          ac.includes('one-time-code')
          || ac.includes('password')
          || ac.includes('cc-csc')
          || ac.includes('cc-number')
        ) {
          return true
        }

        const nodeId = node.id || ''
        const label = nodeId ? (document.querySelector(`label[for="${CSS.escape(nodeId)}"]`)?.textContent?.trim() || '') : ''
        const meta = `${nodeId} ${node.getAttribute?.('name') || ''} ${typeof node.className === 'string' ? node.className : ''} ${node.getAttribute?.('aria-label') || ''} ${node.getAttribute?.('placeholder') || ''} ${node.getAttribute?.('title') || ''} ${label}`
        if (sensitiveRe.test(meta))
          return true
        if (node.getAttribute?.('maxlength') === '1') {
          const inputMode = String(node.getAttribute?.('inputmode') || '').toLowerCase()
          const pattern = node.getAttribute?.('pattern') || ''
          if (inputMode === 'numeric' || nodeType === 'tel' || nodeType === 'number' || /0-9|\\d/.test(pattern))
            return true
          const group = node.closest?.('fieldset, [role="group"], form, div, section')
          if (group) {
            const singleInputs = group.querySelectorAll('input[maxlength="1"]').length
            const groupMeta = `${group.id || ''} ${typeof group.className === 'string' ? group.className : ''} ${group.getAttribute?.('aria-label') || ''}`
            if (singleInputs >= 4 || sensitiveRe.test(groupMeta) || /\b(?:code|verif|auth|digit)\b/i.test(groupMeta))
              return true
          }
        }

        return false
      }

      const matches = nodes.slice(0, max).map((el) => {
        const tag = (el.tagName || '').toLowerCase()
        const type = String(el.type || el.getAttribute?.('type') || '').toLowerCase()
        const isSensitive = isSensitiveNode(el)
        const rect = el.getBoundingClientRect ? el.getBoundingClientRect() : null
        const style = window.getComputedStyle ? window.getComputedStyle(el) : null
        const visible = Boolean(
          rect
          && (rect.width > 0 || rect.height > 0)
          && style?.visibility !== 'hidden'
          && style?.display !== 'none',
        )
        const attrs = {}
        for (const attr of attrNames) {
          if (isSensitive && attr.toLowerCase() === 'value')
            continue
          const val = el.getAttribute?.(attr)
          if (val !== null && val !== undefined)
            attrs[attr] = String(val).slice(0, 500)
        }

        const item = {
          tag,
          id: el.id || '',
          role: el.getAttribute?.('role') || '',
          name: (el.getAttribute?.('aria-label') || el.getAttribute?.('name') || '').slice(0, 200),
          text: isSensitive ? '' : (el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 2000),
          visible,
          ...(Object.keys(attrs).length ? { attributes: attrs } : {}),
        }
        if (el.getAttribute?.('href'))
          item.href = el.getAttribute('href').slice(0, 500)
        if ('value' in el && typeof el.value === 'string' && el.value.length > 0)
          item.value = isSensitive ? '[REDACTED]' : el.value.slice(0, 500)
        if (typeof el.checked === 'boolean' && (type === 'checkbox' || type === 'radio'))
          item.checked = el.checked
        if (typeof el.disabled === 'boolean' && el.disabled)
          item.disabled = true
        if (withHtml) {
          const clone = el.cloneNode(true)
          if (clone instanceof Element) {
            const origList = [el, ...el.querySelectorAll('input, textarea')]
            const cloneList = [clone, ...clone.querySelectorAll('input, textarea')]
            for (let idx = 0; idx < origList.length && idx < cloneList.length; idx++) {
              if (isSensitiveNode(origList[idx])) {
                cloneList[idx].removeAttribute('value')
                if ('value' in cloneList[idx])
                  cloneList[idx].value = ''
                if ((cloneList[idx].tagName || '').toLowerCase() === 'textarea')
                  cloneList[idx].textContent = ''
              }
            }

            item.html = (clone.outerHTML || '').slice(0, 2000)
          }
        }

        return item
      })
      return {
        totalCount: nodes.length,
        truncated: nodes.length > max,
        matches,
      }
    }, {
      selector: selector.trim(),
      all: Boolean(all),
      limit: cappedLimit,
      attributes: requestedAttributes,
      includeHtml: Boolean(includeHtml),
    })

    return this.redactor.redactValue({
      url: sanitizeUrl(page.url()),
      title: await page.title().catch(() => ''),
      totalCount: raw.totalCount,
      truncated: raw.truncated,
      matches: raw.matches,
    })
  }

  async saveSession() {
    if (!this.context || !this.userDataDir)
      return { ok: true, saved: false, reason: 'No active browser session.' }
    await this.checkAuthority()
    const currentUrl = this.activePage && !this.activePage.isClosed() ? this.activePage.url() : null
    // Flush Chromium SQLite cookie/storage WAL cleanly by closing the context,
    // packing and uploading, then reopening on the same page.
    await this.context.close().catch(() => {})
    this.context = null
    this.activePage = null
    this.snapshotRefs.clear()

    let persisted = null
    if (this.syncEnabled && this.leaseId) {
      try {
        const archive = await packProfileDirectory(this.userDataDir)
        persisted = await this.profileOps.pushProfile({
          leaseId: this.leaseId,
          archive,
          release: false,
        })
        this.profileRevision = persisted?.revision || this.profileRevision
        this.dirty = false
      }
      catch (error) {
        // Never relaunch Chromium or revisit authenticated URLs after a denied or failed save.
        const leaseId = this.leaseId
        const tempBase = this.tempBase
        this.tempBase = null
        this.userDataDir = null
        this.leaseId = null
        this.dirty = false
        this.network = []
        this.pageErrors = []
        if (leaseId)
          await this.profileOps.releaseProfileLease({ leaseId }).catch(() => {})
        await wipeProfileDirectory(tempBase)
        throw error
      }
    }

    try {
      const chromium = await this.loadChromium()
      this.context = await launchPersistentContextWithFallback(chromium, this.userDataDir)
      this.context.setDefaultTimeout(DEFAULT_TIMEOUT_MS)
      await this.installPageErrorHook(this.context)
      this.context.on('page', page => this.attachPage(page))
      for (const page of this.context.pages())
        this.attachPage(page)
      this.activePage = this.context.pages()[0] || await this.context.newPage()
      this.attachPage(this.activePage)
      if (currentUrl && (currentUrl.startsWith('http://') || currentUrl.startsWith('https://'))) {
        await this.activePage.goto(currentUrl, { waitUntil: 'domcontentloaded' }).catch(() => {})
        // Re-navigating after reopening can rotate session cookies; ensure close() persists them.
        this.dirty = true
      }
    }
    catch (relaunchError) {
      // Never orphan plaintext profile files on disk if reopening fails.
      if (this.leaseId && this.syncEnabled)
        await this.profileOps.releaseProfileLease({ leaseId: this.leaseId }).catch(() => {})
      await wipeProfileDirectory(this.tempBase)
      this.tempBase = null
      this.userDataDir = null
      this.leaseId = null
      throw relaunchError
    }

    return {
      ok: true,
      saved: Boolean(persisted),
      revision: this.profileRevision,
    }
  }

  async close() {
    if (this.closing)
      return this.closing
    this.closing = (async () => {
      const context = this.context
      const userDataDir = this.userDataDir
      const tempBase = this.tempBase
      const leaseId = this.leaseId
      const dirty = this.dirty
      this.context = null
      this.activePage = null
      this.userDataDir = null
      this.tempBase = null
      this.leaseId = null
      this.snapshotRefs.clear()

      let saved = false
      try {
        if (context)
          await context.close().catch(() => {})
        if (this.syncEnabled && leaseId) {
          if (dirty && userDataDir) {
            try {
              const archive = await packProfileDirectory(userDataDir)
              const persisted = await this.profileOps.pushProfile({
                leaseId,
                archive,
                release: true,
              })
              this.profileRevision = persisted?.revision || this.profileRevision
              saved = true
            }
            catch (error) {
              // Always release the manager's exclusive lease if packing or uploading fails.
              await this.profileOps.releaseProfileLease({ leaseId }).catch(() => {})
              throw error
            }
          }
          else {
            await this.profileOps.releaseProfileLease({ leaseId })
          }
        }
      }
      finally {
        await wipeProfileDirectory(tempBase)
        this.closing = null
      }

      return { ok: true, saved, revision: this.profileRevision }
    })()
    return this.closing
  }
}
