// Detects CAPTCHA and human-verification gates so agents can recognize and solve them
// with the normal browser tools (including widgets inside child frames).

const FRAME_SIGNAL_TIMEOUT_MS = 1000

function evaluateSignalsWithTimeout(target) {
  let timer
  return Promise.race([
    evaluateFrameCaptchaSignals(target),
    new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error('CAPTCHA signal evaluation timed out.')), FRAME_SIGNAL_TIMEOUT_MS)
    }),
  ]).finally(() => clearTimeout(timer))
}

const CAPTCHA_URL_PATTERNS = [
  { kind: 'cloudflare_turnstile', pattern: /challenges\.cloudflare\.com|\/cdn-cgi\/challenge-platform/i },
  { kind: 'recaptcha', pattern: /(?:google\.com|recaptcha\.net)\/recaptcha/i },
  { kind: 'hcaptcha', pattern: /hcaptcha\.com\/(?:captcha|1\/api)/i },
  { kind: 'datadome', pattern: /captcha-delivery\.com|geo\.captcha-delivery\.com/i },
  { kind: 'arkose', pattern: /arkoselabs\.com|funcaptcha\.com/i },
  { kind: 'aws_waf', pattern: /awswaf\.com\/.*captcha|captcha\.awswaf\.com/i },
]

const CAPTCHA_SELECTOR_PATTERNS = [
  'cf-turnstile',
  'challenges.cloudflare.com',
  'captcha-delivery.com',
  'data-sitekey',
  'data-captcha',
  'challenge-running',
  'challenge-stage',
  'g-recaptcha',
  'h-captcha',
  'recaptcha',
  'hcaptcha',
  'altcha-widget',
  'funcaptcha',
  'arkose',
  'datadome',
  'captcha-container',
]

const CAPTCHA_TITLE_PATTERNS = [
  /just a moment\.{0,3}/i,
]

