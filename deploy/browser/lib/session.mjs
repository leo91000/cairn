// Patchright Google Chrome session manager for Cairn's cairn_browser MCP server.
// - Persistent encrypted profile synced via Cairn's private run channel.
// - No console log capture (Patchright disables Console.enable).
// - Automatic CAPTCHA / human-verification detection reported to the agent so it can solve challenges.
// - browser_fill types plain text, or a secret (1Password reference or local file)
//   read and typed without exposing it to the model.

import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import {
  access,
  chmod,
  constants as fsConstants,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  stat,
  statfs,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { inspectPageCaptcha } from './captcha.mjs'
import {
  browserEnvironment,
  CHROME_EXECUTABLE,
  SCREEN,
  startVirtualDisplay,
  writeChromePreferences,
} from './display.mjs'
import {
  createDownloadStaging,
  MAX_DOWNLOAD_BYTES,
  MAX_DOWNLOAD_DURATION_MS,
  readSecretFile,
  removeDirectory,
  reserveUniquePath,
  resolveDownloadDirectory,
  sanitizeFileName,
  stageUploadFiles,
  validateUploadPaths,
} from './files.mjs'
import { closeRefusedBrowser, graphicsChoices, requireGraphicsCard } from './graphics.mjs'
import {
  heartbeatProfileLease,
  packProfileDirectory,
  pullProfile,
  pushProfile,
  readApprovedSecret,
  releaseProfileLease,
  unpackProfileArchive,
  waitForProfileFlush,
  wipeProfileDirectory,
} from './profile.mjs'
import {
  assertSafeNavigationUrl,
  sanitizeUrl,
  sanitizeUrlsInText,
  SecretRedactor,
} from './redaction.mjs'
import { readSecretReference } from './secret-bridge.mjs'

const MAX_NETWORK_ENTRIES = 200
const MAX_PAGE_ERRORS = 100
const MAX_SNAPSHOT_ELEMENTS = 200
const MAX_SNAPSHOT_FRAMES = 20
const FRAME_EVALUATION_TIMEOUT_MS = 1000
const MAX_FRAME_LABEL_LENGTH = 80
const MIN_FRAME_TEXT_LENGTH = 80
const SCREENSHOT_MASK_TIMEOUT_MS = 10000
const FRAME_DETACHED_ERROR_RE = /frame was detached|frame has been detached|frame got detached|execution context was destroyed|cannot find context with specified id|target page, context or browser has been closed|target closed/i
const DEFAULT_TIMEOUT_MS = 15000
const DEFAULT_EVALUATE_TIMEOUT_MS = 10000
const MAX_EVALUATE_TIMEOUT_MS = 60000
const DEFAULT_EVALUATE_MAX_LENGTH = 20000
const MAX_EVALUATE_MAX_LENGTH = 200000
const MAX_EVALUATE_SOURCE_LENGTH = 20000
// Upper bound on the JSON copied out of the page before masking and truncation.
const MAX_EVALUATE_TRANSFER_LENGTH = 4 * 1024 * 1024
// How long an action waits for downloads it started before reporting them in progress.
const ACTION_DOWNLOAD_WAIT_MS = 60000
const MAX_DOWNLOAD_WAIT_MS = 300000
const MAX_DOWNLOAD_RECORDS = 100
const CLOSE_DOWNLOAD_WAIT_MS = 30000
const DEVTOOLS_READY_TIMEOUT_MS = 2000
const EMBEDDED_PDF_SCAN_TIMEOUT_MS = 500
const EMBEDDED_PDF_DOWNLOAD_TIMEOUT_MS = 2000
const MAX_EMBEDDED_PDFS = 20
const DOWNLOAD_ERROR_RE = /Download is starting|net::ERR_ABORTED/i
const PAGE_CLOSED_ERROR_RE = /Target (?:page, context or browser )?(?:has been )?closed|has been closed|Execution context was destroyed|frame was detached|Navigation failed because page was closed/i

function sanitizeHref(rawHref, baseUrl) {
  if (typeof rawHref !== 'string' || !rawHref)
    return rawHref
  try {
    const resolved = new URL(rawHref, baseUrl)
    return sanitizeUrl(resolved.toString())
  }
  catch {
    return rawHref.split(/[?#;]/)[0]
  }
}

function isPdf(response) {
  return String(response.headers?.()['content-type'] || '').toLowerCase().includes('application/pdf')
}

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

function isSandboxLaunchError(error, graphics) {
  const message = String(error?.message || error || '')
  // The message carries Chrome's log, where a graphics driver may also report a refused
  // operation. Such a card is given up, never tried again without the sandbox.
  if (graphics.args.length > 0)
    return /no usable sandbox|suid sandbox|new namespace|user namespace/i.test(message)
  return /no usable sandbox|suid sandbox|user namespace|apparmor|setuid|zygote|operation not permitted|eperm|clone/i.test(message)
}

function buildLaunchOptions(noSandbox, downloadsPath, display, graphics) {
  return {
    headless: !display,
    executablePath: CHROME_EXECUTABLE,
    acceptDownloads: true,
    ...(downloadsPath ? { downloadsPath } : {}),
    // The page fills Chrome's own window instead of emulating a screen size.
    viewport: null,
    env: { ...(display ? display.env : browserEnvironment(process.env)), ...graphics.env },
    chromiumSandbox: !noSandbox,
    ...(graphics.timeout ? { timeout: graphics.timeout } : {}),
    // Patchright already passes the switches it needs. Every extra switch makes this
    // Chrome less ordinary, so keep only what Cairn depends on.
    args: [
      // The encrypted profile moves between machines: a desktop keyring would make its
      // cookies unreadable elsewhere.
      '--password-store=basic',
      // A headless browser is silent; one with a window would play on the machine's speakers.
      '--mute-audio',
      // The profile places a real window; a headless one ignores it.
      ...(display ? [] : [`--window-size=${SCREEN.width},${SCREEN.height}`]),
      ...graphics.args,
    ],
  }
}

async function launchPersistentContextWithFallback(chromium, userDataDir, downloadsPath, display, graphics) {
  const disableSandbox = shouldDisableSandbox()
  try {
    return await chromium.launchPersistentContext(userDataDir, buildLaunchOptions(disableSandbox, downloadsPath, display, graphics))
  }
  catch (error) {
    if (!disableSandbox && process.env.CAIRN_BROWSER_NO_SANDBOX !== '0' && isSandboxLaunchError(error, graphics)) {
      // Inside Cairn's microVM or native enclave isolation, hosts without SUID sandbox
      // or unprivileged userns (e.g. Ubuntu 24.04 AppArmor) require disabling Chromium's
      // inner sandbox.
      return await chromium.launchPersistentContext(userDataDir, buildLaunchOptions(true, downloadsPath, display, graphics))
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

// Chromium drops cookies without an expiry when it closes, which signs agents out of
// sites at every save or restart. They are kept in the encrypted profile beside the
// Cookies database and restored after launch.
const SESSION_COOKIES_FILE = 'cairn-session-cookies.json'
const MAX_SESSION_COOKIES = 2000

async function saveSessionCookies(context, userDataDir) {
  if (!context || !userDataDir || typeof context.cookies !== 'function')
    return
  const file = path.join(userDataDir, SESSION_COOKIES_FILE)
  try {
    const cookies = (await context.cookies()).filter(cookie => cookie.expires === -1).slice(0, MAX_SESSION_COOKIES)
    if (cookies.length === 0)
      await rm(file, { force: true })
    else
      await writeFile(file, JSON.stringify(cookies), { mode: 0o600 })
  }
  catch {
    // A closed context keeps the cookies saved at the previous save.
  }
}

async function closeContextAndFlush(context, userDataDir) {
  await saveSessionCookies(context, userDataDir)
  for (const openPage of context.pages()) {
    if (typeof openPage.isClosed === 'function' && !openPage.isClosed() && typeof openPage.close === 'function')
      await openPage.close().catch(() => {})
  }

  await context.close().catch(() => {})
  await waitForProfileFlush(userDataDir)
}

async function restoreSessionCookies(context, userDataDir) {
  if (!context || !userDataDir || typeof context.addCookies !== 'function')
    return
  let cookies
  try {
    cookies = JSON.parse(await readFile(path.join(userDataDir, SESSION_COOKIES_FILE), 'utf8'))
  }
  catch {
    return
  }

  if (!Array.isArray(cookies))
    return
  const valid = cookies.filter(cookie => cookie && typeof cookie.name === 'string' && typeof cookie.value === 'string' && typeof cookie.domain === 'string' && typeof cookie.path === 'string').slice(0, MAX_SESSION_COOKIES)
  for (const cookie of valid)
    await context.addCookies([{ ...cookie, expires: -1 }]).catch(() => {})
}

function isDetachedFrameError(error) {
  return FRAME_DETACHED_ERROR_RE.test(String(error?.message || error || ''))
}

function sleep(ms) {
  return new Promise(resolve => setTimeout(resolve, Math.max(1, ms)))
}

// Splits a budget so small needs are met in full and larger ones share the rest evenly.
export function fairShares(needs, budget) {
  const shares = needs.map(() => 0)
  const smallestFirst = needs.map((need, index) => ({ need, index })).filter(entry => entry.need > 0).sort((a, b) => a.need - b.need)
  let remaining = Math.max(0, budget)
  for (const [position, { need, index }] of smallestFirst.entries()) {
    shares[index] = Math.min(need, Math.floor(remaining / (smallestFirst.length - position)))
    remaining -= shares[index]
  }

  return shares
}

// Splits a text budget between frames. Every funded frame gets its label and some content:
// a label alone would spend the budget and tell the agent nothing. Shares include the label.
export function shareFrameText(frames, budget) {
  const floors = frames.map(({ labelLength, textLength }) => textLength > 0 ? labelLength + Math.min(textLength, MIN_FRAME_TEXT_LENGTH) : 0)
  let remaining = Math.max(0, budget)
  const funded = floors.map((floor) => {
    if (floor === 0 || floor > remaining)
      return false
    remaining -= floor
    return true
  })
  const extras = fairShares(frames.map(({ labelLength, textLength }, index) => funded[index] ? labelLength + textLength - floors[index] : 0), remaining)
  return floors.map((floor, index) => funded[index] ? floor + extras[index] : 0)
}

// Elements carry the full frame URL; the text label only has to tell frames apart.
function frameTextLabel(frameUrl) {
  return `[frame ${frameUrl.split(/[?#]/)[0].slice(0, MAX_FRAME_LABEL_LENGTH)}]\n`
}

function withTimeout(promise, ms, label = 'operation') {
  let timer
  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${label} timed out after ${ms}ms.`)), ms)
    }),
  ]).finally(() => clearTimeout(timer))
}

function sanitizeFrameUrl(rawUrl) {
  if (typeof rawUrl !== 'string')
    return ''
  const raw = rawUrl.trim()
  if (!raw)
    return ''
  const lower = raw.toLowerCase()
  if (lower.startsWith('data:'))
    return 'data:'
  if (lower.startsWith('blob:'))
    return 'blob:'
  return sanitizeUrl(raw).slice(0, 300)
}

function snapshotFrame(target, {
  maxLength,
  includeHidden,
  knownSecrets,
  refStart = 0,
  maxElements = MAX_SNAPSHOT_ELEMENTS,
  measureOnly = false,
}) {
  return target.evaluate(({
    maxLength: textLimit,
    includeHidden: showHidden,
    knownSecrets: secrets,
    refStart: firstRef,
    maxElements: elementLimit,
    measureOnly: measure,
  }) => {
    let truncated = false
    const captchaWords = ['captcha', 'turnstile', 'recaptcha', 'hcaptcha', 'altcha', 'arkose']
    const splitWords = input => String(input || '').replace(/([a-z0-9])([A-Z])/g, '$1 $2').replace(/[_.]+/g, ' ')
    const redactFull = (input) => {
      let out = String(input || '')
      for (const secret of secrets) {
        if (secret && secret.length >= 3 && out.includes(secret))
          out = out.split(secret).join('[REDACTED]')
      }

      return out
    }

    const interactiveSelector = 'a[href], button, input, select, textarea, [role="button"], [role="link"], [role="checkbox"], [role="radio"], [role="tab"], [role="menuitem"], [contenteditable="true"]'
    const isVisibleElement = (el) => {
      const style = window.getComputedStyle(el)
      const rect = el.getBoundingClientRect()
      return style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0)
    }

    const readVisibleText = () => {
      // Collect ONLY visible text nodes, excluding scripts, styles, hidden subtrees, and secret fields.
      const ignoredTags = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE'])
      const chunks = []
      let collected = 0
      const cap = Math.max(textLimit * 2, 16000)
      if (document.body && typeof document.createTreeWalker === 'function') {
        const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT)
        while (collected < cap) {
          const textNode = walker.nextNode()
          if (!textNode)
            break
          let ancestor = textNode.parentElement
          let skip = !ancestor
          while (ancestor && !skip) {
            if (
              ignoredTags.has(ancestor.tagName)
              || ancestor.hidden
              || ancestor.getAttribute?.('data-cairn-secret') === '1'
              || ancestor.tagName === 'TEXTAREA'
            ) {
              skip = true
              break
            }

            const aStyle = window.getComputedStyle(ancestor)
            if (aStyle.display === 'none' || aStyle.visibility === 'hidden') {
              skip = true
              break
            }

            ancestor = ancestor.parentElement
          }

          if (skip)
            continue
          const piece = (textNode.textContent || '').trim()
          if (!piece)
            continue
          chunks.push(piece)
          collected += piece.length + 1
        }
      }

      return {
        text: redactFull(chunks.join('\n')).replace(/\n{3,}/g, '\n\n'),
        capped: collected >= cap,
      }
    }

    const nodes = [...document.querySelectorAll(interactiveSelector)]
    if (measure) {
      let elementCount = 0
      for (const el of nodes) {
        if (!showHidden && !isVisibleElement(el))
          continue
        elementCount += 1
        if (elementCount >= 500)
          break
      }

      return { elementCount, textLength: readVisibleText().text.length }
    }

    for (const old of document.querySelectorAll('[data-cairn-ref]'))
      old.removeAttribute('data-cairn-ref')

    const elements = []
    let index = firstRef
    for (const el of nodes) {
      const visible = isVisibleElement(el)
      if (!showHidden && !visible)
        continue
      if (elements.length >= elementLimit) {
        truncated = true
        break
      }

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

      // Split snake_case and camelCase so "otp_code" or "otpCode" match word boundaries.
      const signature = splitWords(`${id} ${name} ${className} ${labelText}`).toLowerCase()
      const isCaptcha = captchaWords.some(word => signature.includes(word))

      const isSensitiveInput = (() => {
        if (el.getAttribute('data-cairn-secret') === '1')
          return true
        if (tag !== 'input' && tag !== 'textarea')
          return false
        // Hidden inputs commonly carry session identifiers and anti-forgery tokens.
        if (type === 'password' || type === 'hidden')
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

        const sensitiveRe = /\b(?:otp|totp|2fa|mfa|pin|cvv|cvc|pass(?:word|wd|code)?|secret|token|sid|sessid|session(?:id)?|phpsessid|jsessionid|csrf|xsrf)\b|one[-_\s]?time[-_\s]?code|verification[-_\s]?code|security[-_\s]?code|auth(?:entication)?[-_\s]?code|code\s+de\s+v[ée]rification|code\s+de\s+s[ée]curit[ée]/i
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
            const groupMeta = splitWords(`${group.id || ''} ${typeof group.className === 'string' ? group.className : ''} ${group.getAttribute('aria-label') || ''}`)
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
        label: redactFull(labelText).slice(0, 160) || undefined,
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
          entry.value = redactFull(el.value || '').slice(0, 200)
      }

      if (tag === 'a')
        entry.href = el.getAttribute('href')?.slice(0, 1000) || undefined
      elements.push(entry)
    }

    const visibleText = readVisibleText()
    if (visibleText.text.length > textLimit || (textLimit > 0 && visibleText.capped))
      truncated = true
    return {
      title: redactFull(document.title || ''),
      elements,
      text: visibleText.text.slice(0, textLimit),
      truncated,
    }
  }, {
    maxLength,
    includeHidden,
    knownSecrets,
    refStart,
    maxElements,
    measureOnly,
  })
}

// browser_fill secret: exactly one private request, 1Password reference
// ({ reference, accountId? }) or a local file ({ file, key? }).
function validateSecretSource(secret) {
  if (!secret || typeof secret !== 'object' || Array.isArray(secret))
    throw new Error('secret must be an object: { reference, accountId? } or { file, key? }.')
  if (secret.requestId !== undefined) {
    if (Object.keys(secret).length !== 1 || typeof secret.requestId !== 'string' || !/^[a-f0-9-]{36}$/i.test(secret.requestId))
      throw new Error('Provide only a private request UUID.')
    return
  }

  const hasReference = secret.reference !== undefined
  const hasFile = secret.file !== undefined
  if (hasReference === hasFile)
    throw new Error('secret needs exactly one source: reference (1Password op://...) or file (local path).')
  if (hasReference && secret.key !== undefined)
    throw new Error('secret.key applies only to secret.file.')
  if (hasFile && secret.accountId !== undefined)
    throw new Error('secret.accountId applies only to secret.reference.')
}

export class BrowserSession {
  constructor(options = {}) {
    this.loadChromium = options.loadChromium || loadPatchright
    this.startDisplay = options.startDisplay || startVirtualDisplay
    this.findGraphics = options.findGraphics || graphicsChoices
    this.graphics = null
    this.displayWarning = null
    this.syncEnabled = options.syncEnabled ?? true
    this.volatileRoot = options.volatileRoot || null
    this.profileOps = options.profileOps || {
      pullProfile,
      pushProfile,
      heartbeatProfileLease,
      releaseProfileLease,
    }
    this.readSecret = options.readSecret || readSecretReference
    this.readApproved = options.readApproved || readApprovedSecret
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
    this.downloadDir = options.downloadDir || resolveDownloadDirectory()
    this.closeDownloadWaitMs = options.closeDownloadWaitMs ?? CLOSE_DOWNLOAD_WAIT_MS
    this.downloadStaging = null
    this.downloads = []
    this.downloadSeq = 0
    this.downloadWaiters = new Set()
    this.documentSeq = 0
    this.lastDocuments = new WeakMap()
    this.openers = new WeakMap()
    this.devtools = new WeakMap()
    this.savedPdfs = new WeakMap()
    this.foregroundPage = null
    this.frameDevtools = new WeakSet()
    this.expectedPdfs = 0
    this.navigationSeq = 0
    this.pendingNavigations = new Map()
    this.uploadStaging = null
  }

  // Tracks main-frame document requests across the context, including a popup's
  // first request before its page is announced, so an action can wait for the
  // navigation or download it started.
  trackNavigations(context) {
    const isMainDocument = (request) => {
      try {
        if (!request.isNavigationRequest())
          return false
      }
      catch {
        return false
      }

      try {
        return !request.frame().parentFrame()
      }
      catch {
        // A new tab's first document is requested before its frame exists.
        return true
      }
    }

    const settle = (request) => {
      this.pendingNavigations.delete(request)
    }

    context.on('request', (request) => {
      if (isMainDocument(request))
        this.pendingNavigations.set(request, ++this.navigationSeq)
    })
    context.on('response', response => settle(response.request()))
    context.on('requestfailed', settle)
    context.on('requestfinished', settle)
  }

  async discardUploadStaging() {
    const staging = this.uploadStaging
    this.uploadStaging = null
    await removeDirectory(staging)
  }

  async prepareDownloadStaging() {
    if (!this.downloadStaging)
      this.downloadStaging = await createDownloadStaging(this.downloadDir)
    return this.downloadStaging
  }

  async discardDownloadStaging() {
    const staging = this.downloadStaging
    this.downloadStaging = null
    await removeDirectory(staging)
  }

  // Each Chromium download is saved to the agent-readable download directory under a
  // sanitized, unique name. Records are reported by the action that started them
  // and listed by browser_downloads.
  handleDownload(download, page) {
    const record = {
      id: `dl${++this.downloadSeq}`,
      state: 'in_progress',
      source: 'download',
      url: sanitizeUrl(download.url()),
      suggestedFileName: sanitizeFileName(download.suggestedFilename()),
      page,
    }
    record.done = this.finishDownload(record, download)
    this.recordDownload(record)
    return record
  }

  recordDownload(record) {
    this.downloads.push(record)
    if (this.downloads.length > MAX_DOWNLOAD_RECORDS) {
      const index = this.downloads.findIndex(entry => entry.state !== 'in_progress')
      this.downloads.splice(index >= 0 ? index : 0, 1)
    }

    for (const waiter of this.downloadWaiters)
      waiter(record)
  }

  async finishDownload(record, download) {
    let limitTimer
    let sizeWatch
    try {
      limitTimer = setTimeout(() => {
        record.limitError = `Download did not finish within ${MAX_DOWNLOAD_DURATION_MS / 60000} minutes.`
        download.cancel?.().catch?.(() => {})
      }, MAX_DOWNLOAD_DURATION_MS)
      // Playwright names staged files by GUID, so an oversized staged file cancels
      // every in-progress download rather than filling the disk.
      sizeWatch = setInterval(() => this.enforceStagingLimit(record, download), 1000)
      const failure = await download.failure()
      if (failure)
        throw new Error(record.limitError || failure)
      const staged = await download.path()
      const { size } = await stat(staged)
      if (size > MAX_DOWNLOAD_BYTES)
        throw new Error(`Download exceeds the ${MAX_DOWNLOAD_BYTES / 1024 / 1024} MiB limit.`)
      const target = await reserveUniquePath(this.downloadDir, record.suggestedFileName)
      await download.saveAs(target)
      await chmod(target, 0o600).catch(() => {})
      Object.assign(record, {
        state: 'completed',
        path: target,
        fileName: path.basename(target),
        sizeBytes: size,
      })
    }
    catch (error) {
      Object.assign(record, {
        state: 'failed',
        error: this.redactor.redactString(String(record.limitError || error?.message || error || 'Download failed')).split('\n')[0].slice(0, 500),
      })
    }
    finally {
      clearTimeout(limitTimer)
      clearInterval(sizeWatch)
      await download.delete?.().catch?.(() => {})
    }
  }

  async enforceStagingLimit(record, download) {
    if (record.state !== 'in_progress' || !this.downloadStaging)
      return
    try {
      for (const entry of await readdir(this.downloadStaging)) {
        const { size } = await stat(path.join(this.downloadStaging, entry))
        if (size > MAX_DOWNLOAD_BYTES) {
          record.limitError = `Download exceeds the ${MAX_DOWNLOAD_BYTES / 1024 / 1024} MiB limit.`
          await download.cancel?.()
          return
        }
      }
    }
    catch {}
  }

  // Saves a PDF that Chromium rendered in the tab instead of downloading it.
  async captureInlinePdf(page, response) {
    const record = {
      id: `dl${++this.downloadSeq}`,
      state: 'in_progress',
      source: 'inline-pdf',
      url: sanitizeUrl(response.url()),
      page,
    }
    // RFC 5987 `filename*=` values are percent-encoded; plain `filename=` values are
    // literal and may contain "%" (for example "100% Complete.pdf").
    const decode = (value) => {
      try {
        return decodeURIComponent(value)
      }
      catch {
        return value
      }
    }

    const fileName = () => {
      const disposition = String(response.headers()['content-disposition'] || '')
      const encoded = /filename\*=(?:UTF-8|ISO-8859-1)?'[^']*'([^;]+)/i.exec(disposition)?.[1]?.trim()
      const plain = /filename="([^"]+)"|filename=([^";]+)/i.exec(disposition)
      let fallback = 'document.pdf'
      try {
        fallback = decode(new URL(response.url()).pathname.split('/').pop() || '') || fallback
      }
      catch {}

      const named = encoded ? decode(encoded) : (plain?.[1] ?? plain?.[2]?.trim())
      const name = sanitizeFileName(named || fallback, 'document.pdf')
      return /\.pdf$/i.test(name) ? name : `${name}.pdf`
    }

    record.suggestedFileName = fileName()
    record.done = (async () => {
      try {
        const body = await response.body()
        if (body.length > MAX_DOWNLOAD_BYTES)
          throw new Error(`Download exceeds the ${MAX_DOWNLOAD_BYTES / 1024 / 1024} MiB limit.`)
        const target = await reserveUniquePath(this.downloadDir, fileName())
        await writeFile(target, body, { mode: 0o600 })
        Object.assign(record, {
          state: 'completed',
          path: target,
          fileName: path.basename(target),
          sizeBytes: body.length,
        })
      }
      catch (error) {
        Object.assign(record, { state: 'failed', error: this.redactor.redactString(String(error?.message || error)).split('\n')[0].slice(0, 500) })
      }
    })()
    this.recordDownload(record)
    return record
  }

  // Chrome shows only a placeholder for a PDF inside a page. handleDocumentResponse
  // makes a framed one a download; what it cannot see (answered by a service worker,
  // generated by the page, or in an <embed>) is saved here, once per document.
  async saveEmbeddedPdfs(page) {
    const scan = async () => {
      const found = await page.evaluate(() => {
        // Going back to a page does not deliver its files again.
        if (performance.getEntriesByType('navigation')[0]?.type === 'back_forward')
          return null
        return {
          document: String(performance.timeOrigin),
          urls: [...document.querySelectorAll('embed[src], object[data]')]
            .map(element => ({ url: element.src || element.data, type: element.type }))
            .filter(({ url, type }) => /^https?:/i.test(url)
              && (type === 'application/pdf' || (!type && /\.pdf$/i.test(new URL(url).pathname))))
            .map(({ url }) => url),
        }
      })
      if (!found)
        return null
      const placeholders = page.frames().filter(frame => frame.url().startsWith('data:text/html'))
      const framed = await Promise.all(placeholders.map(frame => frame.evaluate(() => document.querySelector('a#open-button')?.href).catch(() => null)))
      return { document: found.document, urls: [...framed.filter(Boolean), ...found.urls] }
    }

    let timer
    const found = await Promise.race([
      scan().catch(() => null),
      // A page whose script thread is blocked cannot answer.
      new Promise((resolve) => {
        timer = setTimeout(resolve, EMBEDDED_PDF_SCAN_TIMEOUT_MS, null)
      }),
    ])
    clearTimeout(timer)
    if (!Array.isArray(found?.urls))
      return

    let saved = this.savedPdfs.get(page)
    if (saved?.document !== found.document) {
      saved = { document: found.document, urls: new Set() }
      this.savedPdfs.set(page, saved)
    }

    for (const url of found.urls) {
      if (saved.urls.has(url) || saved.urls.size >= MAX_EMBEDDED_PDFS)
        continue
      saved.urls.add(url)
      if (/^https?:/i.test(url)) {
        let headers = {}
        await this.captureInlinePdf(page, {
          url: () => url,
          headers: () => headers,
          body: async () => {
            const resource = await this.readResource(page, url)
            headers = resource.headers
            return resource.body
          },
        })
        continue
      }

      // Only the page itself can read what it generated.
      const download = page.waitForEvent('download', { timeout: EMBEDDED_PDF_DOWNLOAD_TIMEOUT_MS }).catch(() => {})
      await page.evaluate((href) => {
        const link = document.createElement('a')
        link.href = href
        link.download = 'document.pdf'
        link.click()
      }, url).catch(() => {})
      await download
    }
  }

  watchDocumentResponses(devtools) {
    devtools.on('Fetch.requestPaused', event => this.handleDocumentResponse(devtools, event).catch(() => {}))
    return devtools.send('Fetch.enable', { patterns: [{ urlPattern: '*', resourceType: 'Document', requestStage: 'Response' }] })
  }

  // A frame of another site has its own process, which the page's session does not see.
  async watchFrame(page, frame) {
    if (frame === page.mainFrame() || this.frameDevtools.has(frame))
      return
    this.frameDevtools.add(frame)
    try {
      const devtools = await page.context().newCDPSession(frame)
      devtools.on('close', () => this.frameDevtools.delete(frame))
      await this.watchDocumentResponses(devtools)
    }
    catch {
      // The frame shares the page's process.
      this.frameDevtools.delete(frame)
    }
  }

  // Sees each document's response before Chrome does.
  async handleDocumentResponse(devtools, {
    requestId,
    request,
    responseStatusCode,
    responseHeaders = [],
  }) {
    const header = name => responseHeaders.find(item => item.name.toLowerCase() === name)?.value ?? ''
    if (responseStatusCode >= 300 && responseStatusCode < 400 && URL.canParse(header('location'), request.url)) {
      // A redirect to an application keeps the page, like a link to one.
      const { protocol } = new URL(header('location'), request.url)
      if (protocol !== 'http:' && protocol !== 'https:')
        return devtools.send('Fetch.failRequest', { requestId, errorReason: 'Aborted' })
    }

    const disposition = header('content-disposition')
    if (responseStatusCode === 200 && header('content-type').toLowerCase().includes('application/pdf')) {
      this.expectedPdfs += 1
      if (!/^\s*attachment/i.test(disposition)) {
        // Some servers send the file name without any type.
        const parameters = /^\s*filename/i.test(disposition) ? `; ${disposition}` : disposition.replace(/^[^;]*/, '')
        return devtools.send('Fetch.continueResponse', {
          requestId,
          responseCode: responseStatusCode,
          responseHeaders: [
            ...responseHeaders.filter(item => item.name.toLowerCase() !== 'content-disposition'),
            { name: 'content-disposition', value: `attachment${parameters}` },
          ],
        })
      }
    }

    return devtools.send('Fetch.continueRequest', { requestId })
  }

  async readResource(page, url) {
    const devtools = await this.devtools.get(page)
    const { frameTree } = await devtools.send('Page.getFrameTree')
    const { resource } = await devtools.send('Network.loadNetworkResource', {
      frameId: frameTree.frame.id,
      url,
      options: { disableCache: false, includeCredentials: true },
    })
    if (!resource.success || resource.httpStatusCode >= 400)
      throw new Error(`The embedded PDF could not be read (${resource.httpStatusCode || resource.netErrorName}).`)

    const chunks = []
    let size = 0
    try {
      for (let eof = false; !eof && size <= MAX_DOWNLOAD_BYTES;) {
        const part = await devtools.send('IO.read', { handle: resource.stream })
        const chunk = Buffer.from(part.data, part.base64Encoded ? 'base64' : 'utf8')
        chunks.push(chunk)
        size += chunk.length
        eof = part.eof
      }
    }
    finally {
      await devtools.send('IO.close', { handle: resource.stream }).catch(() => {})
    }

    const body = Buffer.concat(chunks)
    if (!body.subarray(0, 1024).includes('%PDF-'))
      throw new Error('The embedded document is not a PDF file.')
    const headers = Object.entries(resource.headers ?? {}).map(([name, value]) => [name.toLowerCase(), value])
    return { body, headers: Object.fromEntries(headers) }
  }

  publicDownload(record) {
    return this.redactor.redactValue({
      id: record.id,
      state: record.state,
      source: record.source,
      fileName: record.fileName || record.suggestedFileName,
      ...(record.path ? { path: record.path, sizeBytes: record.sizeBytes } : {}),
      url: record.url,
      ...(record.error ? { error: record.error } : {}),
    })
  }

  async waitForDownloads(records, waitMs) {
    const pending = records.filter(record => record.state === 'in_progress')
    if (pending.length === 0 || waitMs <= 0)
      return
    let timer
    await Promise.race([
      Promise.all(pending.map(record => record.done)),
      new Promise((resolve) => {
        timer = setTimeout(resolve, waitMs)
      }),
    ])
    clearTimeout(timer)
  }

  async downloadsList({ waitMs = 0, clear = false } = {}) {
    if (this.context)
      await this.checkAuthority()
    const budget = Math.max(0, Math.min(Number(waitMs) || 0, MAX_DOWNLOAD_WAIT_MS))
    const deadline = Date.now() + budget
    if (budget > 0 && !this.downloads.some(record => record.state === 'in_progress')) {
      // Nothing in progress yet: wait for a slow server to start one.
      await this.waitForTabOrDownload(null, budget)
    }

    await this.waitForDownloads(this.downloads, Math.max(0, deadline - Date.now()))
    const items = this.downloads.map(record => this.publicDownload(record))
    if (clear)
      this.downloads = this.downloads.filter(record => record.state === 'in_progress')
    return { directory: this.downloadDir, downloads: items }
  }

  async upload({
    ref,
    selector,
    paths,
    timeoutMs = DEFAULT_TIMEOUT_MS,
  }) {
    const page = await this.ensureOpen()
    const files = await validateUploadPaths(paths, { forbiddenRoots: [this.tempBase, this.downloadStaging, this.uploadStaging] })
    const { locator, frame } = await this.resolveLocator(page, { ref, selector, timeoutMs })
    const targetInfo = await this.inspectTarget(locator, timeoutMs)
    this.dirty = true
    if (files.some(file => file.fileName !== path.basename(file.path)) && !this.uploadStaging)
      this.uploadStaging = await createDownloadStaging(path.join(os.tmpdir(), 'cairn-browser-uploads'))
    const filePaths = await stageUploadFiles(files, this.uploadStaging)
    if (targetInfo.isFileInput) {
      await locator.setInputFiles(filePaths, { timeout: timeoutMs })
    }
    else {
      // A button or label that opens the native file chooser.
      const chooserPromise = page.waitForEvent('filechooser', { timeout: timeoutMs })
      chooserPromise.catch(() => {})
      await locator.click({ timeout: timeoutMs })
      let chooser
      try {
        chooser = await chooserPromise
      }
      catch {
        throw new Error('The target is not a file input and clicking it did not open a file chooser.')
      }

      if (filePaths.length > 1 && typeof chooser.isMultiple === 'function' && !chooser.isMultiple())
        throw new Error('This file chooser accepts a single file.')
      await chooser.setFiles(filePaths, { timeout: timeoutMs })
    }

    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      url: sanitizeUrl(page.url()),
      ...(frame !== page ? { frameUrl: sanitizeFrameUrl(frame.url()) } : {}),
      files: files.map(file => ({ fileName: file.fileName, sizeBytes: file.sizeBytes })),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  detachContext() {
    const detached = {
      context: this.context,
      userDataDir: this.userDataDir,
      tempBase: this.tempBase,
      leaseId: this.leaseId,
      dirty: this.dirty,
    }

    this.context = null
    this.activePage = null
    this.userDataDir = null
    this.tempBase = null
    this.leaseId = null
    this.dirty = false
    this.network = []
    this.pageErrors = []
    this.snapshotRefs.clear()

    return detached
  }

  async terminateRevokedSession() {
    const { context, tempBase, leaseId } = this.detachContext()
    if (context)
      await context.close().catch(() => {})
    if (this.syncEnabled && leaseId && typeof this.profileOps.releaseProfileLease === 'function')
      await this.profileOps.releaseProfileLease({ leaseId }).catch(() => {})
    await wipeProfileDirectory(tempBase)
    await this.discardDownloadStaging()
    await this.discardUploadStaging()
    this.downloads = []
    this.pendingNavigations.clear()
  }

  async checkAuthority() {
    if (!this.syncEnabled)
      return
    if (!this.leaseId) {
      // A synced browser without its lease is never usable.
      if (this.context) {
        await this.terminateRevokedSession()
        throw new Error('Browser profile lease is no longer held. Open the browser again.')
      }

      return
    }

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

  // Each Chrome gets its own virtual screen, which disappears with it.
  async launchContext(userDataDir) {
    const chromium = await this.loadChromium()
    const downloadsPath = await this.prepareDownloadStaging()
    await writeChromePreferences(userDataDir)

    let display = null
    this.displayWarning = null
    try {
      display = await this.startDisplay()
    }
    catch (error) {
      // A native node may not provide Xvfb: keep the browser usable and say what is lost.
      this.displayWarning = `Chrome runs headless because no virtual screen is available (${error.message}). Sites that block automated browsers may refuse it. Install Xvfb on this machine.`
      process.stderr.write(`cairn_browser: ${this.displayWarning}\n`)
    }

    try {
      const context = await this.launchWithGraphics(chromium, userDataDir, downloadsPath, display)
      context.on('close', () => display?.stop())
      return context
    }
    catch (error) {
      display?.stop()
      throw error
    }
  }

  // Tries each graphics choice on the real browser and keeps the first that draws. The
  // refused ones are not tried again by this session.
  async launchWithGraphics(chromium, userDataDir, downloadsPath, display) {
    // Without a virtual screen Chrome is headless and keeps software rendering.
    this.graphics ??= await this.findGraphics()
    if (!display)
      return launchPersistentContextWithFallback(chromium, userDataDir, downloadsPath, display, this.graphics.at(-1))

    while (this.graphics.length > 1) {
      const [choice] = this.graphics
      let context = null
      try {
        context = await launchPersistentContextWithFallback(chromium, userDataDir, downloadsPath, display, choice)
        await requireGraphicsCard(context)
        return context
      }
      catch (error) {
        process.stderr.write(`cairn_browser: not using ${choice.name}: ${String(error.message).split('\n')[0]}\n`)
        this.graphics.shift()
        await closeRefusedBrowser(context, userDataDir)
      }
    }

    return launchPersistentContextWithFallback(chromium, userDataDir, downloadsPath, display, this.graphics[0])
  }

  async prepareContext(context, userDataDir) {
    context.setDefaultTimeout(DEFAULT_TIMEOUT_MS)
    await restoreSessionCookies(context, userDataDir)
    await this.installPageErrorHook(context)
    this.trackNavigations(context)
  }

  async attachContextPages(context) {
    context.on('page', page => this.attachPage(page))
    for (const page of context.pages())
      this.attachPage(page)

    const firstPage = context.pages()[0] || await context.newPage()
    this.attachPage(firstPage)
    return firstPage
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
      let context = null
      try {
        context = await this.launchContext(this.userDataDir)
        await this.prepareContext(context, this.userDataDir)
        this.context = context
        this.activePage = await this.attachContextPages(context)
        return this.activePage
      }
      catch (error) {
        this.context = null
        this.activePage = null
        await context?.close().catch(() => {})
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
    let context = null
    try {
      if (this.syncEnabled) {
        pulled = await this.profileOps.pullProfile()
        if (pulled.archive)
          await unpackProfileArchive(pulled.archive, userDataDir)
      }

      context = await this.launchContext(userDataDir)
      await this.prepareContext(context, userDataDir)

      this.userDataDir = userDataDir
      this.tempBase = tempBase
      this.leaseId = pulled.leaseId
      this.profileRevision = pulled.revision
      this.context = context

      this.activePage = await this.attachContextPages(context)
      // Access may have been revoked while the profile was pulled and Chromium started.
      await this.checkAuthority()
      return this.activePage
    }
    catch (error) {
      if (this.context === context) {
        this.context = null
        this.activePage = null
        this.userDataDir = null
        this.tempBase = null
        this.leaseId = null
      }

      await context?.close().catch(() => {})
      if (pulled.leaseId && this.syncEnabled)
        await this.profileOps.releaseProfileLease({ leaseId: pulled.leaseId }).catch(() => {})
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

      // A link to an application (zoommtg:, slack:, mailto:) opens a Chrome dialog that
      // holds the tab. Cancel it and keep the page, as without a window. The profile
      // blocks what no page event announces, such as a server redirect.
      globalThis.navigation?.addEventListener('navigate', (event) => {
        if (event.cancelable && !/^(?:https?|about|blob|data|javascript):/i.test(event.destination.url))
          event.preventDefault()
      })
      // Patchright would wait for a form's navigation cancelled above.
      globalThis.addEventListener('submit', (event) => {
        const action = event.submitter?.hasAttribute('formaction') ? event.submitter.formAction : event.target.getAttribute('action')
        if (action && URL.canParse(action, document.baseURI) && !/^(?:https?|about|blob|data|javascript):/i.test(new URL(action, document.baseURI).href))
          event.preventDefault()
      }, true)

      globalThis.addEventListener('error', (event) => {
        push(event?.error?.message || event?.message || 'Uncaught error')
      })
      globalThis.addEventListener('unhandledrejection', (event) => {
        const reason = event?.reason
        push(reason?.message || String(reason || 'Unhandled promise rejection'))
      })
    })
  }

  // Resolves once the page's DevTools session is ready to settle its dialogs.
  async prepareDevtools(page) {
    const devtools = await page.context?.().newCDPSession?.(page)
    if (!devtools)
      return null
    devtools.on('FedCm.dialogShown', ({ dialogId }) => devtools.send('FedCm.dismissDialog', { dialogId }).catch(() => {}))
    await Promise.allSettled([
      devtools.send('WebAuthn.enable', { enableUI: false }),
      // The same goes for digital wallets and for the browser's account chooser (FedCM):
      // decline them, so the page offers its usual sign-in.
      devtools.send('DigitalCredentials.setVirtualWalletBehavior', { action: 'decline' }),
      devtools.send('FedCm.enable', {}),
      this.watchDocumentResponses(devtools),
    ])
    return devtools
  }

  // Chrome slows down a tab that stays behind another one, such as one the page opened.
  async keepActivePageInFront() {
    const page = this.activePage
    if (!page || page.isClosed() || page === this.foregroundPage || this.openPages().length < 2)
      return
    this.foregroundPage = page
    await page.bringToFront?.().catch(() => {})
  }

  // Chrome exits with its last tab, which a page may close itself: keep the cookies
  // that would otherwise end with it.
  async keepSessionCookies() {
    if (this.openPages().length === 1)
      await saveSessionCookies(this.context, this.userDataDir)
  }

  attachPage(page) {
    if (this.attachedPages.has(page))
      return
    this.attachedPages.add(page)
    // A passkey request would open a Chrome dialog that nobody sees and that holds later
    // downloads. The page's request itself stays unanswered, as without a window.
    // The setting ends when any DevTools session of the page detaches, so the page keeps
    // this one for every use.
    this.devtools.set(page, this.prepareDevtools(page).catch(() => null))
    this.foregroundPage = page
    // While someone listens, Chrome hands file choosers over instead of opening its own
    // dialog; browser_upload answers the ones it triggers.
    page.on('filechooser', () => {})
    page.on('framenavigated', frame => this.watchFrame(page, frame))
    page.opener?.().then((opener) => {
      if (opener)
        this.openers.set(page, opener)
    }).catch?.(() => {})

    // Intentionally do NOT listen to 'console': Patchright omits Console.enable.
    page.on('pageerror', (error) => {
      const message = sanitizeUrlsInText(this.redactor.redactString(String(error?.message || error || 'Page error')))
      this.pageErrors.push({
        timestamp: Date.now(),
        url: sanitizeUrl(page.url()),
        message: message.slice(0, 1000),
      })
      if (this.pageErrors.length > MAX_PAGE_ERRORS)
        this.pageErrors.splice(0, this.pageErrors.length - MAX_PAGE_ERRORS)
    })

    page.on('download', download => this.handleDownload(download, page))

    page.on('response', (response) => {
      const request = response.request()
      try {
        if (request.isNavigationRequest?.() && response.frame?.() === page.mainFrame?.())
          this.lastDocuments.set(page, { response, seq: ++this.documentSeq })
      }
      catch {}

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
      if (this.foregroundPage === page)
        this.foregroundPage = null
      if (this.activePage === page && this.context) {
        // A popup (for example a sign-in window) hands control back to its opener,
        // even when it closes after the action that opened it has returned.
        const opener = this.openers.get(page)
        const remaining = this.context.pages().filter(candidate => !candidate.isClosed())
        this.activePage = opener && !opener.isClosed() ? opener : remaining[remaining.length - 1] || null
        this.snapshotRefs.clear()
      }
    })
  }

  recordNetwork(entry) {
    this.network.push(entry)
    if (this.network.length > MAX_NETWORK_ENTRIES)
      this.network.splice(0, this.network.length - MAX_NETWORK_ENTRIES)
  }

  openPages() {
    if (!this.context)
      return []
    return this.context.pages().filter(page => !page.isClosed())
  }

  // Runs a page action and reports what it changed beyond its own page:
  // - tabs it opened (popups, target="_blank", window.open) as `newTabs`, without
  //   making them active: the agent chooses with browser_tabs;
  // - the active tab closing itself (for example a sign-in popup calling
  //   window.close()), in which case control returns to its opener, or else to
  //   the last open tab;
  // - files it downloaded, including from a new tab or a PDF rendered inline,
  //   as `downloads` with their saved path, name and size.
  async trackTabs(action, { settleMs = 0, downloadWaitMs = ACTION_DOWNLOAD_WAIT_MS } = {}) {
    await this.keepActivePageInFront()
    await this.keepSessionCookies()
    const context = this.context
    const before = new Set(context ? this.openPages() : [])
    const activeBefore = this.activePage
    const downloadsBefore = this.downloadSeq
    const navigationsBefore = this.navigationSeq
    const documentsBefore = this.documentSeq
    const pdfsBefore = this.expectedPdfs
    const newDownloads = () => this.downloads.filter(record => Number(record.id.slice(2)) > downloadsBefore)
    let result
    let failure = null
    try {
      result = await action()
    }
    catch (error) {
      failure = error
    }

    // A navigation that turned into a download rejects; wait for the download event.
    const downloadNavigation = Boolean(failure && DOWNLOAD_ERROR_RE.test(String(failure?.message || '')))
    const tracked = this.context
    if (!tracked) {
      if (failure)
        throw failure
      return result
    }

    // On a cold start the action itself opens the initial tab.
    if (before.size === 0 && this.activePage)
      before.add(this.activePage)

    const waitForEvent = (ms, isDone) => this.waitForTabOrDownload(tracked, ms, isDone)

    const settle = downloadNavigation ? Math.max(settleMs, 2000) : settleMs
    const hasNewTab = () => this.openPages().some(page => !before.has(page))
    await waitForEvent(settle, () => hasNewTab() || newDownloads().length > 0)
    // A slow server can delay a popup or a download: wait (bounded) for document
    // requests this action started to get their response or fail.
    const pendingFromAction = () => [...this.pendingNavigations.values()].some(seq => seq > navigationsBefore)
    if (pendingFromAction()) {
      const deadline = Date.now() + downloadWaitMs
      while (pendingFromAction() && Date.now() < deadline)
        await new Promise(resolve => setTimeout(resolve, 50))
      await waitForEvent(Math.max(settleMs, 300), () => newDownloads().length > 0)
    }

    const isBlank = page => ['', 'about:blank'].includes(page.url())
    let opened = this.openPages().filter(page => !before.has(page))
    if (opened.length > 0) {
      // A blank tab left by a download that already started will never load.
      const loading = newDownloads().length > 0 ? opened.filter(page => !isBlank(page)) : opened
      await Promise.all(loading.map(page => page.waitForLoadState?.('domcontentloaded', { timeout: 3000 })?.catch(() => {})))
      // A tab opened for a download starts it after loading and may close itself.
      if (newDownloads().length === 0)
        await waitForEvent(Math.max(settleMs, 500), () => newDownloads().length > 0)
      opened = this.openPages().filter(page => !before.has(page))
    }

    // The download of a PDF starts just after its response.
    if (newDownloads().length < this.expectedPdfs - pdfsBefore)
      await waitForEvent(EMBEDDED_PDF_DOWNLOAD_TIMEOUT_MS, () => newDownloads().length >= this.expectedPdfs - pdfsBefore)

    // PDFs that Chrome displayed instead of downloading are saved as downloads too.
    for (const page of new Set([this.activePage, ...opened].filter(Boolean))) {
      const latest = this.lastDocuments.get(page)
      if (!latest || page.isClosed())
        continue
      await this.saveEmbeddedPdfs(page)
      if (latest.seq > documentsBefore && isPdf(latest.response) && !newDownloads().some(record => record.page === page))
        await this.captureInlinePdf(page, latest.response)
    }

    const downloads = newDownloads()
    if (failure && downloadNavigation && downloads.length > 0)
      failure = null

    const activeClosed = Boolean(activeBefore && activeBefore.isClosed())
    if (activeClosed) {
      const opener = this.openers.get(activeBefore) || await activeBefore.opener?.().catch(() => null)
      if (opener && !opener.isClosed())
        this.activePage = opener
      else if (!this.activePage || this.activePage.isClosed())
        this.activePage = this.openPages().at(-1) || null
      this.snapshotRefs.clear()
      await this.activePage?.bringToFront?.().catch(() => {})
      // Only the action's own page closing under it (a self-closing popup) counts as
      // done; a refusal or validation error is still reported as an error.
      if (failure && !PAGE_CLOSED_ERROR_RE.test(String(failure?.message || ''))) {
        const index = this.openPages().indexOf(this.activePage)
        throw new Error(`${failure.message} The active tab closed; control returned to tab ${index}.`)
      }
    }
    else if (failure) {
      throw failure
    }

    const extra = {}
    if (downloads.length > 0) {
      await this.waitForDownloads(downloads, downloadWaitMs)
      extra.downloads = downloads.map(record => this.publicDownload(record))
      // A tab whose navigation turned into a download never commits a document and
      // keeps an empty URL: close it. Popups showing about:blank content are kept.
      for (const page of opened) {
        if (page !== this.activePage && page.url() === '')
          await page.close().catch(() => {})
      }

      opened = opened.filter(page => !page.isClosed())
    }

    await this.keepActivePageInFront()
    await this.keepSessionCookies()
    const pages = this.openPages()
    if (opened.length > 0) {
      extra.newTabs = await Promise.all(opened.map(async page => ({
        index: pages.indexOf(page),
        url: sanitizeUrl(page.url()),
        title: await page.title().catch(() => ''),
      })))
    }

    if (activeClosed) {
      extra.activeTabClosed = true
      if (this.activePage) {
        extra.activeTab = {
          index: pages.indexOf(this.activePage),
          url: sanitizeUrl(this.activePage.url()),
          title: await this.activePage.title().catch(() => ''),
        }
      }
    }

    if (Object.keys(extra).length === 0 && !failure)
      return result
    const base = result && typeof result === 'object' ? { ...result } : {}
    if (failure || result === undefined || result === null) {
      // The action's own error came from its page closing or turning into a download.
      base.ok = true
      if (this.activePage && !this.activePage.isClosed()) {
        base.url = sanitizeUrl(this.activePage.url())
        base.title = await this.activePage.title().catch(() => '')
      }
    }

    if (extra.activeTab) {
      // The action's own page is gone: describe the page that now has control.
      base.ok = true
      base.url = extra.activeTab.url
      base.title = extra.activeTab.title
      delete base.humanVerification
      const captcha = await inspectPageCaptcha(this.activePage)
      if (captcha)
        base.humanVerification = captcha
    }

    return this.redactor.redactValue({ ...base, ...extra })
  }

  waitForTabOrDownload(context, ms, isDone) {
    if (ms <= 0 || isDone?.())
      return Promise.resolve()
    return new Promise((resolve) => {
      let timer = null
      const finish = () => {
        clearTimeout(timer)
        context?.off?.('page', finish)
        this.downloadWaiters.delete(finish)
        resolve()
      }

      timer = setTimeout(finish, ms)
      context?.on('page', finish)
      this.downloadWaiters.add(finish)
    })
  }

  async resolveLocator(page, { ref, selector, timeoutMs = DEFAULT_TIMEOUT_MS }) {
    if (ref && selector)
      throw new Error('Provide either ref or selector, not both.')
    if (!ref && !selector)
      throw new Error('Provide a snapshot ref (e.g. "@e1") or a CSS selector.')
    if (ref)
      return this.resolveRefLocator(page, ref, timeoutMs)
    return { locator: page.locator(selector).first(), frame: page }
  }

  async resolveRefLocator(page, ref, timeoutMs) {
    const target = this.snapshotRefs.get(ref)
    if (!target)
      throw new Error(`Unknown snapshot reference ${ref}. Call browser_snapshot first.`)
    if (target.page !== page || page !== this.activePage)
      throw new Error(`Snapshot reference ${ref} belongs to an inactive tab. Take a new snapshot on the active tab first.`)
    const frame = target.frame || page
    if (frame !== page) {
      if (typeof frame.isDetached === 'function' && frame.isDetached())
        throw new Error(`The frame for snapshot reference ${ref} is detached. Take a new snapshot on the active tab.`)
      if (typeof frame.page === 'function' && frame.page() !== page)
        throw new Error(`The frame for snapshot reference ${ref} belongs to another tab. Take a new snapshot on the active tab.`)
    }

    const locator = frame.locator(`[data-cairn-ref="${ref}"]`).first()
    if (typeof locator.count === 'function') {
      let count
      try {
        count = await withTimeout(locator.count(), timeoutMs, 'Snapshot reference check')
      }
      catch (error) {
        if (/timed out after/.test(String(error?.message || '')))
          throw new Error(`The page or frame holding snapshot reference ${ref} stayed busy for ${timeoutMs}ms. Wait, then retry.`)
        if (isDetachedFrameError(error))
          throw new Error(`Snapshot reference ${ref} is no longer available on the active tab; take a new snapshot.`)
        throw error
      }

      if (count === 0)
        throw new Error(`Snapshot reference ${ref} is no longer present on the active tab; take a new snapshot.`)
    }

    return { locator, frame }
  }

  frameTargets(page) {
    const candidates = [page]
    const mainFrame = typeof page.mainFrame === 'function' ? page.mainFrame() : null
    const frames = typeof page.frames === 'function' ? page.frames() : []
    for (const frame of frames) {
      if (!frame || frame === mainFrame || frame === page)
        continue
      if (typeof frame.isDetached === 'function' && frame.isDetached())
        continue
      if (typeof frame.page === 'function' && frame.page() !== page)
        continue
      if (typeof frame.locator !== 'function')
        continue
      candidates.push(frame)
    }

    return candidates
  }

  // 'unknown' means the check failed or timed out: callers must not treat it as hidden silently.
  async frameVisibility(frame, seen = new Set()) {
    if (!frame || seen.has(frame))
      return 'hidden'
    if (typeof frame.frameElement !== 'function')
      return 'visible'
    seen.add(frame)
    let element = null
    try {
      element = await withTimeout(frame.frameElement(), FRAME_EVALUATION_TIMEOUT_MS, 'Frame visibility check')
      if (!element)
        return 'hidden'
      const ownVisible = await withTimeout(element.evaluate((el) => {
        // Computed visibility already includes inheritance and an iframe made visible again
        // inside a hidden wrapper; display:none anywhere above leaves an empty rectangle.
        if (window.getComputedStyle(el).visibility !== 'visible')
          return false
        const rect = el.getBoundingClientRect()
        return rect.width > 0 && rect.height > 0
      }), FRAME_EVALUATION_TIMEOUT_MS, 'Frame visibility check')
      if (!ownVisible)
        return 'hidden'
      const parentFrame = typeof frame.parentFrame === 'function' ? frame.parentFrame() : null
      const ownerPage = typeof frame.page === 'function' ? frame.page() : null
      const mainFrame = ownerPage && typeof ownerPage.mainFrame === 'function' ? ownerPage.mainFrame() : null
      if (parentFrame && parentFrame !== mainFrame)
        return await this.frameVisibility(parentFrame, seen)
      return 'visible'
    }
    catch (error) {
      return isDetachedFrameError(error) || frame.isDetached?.() ? 'hidden' : 'unknown'
    }
    finally {
      if (element?.dispose)
        await withTimeout(element.dispose(), 200, 'Frame element dispose').catch(() => {})
    }
  }

  // Whether any match in the page or one of its frames is visible. A busy or detached
  // target counts as "not yet"; an invalid selector throws.
  async hasVisibleMatch(page, candidate, locate, limitMs) {
    if (typeof candidate.locator !== 'function' && typeof candidate.getByText !== 'function')
      return false
    const matches = locate(candidate)
    const locator = (matches.filter?.({ visible: true }) ?? matches).first()
    try {
      if (typeof locator.count !== 'function') {
        await locator.waitFor({ state: 'visible', timeout: limitMs })
        return true
      }

      if (await withTimeout(locator.count(), limitMs, 'Element lookup') === 0)
        return false
      if (typeof locator.isVisible === 'function' && !(await withTimeout(locator.isVisible(), limitMs, 'Visibility check')))
        return false
      return candidate === page || await this.frameVisibility(candidate) === 'visible'
    }
    catch (error) {
      if (isDetachedFrameError(error) || /timed out after/.test(String(error?.message || '')))
        return false
      throw error
    }
  }

  // Polls the main page and every frame independently, so a blocked frame delays only itself.
  async waitForVisibleMatch(page, locate, { timeoutMs, description }) {
    const deadline = Date.now() + timeoutMs
    const pendingFrames = new Set()
    let frameMatched = false
    let frameError = null
    while (true) {
      if (page.isClosed())
        throw new Error('Active tab was closed while waiting.')
      for (const frame of this.frameTargets(page)) {
        if (frame === page || pendingFrames.has(frame))
          continue
        pendingFrames.add(frame)
        this.hasVisibleMatch(page, frame, locate, FRAME_EVALUATION_TIMEOUT_MS)
          .then((matched) => {
            frameMatched ||= matched
          }, (error) => {
            frameError ??= error
          })
          .finally(() => pendingFrames.delete(frame))
      }

      // Always leaves the main page a real last check, even at the deadline.
      const mainLimitMs = Math.max(100, Math.min(FRAME_EVALUATION_TIMEOUT_MS, deadline - Date.now()))
      if (await this.hasVisibleMatch(page, page, locate, mainLimitMs) || frameMatched)
        return
      if (frameError)
        throw frameError

      const remaining = deadline - Date.now()
      if (remaining <= 0)
        throw new Error(`Timeout ${timeoutMs}ms exceeded waiting for ${description}.`)
      await sleep(Math.min(100, remaining))
    }
  }

  async navigate({ url, waitUntil = 'domcontentloaded', timeoutMs = 30000 }) {
    const safeUrl = assertSafeNavigationUrl(url)
    const page = await this.ensureOpen()
    this.dirty = true
    // A new tab settles Chrome's dialogs before its first page can open one.
    await Promise.race([this.devtools.get(page), sleep(DEVTOOLS_READY_TIMEOUT_MS)])
    const response = await page.goto(safeUrl, { waitUntil, timeout: timeoutMs })
    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      url: sanitizeUrl(page.url()),
      title: await page.title().catch(() => ''),
      status: response ? response.status() : null,
      ...(captcha ? { humanVerification: captcha } : {}),
      ...(this.displayWarning ? { displayWarning: this.displayWarning } : {}),
    })
  }

  async snapshot({ maxLength = 12000, includeHidden = false } = {}) {
    const page = await this.ensureOpen()
    const captcha = await inspectPageCaptcha(page)
    const knownSecrets = [...this.redactor.secrets]
    const pageFrames = this.frameTargets(page).filter(target => target !== page && typeof target.evaluate === 'function')
    const frameVisibility = await Promise.all(pageFrames.map(frame => this.frameVisibility(frame)))
    const visibleFrames = pageFrames.filter((frame, index) => includeHidden || frameVisibility[index] === 'visible')
    const framesTruncated = visibleFrames.length > MAX_SNAPSHOT_FRAMES
    const frames = visibleFrames.slice(0, MAX_SNAPSHOT_FRAMES)
    const visibilityUnknown = !includeHidden && frameVisibility.includes('unknown')
    let truncated = framesTruncated || visibilityUnknown

    const measurements = await Promise.all(frames.map(async (frame) => {
      const frameUrl = sanitizeFrameUrl(frame.url())
      try {
        const measured = await withTimeout(
          snapshotFrame(frame, {
            maxLength,
            includeHidden,
            knownSecrets,
            measureOnly: true,
          }),
          FRAME_EVALUATION_TIMEOUT_MS,
          'Frame measurement',
        )
        return {
          frame,
          frameUrl,
          elementCount: Math.max(0, Number(measured?.elementCount) || 0),
          textLength: Math.max(0, Number(measured?.textLength) || 0),
          unavailable: false,
        }
      }
      catch {
        return {
          frame,
          frameUrl,
          elementCount: 0,
          textLength: 0,
          unavailable: true,
        }
      }
    }))
    if (measurements.some(measurement => measurement.unavailable))
      truncated = true

    const frameElementReserveCap = Math.min(50, Math.floor(MAX_SNAPSHOT_ELEMENTS / 4))
    const frameTextReserveCap = Math.min(4000, Math.max(250, Math.floor(maxLength / 3)))
    const elementNeeds = measurements.map(measurement => measurement.elementCount)
    const frameLabels = measurements.map(({ frameUrl }) => frameTextLabel(frameUrl))
    // Each label also needs a separator from the preceding text.
    const frameTexts = measurements.map(({ textLength }, index) => ({ textLength, labelLength: frameLabels[index].length + 2 }))
    const sum = values => values.reduce((total, value) => total + value, 0)
    const totalFrameElementNeed = sum(elementNeeds)
    const reservedElements = Math.min(frameElementReserveCap, totalFrameElementNeed, MAX_SNAPSHOT_ELEMENTS)
    const reservedText = sum(shareFrameText(frameTexts, Math.min(frameTextReserveCap, maxLength)))
    const mainElementLimit = Math.max(0, MAX_SNAPSHOT_ELEMENTS - reservedElements)
    const mainTextLimit = Math.max(0, maxLength - reservedText)

    const mainRaw = await snapshotFrame(page, {
      maxLength: mainTextLimit,
      includeHidden,
      knownSecrets,
      refStart: 0,
      maxElements: mainElementLimit,
    })
    if (mainRaw.truncated)
      truncated = true

    const raw = { title: mainRaw.title || '', elements: [], text: '' }
    const nextRefs = new Map()
    for (const element of mainRaw.elements || []) {
      if (element.href)
        element.href = sanitizeHref(element.href, page.url()).slice(0, 300)
      raw.elements.push(element)
      nextRefs.set(element.ref, { page, frame: page })
    }

    let refStart = raw.elements.length
    const textParts = []
    let usedText = 0
    if (mainRaw.text) {
      textParts.push(mainRaw.text)
      usedText = mainRaw.text.length
    }

    const elementShares = fairShares(elementNeeds, MAX_SNAPSHOT_ELEMENTS - raw.elements.length)
    const textShares = shareFrameText(frameTexts, maxLength - usedText)
    for (const [index, { frame, frameUrl }] of measurements.entries()) {
      // Empty and unavailable frames need nothing; the latter already set truncated.
      if (elementNeeds[index] === 0 && frameTexts[index].textLength === 0)
        continue

      const label = frameLabels[index]
      const elementLimit = elementShares[index]
      const textLimit = Math.max(0, textShares[index] - label.length - 2)
      let current
      try {
        current = await withTimeout(
          snapshotFrame(frame, {
            maxLength: textLimit,
            includeHidden,
            knownSecrets,
            refStart,
            maxElements: elementLimit,
          }),
          FRAME_EVALUATION_TIMEOUT_MS,
          'Frame snapshot',
        )
      }
      catch {
        truncated = true
        continue
      }

      if (current.truncated)
        truncated = true
      const elements = Array.isArray(current.elements) ? current.elements : []
      for (const element of elements) {
        if (element.href)
          element.href = sanitizeHref(element.href, frame.url()).slice(0, 300)
        element.frameUrl = frameUrl
        raw.elements.push(element)
        nextRefs.set(element.ref, { page, frame })
      }

      refStart += elements.length

      if (current.text) {
        const piece = label + current.text
        const separator = textParts.length > 0 ? 2 : 0
        const remaining = maxLength - usedText - separator
        if (remaining <= 0 || piece.length > remaining) {
          truncated = true
          if (remaining > 0) {
            textParts.push(piece.slice(0, remaining))
            usedText += separator + remaining
          }
        }
        else {
          textParts.push(piece)
          usedText += separator + piece.length
        }
      }
    }

    raw.text = textParts.join('\n\n').slice(0, maxLength)

    const snapshot = this.redactor.redactValue({
      url: sanitizeUrl(page.url()),
      title: raw.title,
      elements: raw.elements,
      text: raw.text,
      ...(truncated ? { truncated: true } : {}),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
    this.snapshotRefs = nextRefs
    return snapshot
  }

  async inspectTarget(locator, timeoutMs = DEFAULT_TIMEOUT_MS) {
    return locator.evaluate((el) => {
      const tag = String(el.tagName || '').toLowerCase()
      const type = String(el.type || el.getAttribute?.('type') || '').toLowerCase()
      return { isFileInput: tag === 'input' && type === 'file' }
    }, undefined, { timeout: timeoutMs })
  }

  async click({ ref, selector, timeoutMs = DEFAULT_TIMEOUT_MS }) {
    const page = await this.ensureOpen()
    const { locator, frame } = await this.resolveLocator(page, { ref, selector, timeoutMs })
    await this.inspectTarget(locator, timeoutMs)

    this.dirty = true
    await locator.click({ timeout: timeoutMs })
    await page.waitForLoadState('domcontentloaded', { timeout: 3000 }).catch(() => {})
    return this.pageActionResult(page, frame)
  }

  async pageActionResult(page, frame = page) {
    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      url: sanitizeUrl(page.url()),
      title: await page.title().catch(() => ''),
      ...(frame !== page ? { frameUrl: sanitizeFrameUrl(frame.url()) } : {}),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  async guardSecretTarget(page, frame, locator, timeoutMs, { mark }) {
    // Approved fills hold a node handle. They never need a DOM marker that
    // could be copied to a replacement field while the provider responds.
    const marker = mark ? randomUUID() : null
    if (marker) {
      await locator.evaluate((el, token) => {
        if (typeof el.setAttribute === 'function')
          el.setAttribute('data-cairn-target', token)
      }, marker, { timeout: timeoutMs }).catch(() => {})
    }

    let frameDocument = null
    if (frame !== page) {
      try {
        frameDocument = await withTimeout(frame.evaluate(() => ({
          href: location.href,
          timeOrigin: performance.timeOrigin,
        })), timeoutMs, 'Frame state check')
      }
      catch {
        frameDocument = null
      }

      if (!frameDocument)
        throw new Error('The target frame changed before a secret could be read; nothing was typed. Take a new snapshot and retry.')
    }

    return {
      page,
      frame,
      marker,
      timeoutMs,
      frameDocument,
      pageUrl: page.url(),
      documentSeq: this.lastDocuments.get(page)?.seq,
    }
  }

  async isGuardedDocumentCurrent(guard) {
    const { page, frame } = guard
    if (page.isClosed() || page !== this.activePage || page.url() !== guard.pageUrl || this.lastDocuments.get(page)?.seq !== guard.documentSeq)
      return false
    if (frame !== page) {
      if (typeof frame.isDetached === 'function' && frame.isDetached())
        return false
      if (typeof frame.page === 'function' && frame.page() !== page)
        return false
      let frameDocument
      try {
        frameDocument = await withTimeout(frame.evaluate(() => ({
          href: location.href,
          timeOrigin: performance.timeOrigin,
        })), guard.timeoutMs, 'Frame state check')
      }
      catch {
        return false
      }

      if (!frameDocument || !guard.frameDocument || frameDocument.href !== guard.frameDocument.href || frameDocument.timeOrigin !== guard.frameDocument.timeOrigin)
        return false
    }

    return true
  }

  async resolveGuardedTarget(guard) {
    if (!(await this.isGuardedDocumentCurrent(guard)))
      return null
    const { frame, marker } = guard
    const locator = frame.locator(`[data-cairn-target="${marker}"]`).first()
    if (typeof locator.count === 'function') {
      try {
        if (await withTimeout(locator.count(), guard.timeoutMs, 'Secret target check') === 0)
          return null
      }
      catch {
        return null
      }
    }

    return locator
  }

  // Pages may replace the input while the secret is typed. Enter carries no secret, so it can
  // follow the original locator as long as the document is still the one that was checked.
  async submitSecret(guard, original, timeoutMs) {
    const { page, frame, marker } = guard
    try {
      const marked = frame.locator(`[data-cairn-target="${marker}"]`).first()
      const replaced = typeof marked.count === 'function' && await withTimeout(marked.count(), timeoutMs, 'Submit target check') === 0
      if (replaced && !(await this.isGuardedDocumentCurrent(guard)))
        throw new Error('The page changed.')
      await (replaced ? original : marked).press('Enter', { timeout: timeoutMs })
    }
    catch {
      throw new Error('The secret was typed, but pressing Enter to submit failed. Do not read or type it again: take a snapshot, then submit with browser_click or browser_press if needed.')
    }

    await page.waitForLoadState('domcontentloaded', { timeout: 5000 }).catch(() => {})
  }

  async clearTargetMarker(guard) {
    const locator = guard.frame.locator(`[data-cairn-target="${guard.marker}"]`).first()
    await locator.evaluate((el, token) => {
      if (el.getAttribute?.('data-cairn-target') === token)
        el.removeAttribute('data-cairn-target')
    }, guard.marker, { timeout: 500 }).catch(() => {})
  }

  // Hold a node handle across the provider read. Re-resolving a selector or
  // marker after navigation could type a private value into a different field.
  async fillApproved(guard, locator, selector, requestId) {
    const url = new URL(guard.pageUrl)
    if (url.protocol !== 'https:' || guard.frame !== guard.page)
      throw new Error('Private fills require an HTTPS page and a top-level input.')

    const field = await locator.elementHandle({ timeout: guard.timeoutMs })
    const destination = { pageOrigin: url.origin, selector }
    // A framework may reuse a disabled input for another field when it becomes
    // editable. Check and write synchronously in one browser task. A separate
    // actionability wait could outlive both the selector and the document check.
    const apply = async value => await this.isGuardedDocumentCurrent(guard)
      && await field.evaluate((el, target) => {
        const candidates = document.querySelectorAll(target.selector)
        if (location.origin !== target.pageOrigin || !(el instanceof HTMLInputElement)
          || !el.isConnected || candidates.length !== 1 || candidates[0] !== el
          || el.readOnly || el.matches(':disabled') || el.closest('[inert], [aria-disabled="true"]')
          || !['password', 'text', 'email', 'tel', 'search', 'url', 'number'].includes(el.type)
          || !el.getClientRects().length || getComputedStyle(el).visibility !== 'visible') {
          return false
        }

        if (typeof target.value === 'string') {
          // Use the native setter so controlled inputs see the subsequent input event.
          const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set
          setter.call(el, target.value)
          el.setAttribute('data-cairn-secret', '1')
          if (el.value !== target.value) {
            setter.call(el, '')
            return false
          }

          el.dispatchEvent(new Event('input', { bubbles: true, composed: true }))
          el.dispatchEvent(new Event('change', { bubbles: true }))
        }

        return true
      }, { ...destination, value }).catch(() => false)
    try {
      if (!await apply())
        throw new Error('Choose a unique, editable top-level input on the approved site.')

      const text = await this.readApproved({ leaseId: this.leaseId, requestId, ...destination })
      this.redactor.remember(text)
      await this.checkAuthority()
      if (!await apply(text))
        throw new Error('The private fill target changed or is unavailable. Check request status before retrying.')

      this.dirty = true
      return { ok: true, filledFromSecret: true }
    }
    finally {
      await field.dispose().catch(() => {})
    }
  }

  async fill({
    ref,
    selector,
    value,
    secret,
    submit = false,
    timeoutMs = DEFAULT_TIMEOUT_MS,
  }) {
    if ((value === undefined) === (secret === undefined))
      throw new Error('browser_fill needs exactly one of value (plain text) or secret (1Password reference or local file).')
    const isSecret = secret !== undefined
    if (isSecret)
      validateSecretSource(secret)
    if (secret?.requestId && (ref || !selector || submit))
      throw new Error('Use the approved CSS selector without ref or submit.')
    const page = await this.ensureOpen()
    const resolved = await this.resolveLocator(page, { ref, selector, timeoutMs })
    let locator = resolved.locator
    // Check the target before reading a secret, so a wrong target spends no quota.
    try {
      await this.inspectTarget(locator, timeoutMs)
    }
    catch (error) {
      if (isSecret && selector && /timeout/i.test(String(error?.message || ''))) {
        throw new Error(`No active-page element matched selector ${selector} within ${timeoutMs}ms. To fill a secret into a child-frame field, take a browser_snapshot and use its ref.`)
      }

      throw error
    }

    const guard = isSecret
      ? await this.guardSecretTarget(page, resolved.frame, locator, timeoutMs, { mark: !secret.requestId })
      : null

    try {
      if (secret?.requestId)
        return await this.fillApproved(guard, locator, selector, secret.requestId)

      let text = value
      if (isSecret) {
        text = secret.file !== undefined
          ? await readSecretFile(secret, { forbiddenRoots: [this.tempBase, this.downloadStaging, this.uploadStaging] })
          : await this.readSecret({ accountId: secret.accountId, reference: secret.reference })
        this.redactor.remember(text)
        // Reading a secret can take seconds: type it only into the exact element checked.
        await this.checkAuthority()
        locator = await this.resolveGuardedTarget(guard)
        if (!locator)
          throw new Error('The page changed while the secret was read; nothing was typed. Take a new snapshot and retry.')
      }

      this.dirty = true
      try {
        if (isSecret) {
          await locator.evaluate((el) => {
            if (typeof el.setAttribute === 'function')
              el.setAttribute('data-cairn-secret', '1')
          }, undefined, { timeout: timeoutMs }).catch(() => {})
        }

        await locator.fill(text, { timeout: timeoutMs })
        if (submit && !isSecret) {
          await locator.press('Enter', { timeout: timeoutMs })
          await page.waitForLoadState('domcontentloaded', { timeout: 5000 }).catch(() => {})
        }
      }
      catch (error) {
        if (!isSecret)
          throw error
        throw new Error('Failed to fill the secret into the target field.')
      }

      if (submit && isSecret)
        await this.submitSecret(guard, resolved.locator, timeoutMs)
    }
    finally {
      if (guard?.marker)
        await this.clearTargetMarker(guard)
    }

    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      ok: true,
      ...(isSecret ? { filledFromSecret: true } : {}),
      url: sanitizeUrl(page.url()),
      ...(resolved.frame !== page ? { frameUrl: sanitizeFrameUrl(resolved.frame.url()) } : {}),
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
    const { locator, frame } = await this.resolveLocator(page, { ref, selector, timeoutMs })
    await this.inspectTarget(locator, timeoutMs)
    this.dirty = true
    await locator.selectOption(value, { timeout: timeoutMs })
    return this.redactor.redactValue({
      ok: true,
      ...(frame !== page ? { frameUrl: sanitizeFrameUrl(frame.url()) } : {}),
    })
  }

  async press({ key }) {
    const page = await this.ensureOpen()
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
    if (selector || text) {
      await this.waitForVisibleMatch(
        page,
        candidate => selector ? candidate.locator(selector) : candidate.getByText(text),
        { timeoutMs, description: selector ? `selector ${selector}` : `text ${JSON.stringify(text)}` },
      )
    }
    else if (urlContains) {
      await page.waitForURL(url => url.toString().includes(urlContains), { timeout: timeoutMs })
    }
    else {
      await page.waitForTimeout(Math.min(timeoutMs, 5000))
    }

    return this.pageActionResult(page)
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

    return this.pageActionResult(page)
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
      this.snapshotRefs.clear()
      return { ok: true, index: this.context.pages().length - 1 }
    }

    if (typeof index !== 'number' || index < 0 || index >= pages.length)
      throw new Error('Choose a valid tab index.')
    if (action === 'select') {
      this.activePage = pages[index]
      this.snapshotRefs.clear()
      await this.activePage.bringToFront().catch(() => {})
      return this.redactor.redactValue({ ok: true, index, url: sanitizeUrl(this.activePage.url()) })
    }

    if (action === 'close') {
      const closing = pages[index]
      // Chrome exits with its last tab, and session cookies with it.
      if (pages.length === 1)
        this.attachPage(await this.context.newPage())
      const wasActive = closing === this.activePage
      const closingHadRefs = [...this.snapshotRefs.values()].some(target => target.page === closing)
      await closing.close()
      const remaining = this.context ? this.context.pages().filter(candidate => !candidate.isClosed()) : []
      // Closing another tab keeps the active one. When the active tab closes, its
      // close listener already handed control to the opener; otherwise use the last tab.
      if (!this.activePage || this.activePage.isClosed())
        this.activePage = remaining[remaining.length - 1] || null
      if (wasActive || closingHadRefs || !this.activePage)
        this.snapshotRefs.clear()
      return { ok: true, remainingTabs: remaining.length, activeTabIndex: remaining.indexOf(this.activePage) }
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
                message: sanitizeUrlsInText(this.redactor.redactString(String(item?.message || 'Page error'))),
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

    // Mask password, OTP, PIN, secret-filled, and remembered-secret inputs across the main
    // document and every active frame. Fail closed if masking cannot be verified.
    const secrets = [...this.redactor.secrets]
    const rawFrames = typeof page.frames === 'function' ? page.frames() : []
    const targets = []
    const mainFrame = typeof page.mainFrame === 'function' ? page.mainFrame() : null
    if (typeof page.evaluate === 'function')
      targets.push(page)
    for (const frame of rawFrames) {
      if (!frame || frame === mainFrame || frame === page)
        continue
      if (typeof frame.isDetached === 'function' && frame.isDetached())
        continue
      if (typeof frame.evaluate !== 'function')
        continue
      // Same-origin about:blank/srcdoc frames can hold fields too: inspect them as well.
      targets.push(frame)
    }

    const maskedTargets = []
    const maskLocators = []
    try {
      const maskTarget = async (target) => {
        // Registered first: a mask applied after the time limit must still be restored.
        maskedTargets.push(target)
        const count = await withTimeout(target.evaluate((knownSecrets) => {
          const restored = []
          const splitWords = input => String(input || '').replace(/([a-z0-9])([A-Z])/g, '$1 $2').replace(/[_.]+/g, ' ')
          const sensitiveRe = /\b(?:otp|totp|2fa|mfa|pin|cvv|cvc|pass(?:word|wd|code)?|secret|token|sid|sessid|session(?:id)?|phpsessid|jsessionid|csrf|xsrf)\b|one[-_\s]?time[-_\s]?code|verification[-_\s]?code|security[-_\s]?code|auth(?:entication)?[-_\s]?code|code\s+de\s+v[ée]rification|code\s+de\s+s[ée]curit[ée]/i
          for (const el of document.querySelectorAll('input, textarea, [data-cairn-secret="1"]')) {
            const type = String(el.type || el.getAttribute('type') || '').toLowerCase()
            const ac = String(el.getAttribute('autocomplete') || '').toLowerCase()
            const id = el.id || ''
            const label = id ? (document.querySelector(`label[for="${CSS.escape(id)}"]`)?.textContent?.trim() || '') : ''
            const meta = splitWords(`${el.name || ''} ${id} ${el.getAttribute('aria-label') || ''} ${el.getAttribute('placeholder') || ''} ${label}`)
            const val = typeof el.value === 'string' ? el.value : ''
            const hasSecret = val.length > 0 && knownSecrets.some(s => val.includes(s))
            let isSplitCode = false
            if (el.getAttribute('maxlength') === '1') {
              const inputMode = String(el.getAttribute('inputmode') || '').toLowerCase()
              const pattern = el.getAttribute('pattern') || ''
              const group = el.closest('fieldset, [role="group"], form, div, section')
              const singleInputs = group ? group.querySelectorAll('input[maxlength="1"]').length : 0
              const groupMeta = group ? splitWords(`${group.id || ''} ${typeof group.className === 'string' ? group.className : ''} ${group.getAttribute('aria-label') || ''}`) : ''
              isSplitCode = inputMode === 'numeric' || type === 'tel' || type === 'number' || /0-9|\\d/.test(pattern) || singleInputs >= 4 || sensitiveRe.test(groupMeta) || /\b(?:code|verif|auth|digit)\b/i.test(groupMeta)
            }

            if (
              el.getAttribute('data-cairn-secret') === '1'
              || type === 'password'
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
              el.setAttribute('data-cairn-mask', '1')
              el.style.color = 'transparent'
              el.style.backgroundColor = '#111111'
              restored.push([el, prevColor, prevBg])
            }
          }

          window.__cairnScreenshotRestore = () => {
            for (const [el, prevColor, prevBg] of restored) {
              el.removeAttribute('data-cairn-mask')
              el.style.color = prevColor
              el.style.backgroundColor = prevBg
            }
          }

          return restored.length
        }, secrets), SCREENSHOT_MASK_TIMEOUT_MS, 'Screenshot masking')

        if (count > 0 && typeof target.locator === 'function')
          maskLocators.push(target.locator('[data-cairn-mask="1"]'))
      }

      try {
        await Promise.all(targets.map(maskTarget))
      }
      catch (error) {
        if (!/timed out after/.test(String(error?.message || '')))
          throw error
        throw new Error('The page or one of its frames is not responding, so sensitive fields could not be masked; no screenshot was taken. Use browser_snapshot, or retry later.')
      }

      const screenshotOptions = { path: destination, fullPage, type: 'png' }
      if (maskLocators.length > 0)
        screenshotOptions.mask = maskLocators
      await page.screenshot(screenshotOptions)
    }
    finally {
      await Promise.all(maskedTargets.map(target => withTimeout(target.evaluate(() => {
        if (typeof window.__cairnScreenshotRestore === 'function') {
          window.__cairnScreenshotRestore()
          delete window.__cairnScreenshotRestore
        }
      }), FRAME_EVALUATION_TIMEOUT_MS, 'Screenshot restore').catch(() => {})))
    }

    await chmod(destination, 0o600).catch(() => {})
    return this.redactor.redactValue({
      ok: true,
      path: destination,
      url: sanitizeUrl(page.url()),
    })
  }

  // Owner decision (ADR-0101): browser_evaluate runs arbitrary agent JavaScript in
  // the current page. It may read the DOM, page-visible cookies and Web Storage.
  // There is deliberately no API blocklist or script analysis: the controls are the
  // browser grant checked before every call (ensureOpen/checkAuthority), redaction
  // of known Cairn secrets in the result, and size/duration limits.
  // Known secrets never enter the page: the main world belongs to page scripts, so
  // masking happens in this process only.
  async evaluate({
    expression,
    world = 'isolated',
    timeoutMs = DEFAULT_EVALUATE_TIMEOUT_MS,
    maxLength = DEFAULT_EVALUATE_MAX_LENGTH,
  } = {}) {
    if (typeof expression !== 'string' || !expression.trim())
      throw new Error('browser_evaluate requires a non-empty JavaScript expression or function.')
    if (expression.length > MAX_EVALUATE_SOURCE_LENGTH)
      throw new Error(`browser_evaluate source exceeds ${MAX_EVALUATE_SOURCE_LENGTH} characters.`)
    if (world !== 'isolated' && world !== 'main')
      throw new Error('browser_evaluate world must be "isolated" or "main".')
    const budget = Math.max(100, Math.min(Number(timeoutMs) || DEFAULT_EVALUATE_TIMEOUT_MS, MAX_EVALUATE_TIMEOUT_MS))
    const limit = Math.max(100, Math.min(Number(maxLength) || DEFAULT_EVALUATE_MAX_LENGTH, MAX_EVALUATE_MAX_LENGTH))
    const page = await this.ensureOpen()
    // Arbitrary JavaScript can change cookies, Web Storage or navigate.
    this.dirty = true

    let timer
    // Wait for the page's DevTools session before running: once a loop blocks the page's
    // script thread, Chrome can no longer set one up, but an attached one can still
    // terminate the running script.
    const interrupter = await this.interrupterFor(page)
    const evaluation = page.evaluate(async ({
      source,
      budget: limitMs,
      transferCap,
    }) => {
      // Indirect eval runs in global scope. Patchright evaluates through the
      // DevTools protocol, so this works under strict CSP (no 'unsafe-eval').
      // eslint-disable-next-line no-eval
      let value = (0, eval)(`(${source}
)`)
      if (typeof value === 'function')
        value = value()
      let deadline
      try {
        value = await Promise.race([
          Promise.resolve(value),
          new Promise((_, reject) => {
            deadline = setTimeout(() => reject(new Error(`browser_evaluate timed out after ${limitMs} ms.`)), limitMs)
          }),
        ])
      }
      finally {
        clearTimeout(deadline)
      }

      // JSON conversion that keeps shared references (only real ancestor cycles
      // become "[Circular]") and bounds depth and node count.
      const ancestors = new Set()
      let nodes = 0
      const convert = (entry, depth) => {
        if (typeof entry === 'bigint')
          return `${entry}n`
        if (typeof entry === 'function' || typeof entry === 'symbol')
          return `[${typeof entry}]`
        if (entry === null || typeof entry !== 'object')
          return entry
        if (typeof Node !== 'undefined' && entry instanceof Node) {
          if (entry.nodeType === 1) {
            const id = entry.id ? `#${entry.id}` : ''
            return `[Element <${entry.tagName.toLowerCase()}${id}>]`
          }

          return `[Node ${entry.nodeName}]`
        }

        if (ancestors.has(entry))
          return '[Circular]'
        if (depth > 100 || ++nodes > 200000)
          return '[Truncated]'
        ancestors.add(entry)
        try {
          if (typeof entry.toJSON === 'function')
            return convert(entry.toJSON(), depth + 1)
          if (entry instanceof Error)
            return { name: entry.name, message: entry.message }
          if (entry instanceof Map)
            return convert(Object.fromEntries(entry), depth + 1)
          if (entry instanceof Set)
            return convert([...entry], depth + 1)
          if (Array.isArray(entry)) {
            return entry.map((item) => {
              const converted = convert(item, depth + 1)
              return converted === undefined ? null : converted
            })
          }

          const output = {}
          for (const key of Object.keys(entry)) {
            let converted
            try {
              converted = convert(entry[key], depth + 1)
            }
            catch {
              converted = '[Unreadable]'
            }

            if (converted !== undefined)
              output[key] = converted
          }

          return output
        }
        finally {
          ancestors.delete(entry)
        }
      }

      const type = value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value
      const json = value === undefined ? undefined : JSON.stringify(convert(value, 0))
      if (json === undefined)
        return { type, json: null, length: 0 }
      return { type, json: json.length > transferCap ? json.slice(0, transferCap) : json, length: json.length }
    }, { source: expression, budget, transferCap: MAX_EVALUATE_TRANSFER_LENGTH }, { isolatedContext: world === 'isolated' })

    let raw
    let blocked = false
    try {
      raw = await Promise.race([
        evaluation,
        new Promise((_, reject) => {
          // The in-page deadline did not fire: the tab's script thread is blocked.
          timer = setTimeout(() => {
            blocked = true
            reject(new Error(`browser_evaluate timed out after ${budget} ms.`))
          }, budget + 1000)
        }),
      ])
    }
    catch (error) {
      if (blocked)
        await interrupter.interrupt()
      const message = String(error?.message || error || 'browser_evaluate failed').split('\n')[0]
      throw new Error(this.redactor.redactString(message).slice(0, 2000))
    }
    finally {
      clearTimeout(timer)
    }

    // Mask before truncating so a secret is never cut into an unmasked prefix.
    const json = this.redactor.redactString(raw.json ?? 'null')
    const truncated = raw.length > raw.json?.length || json.length > limit
    let result
    if (truncated) {
      result = json.slice(0, limit)
    }
    else {
      try {
        result = this.redactor.redactValue(JSON.parse(json))
      }
      catch {
        result = json
      }
    }

    const captcha = await inspectPageCaptcha(page)
    return this.redactor.redactValue({
      url: sanitizeUrl(page.url()),
      world,
      type: raw.json === null ? 'undefined' : raw.type,
      ...(truncated ? { truncated: true, resultLength: raw.length, resultJsonPrefix: result } : { result }),
      ...(captcha ? { humanVerification: captcha } : {}),
    })
  }

  // A timed-out synchronous script keeps the tab's JavaScript thread busy: stop it
  // so the tab and later tool calls recover. Already-scheduled asynchronous work
  // (timers, pending promises) cannot be cancelled from outside the page.
  async interrupterFor(page) {
    const bounded = (promise, ms) => Promise.race([promise, new Promise(resolve => setTimeout(resolve, ms))])
    const cdp = await bounded(this.devtools.get(page), 5000)

    return {
      // Terminates the script blocking the page; the evaluation then rejects.
      interrupt: async () => {
        await bounded(cdp?.send('Runtime.terminateExecution').catch(() => {}), 5000)
      },
    }
  }

  async saveSession() {
    if (!this.context || !this.userDataDir)
      return { ok: true, saved: false, reason: 'No active browser session.' }
    await this.checkAuthority()
    // Let in-progress downloads finish (bounded). Saving relaunches Chromium, which
    // would cancel them: refuse instead and keep the browser open.
    await this.waitForDownloads(this.downloads, this.closeDownloadWaitMs)
    const downloading = this.downloads.filter(record => record.state === 'in_progress')
    if (downloading.length > 0) {
      throw new Error(`browser_save_session was not run: ${downloading.length} download(s) still in progress (${downloading.map(record => record.suggestedFileName || record.id).join(', ')}). Nothing was closed. Wait with browser_downloads (waitMs), then retry.`)
    }

    // Remember every HTTP(S) tab in order and which one is active, so the relaunch
    // restores the same tabs. Unsaved page state (form input, sessionStorage,
    // scroll position, per-tab history) is not preserved.
    const activeBefore = this.activePage && !this.activePage.isClosed() ? this.activePage : null
    const tabsToRestore = []
    let activeRestoreIndex = -1
    for (const openPage of this.openPages()) {
      const url = openPage.url()
      if (!url.startsWith('http://') && !url.startsWith('https://'))
        continue
      if (openPage === activeBefore)
        activeRestoreIndex = tabsToRestore.length
      tabsToRestore.push(url)
    }

    if (activeRestoreIndex < 0 && tabsToRestore.length > 0)
      activeRestoreIndex = tabsToRestore.length - 1
    // Flush Chromium SQLite cookie/storage WAL cleanly by closing pages and context,
    // waiting for NetworkService journals to commit, packing/uploading, then reopening.
    await closeContextAndFlush(this.context, this.userDataDir)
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
        // Never relaunch Chromium or revisit authenticated URLs after a denied or failed
        // save: tear down like a revocation (lease, profile, transfers, download records).
        await this.terminateRevokedSession()
        throw error
      }
    }

    const failedTabs = []
    try {
      this.context = await this.launchContext(this.userDataDir)
      await this.prepareContext(this.context, this.userDataDir)
      const firstPage = await this.attachContextPages(this.context)
      const restored = [firstPage]
      for (let index = 1; index < tabsToRestore.length; index++) {
        const created = await this.context.newPage()
        this.attachPage(created)
        restored.push(created)
      }

      for (const [index, url] of tabsToRestore.entries()) {
        try {
          await restored[index].goto(url, { waitUntil: 'domcontentloaded' })
        }
        catch (error) {
          failedTabs.push({
            index,
            url: sanitizeUrl(url),
            error: sanitizeUrlsInText(this.redactor.redactString(String(error?.message || 'navigation failed'))).split('\n')[0].slice(0, 300),
          })
        }
      }

      this.activePage = restored[Math.max(0, activeRestoreIndex)]
      await this.activePage.bringToFront?.().catch(() => {})
      // Re-navigating after reopening can rotate session cookies; ensure close() persists them.
      if (tabsToRestore.length > 0)
        this.dirty = true
    }
    catch (relaunchError) {
      // Never leave a usable browser without its lease, nor plaintext profile files.
      await this.terminateRevokedSession()
      throw relaunchError
    }

    return this.redactor.redactValue({
      ok: true,
      saved: Boolean(persisted),
      revision: this.profileRevision,
      restoredTabs: tabsToRestore.length - failedTabs.length,
      activeTabIndex: tabsToRestore.length > 0 ? Math.max(0, activeRestoreIndex) : 0,
      ...(failedTabs.length > 0 ? { failedTabs } : {}),
    })
  }

  async close() {
    if (this.closing)
      return this.closing
    this.closing = (async () => {
      await this.waitForDownloads(this.downloads, this.closeDownloadWaitMs)
      const {
        context,
        userDataDir,
        tempBase,
        leaseId,
        dirty,
      } = this.detachContext()

      let saved = false
      try {
        if (context)
          await closeContextAndFlush(context, userDataDir)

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
        await this.discardDownloadStaging()
        await this.discardUploadStaging()
        this.downloads = []
        this.pendingNavigations.clear()
        this.closing = null
      }

      return { ok: true, saved, revision: this.profileRevision }
    })()
    return this.closing
  }
}