const CAPTCHA_TEXT_PATTERNS = [
  /verify\s+(?:that\s+)?you\s+are\s+(?:a\s+)?human/i,
  /confirm\s+(?:that\s+)?you\s+are\s+(?:a\s+)?human/i,
  /prove\s+(?:that\s+)?you(?:'|’| a)?re\s+(?:a\s+)?human/i,
  /human\s+verification/i,
  /checking\s+if\s+the\s+site\s+connection\s+is\s+secure/i,
  /v[ée]rifiez\s+que\s+vous\s+[êe]tes\s+(?:un\s+|une\s+)?humain/i,
  /confirmez\s+que\s+vous\s+[êe]tes\s+(?:un\s+|une\s+)?humain/i,
  /je\s+ne\s+suis\s+pas\s+un\s+robot/i,
  /i(?:'|’| a)?m\s+not\s+a\s+robot/i,
  /complete\s+the\s+(?:security|verification)\s+check/i,
  /please\s+complete\s+the\s+captcha/i,
  /veuillez\s+compl[ée]ter\s+le\s+captcha/i,
  /attention\s+required!\s*\|\s*cloudflare/i,
  /press\s*&\s*hold\s+to\s+confirm\s+you\s+are\s+(?:a\s+)?human/i,
]

export function isCaptchaSelector(selector) {
  if (typeof selector !== 'string')
    return false
  const lower = selector.toLowerCase()
  return CAPTCHA_SELECTOR_PATTERNS.some(token => lower.includes(token))
}

export function detectCaptchaFromMetadata({
  url = '',
  title = '',
  frameUrls = [],
  selectors = [],
  text = '',
}) {
  for (const candidate of [url, ...frameUrls]) {
    for (const { kind, pattern } of CAPTCHA_URL_PATTERNS) {
      if (pattern.test(candidate)) {
        return {
          required: true,
          kind,
          reason: `Human verification (${kind}) detected on this page.`,
        }
      }
    }
  }

  for (const sel of selectors) {
    if (isCaptchaSelector(sel)) {
      return {
        required: true,
        kind: 'captcha_widget',
        reason: `Human verification widget (${sel}) detected on this page.`,
      }
    }
  }

  for (const pattern of CAPTCHA_TITLE_PATTERNS) {
    if (pattern.test(title)) {
      return {
        required: true,
        kind: 'human_verification',
        reason: 'Human verification challenge detected on this page.',
      }
    }
  }

  const combinedText = `${title}\n${text}`
  for (const pattern of CAPTCHA_TEXT_PATTERNS) {
    if (pattern.test(combinedText)) {
      return {
        required: true,
        kind: 'human_verification',
        reason: 'Human verification challenge detected on this page.',
      }
    }
  }

  return { required: false, kind: null, reason: null }
}

async function evaluateFrameCaptchaSignals(target) {
  return target.evaluate(() => {
    const checks = [
      '.cf-turnstile',
      '#challenge-running',
      '#challenge-stage',
      '.g-recaptcha',
      '#g-recaptcha',
      '.h-captcha',
      'altcha-widget',
      'iframe[src*="recaptcha"]',
      'iframe[src*="hcaptcha"]',
      'iframe[src*="challenges.cloudflare.com"]',
      'iframe[src*="captcha-delivery.com"]',
      'iframe[src*="arkoselabs.com"]',
      '[data-sitekey]',
      '[data-captcha]',
    ]
    const selectors = []
    for (const selector of checks) {
      const node = document.querySelector(selector)
      if (!node)
        continue
      const style = window.getComputedStyle(node)
      if (style.display !== 'none' && style.visibility !== 'hidden')
        selectors.push(selector)
    }

    // Collect visible text nodes (skipping scripts, styles, and hidden subtrees) so
    // long hidden DOM prefixes cannot push a visible human-verification challenge out.
    const ignoredTags = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE'])
    const chunks = []
    let collectedLen = 0
    if (document.body && typeof document.createTreeWalker === 'function') {
      const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT)
      while (collectedLen < 64000) {
        const textNode = walker.nextNode()
        if (!textNode)
          break
        let ancestor = textNode.parentElement
        let hidden = !ancestor
        while (ancestor && !hidden) {
          if (ignoredTags.has(ancestor.tagName)) {
            hidden = true
            break
          }

          const style = window.getComputedStyle(ancestor)
          if (style.display === 'none' || style.visibility === 'hidden') {
            hidden = true
            break
          }

          ancestor = ancestor.parentElement
        }

        if (hidden)
          continue
        const piece = (textNode.textContent || '').trim()
        if (!piece)
          continue
        chunks.push(piece)
        collectedLen += piece.length + 1
      }
    }

    const text = chunks.length > 0
      ? chunks.join(' ').slice(0, 64000)
      : (document.body?.textContent || '').slice(0, 64000)
    return { selectors, text }
  })
}

export async function inspectPageCaptcha(page) {
  const url = page.url()
  let title = ''
  try {
    title = await page.title()
  }
  catch {
    title = ''
  }

  const frames = typeof page.frames === 'function' ? page.frames() : []
  const frameUrls = frames.map(frame => frame.url()).filter(Boolean)
  const mainFrame = typeof page.mainFrame === 'function' ? page.mainFrame() : null
  const targets = [page]
  for (const frame of frames) {
    if (!frame || frame === mainFrame || frame === page)
      continue
    if (typeof frame.isDetached === 'function' && frame.isDetached())
      continue
    if (typeof frame.evaluate !== 'function')
      continue
    // about:blank and srcdoc frames are often populated by script: inspect them too.
    targets.push(frame)
  }

  // Bound every evaluation and run them concurrently so one blocked or detached
  // child frame cannot stall detection of the main page or other frames.
  const results = await Promise.all(targets.map(async (target) => {
    try {
      return await evaluateSignalsWithTimeout(target)
    }
    catch {
      return null
    }
  }))

  const allSelectors = []
  const allTexts = []
  for (const signals of results) {
    if (Array.isArray(signals?.selectors))
      allSelectors.push(...signals.selectors)
    if (typeof signals?.text === 'string' && signals.text)
      allTexts.push(signals.text)
  }

  const result = detectCaptchaFromMetadata({
    url,
    title,
    frameUrls,
    selectors: allSelectors,
    text: allTexts.join('\n'),
  })

  if (result.required) {
    return {
      humanVerificationRequired: true,
      kind: result.kind,
      reason: result.reason,
      directive: 'Solve this verification challenge with the normal browser tools (browser_snapshot, browser_screenshot, browser_click, browser_fill, browser_press, browser_wait, browser_evaluate). Ask the user via cairn_workspace.ask_questions only if you cannot complete it autonomously.',
    }
  }

  return null
}
