// Redacts secrets, blocks cookie/storage exfiltration, and sanitizes URLs.

const SENSITIVE_QUERY_KEYS = new Set([
  'token',
  'access_token',
  'refresh_token',
  'id_token',
  'auth',
  'authorization',
  'code',
  'key',
  'api_key',
  'apikey',
  'secret',
  'password',
  'passwd',
  'pwd',
  'session',
  'session_id',
  'sessionid',
  'sid',
  'jwt',
  'sig',
  'signature',
  'cookie',
  'otp',
  'totp',
])

// Session identifiers and anti-forgery tokens under their common names
// (PHPSESSID, JSESSIONID, ASPSESSIONID..., sessid, csrf_token, _xsrf...).
const SENSITIVE_KEY_RE = /token|secret|password|sess|csrf|xsrf|^cf(?:id|token)$/

// Forms in which a remembered secret can reappear in page data, URLs and errors.
function secretVariants(value) {
  const variants = new Set([value])
  try {
    variants.add(JSON.stringify(value).slice(1, -1))
  }
  catch {}

  try {
    variants.add(encodeURIComponent(value))
    variants.add(encodeURI(value))
    // application/x-www-form-urlencoded (form submissions): spaces become "+".
    variants.add(new URLSearchParams({ v: value }).toString().slice(2))
    variants.add(encodeURIComponent(value).replace(/%20/g, '+'))
  }
  catch {}

  return [...variants].filter(variant => variant.length >= 3)
}

export class SecretRedactor {
  constructor() {
    this.secrets = new Set()
    this.patterns = []
  }

  remember(value) {
    if (typeof value !== 'string' || value.length < 3 || this.secrets.has(value))
      return
    this.secrets.add(value)
    const all = new Set(this.patterns)
    for (const variant of secretVariants(value))
      all.add(variant)
    // Longest first so an encoded form is not partially masked by a shorter one.
    this.patterns = [...all].sort((left, right) => right.length - left.length)
  }

  forget() {
    this.secrets.clear()
    this.patterns = []
  }

  redactString(text) {
    if (typeof text !== 'string' || !text || this.patterns.length === 0)
      return text
    let output = text
    for (const pattern of this.patterns) {
      if (output.includes(pattern))
        output = output.split(pattern).join('[REDACTED]')
    }

    return output
  }

  redactValue(value) {
    if (typeof value === 'string')
      return this.redactString(value)
    if (Array.isArray(value))
      return value.map(item => this.redactValue(item))
    if (value && typeof value === 'object') {
      const output = {}
      for (const [key, entry] of Object.entries(value))
        output[key] = this.redactValue(entry)
      return output
    }

    return value
  }
}

// Sanitizes every http(s) URL embedded in free text (for example Playwright errors
// such as "net::ERR_... at https://host/cb?token=...").
export function sanitizeUrlsInText(text) {
  if (typeof text !== 'string' || !text)
    return text
  return text.replace(/\bhttps?:\/\/[^\s"'<>]+/gi, match => sanitizeUrl(match))
}

export function sanitizeUrl(raw) {
  try {
    const parsed = new URL(raw)
    if (parsed.username)
      parsed.username = 'redacted'
    if (parsed.password)
      parsed.password = 'redacted'
    for (const key of [...parsed.searchParams.keys()]) {
      const lower = key.toLowerCase()
      const value = parsed.searchParams.get(key) || ''
      if (SENSITIVE_QUERY_KEYS.has(lower) || SENSITIVE_KEY_RE.test(lower) || value.length >= 48)
        parsed.searchParams.set(key, '[REDACTED]')
    }

    // Path parameters carry session identifiers too (Java URL rewriting:
    // /portal;jsessionid=...): mask every ;key=value value.
    if (parsed.pathname.includes(';'))
      parsed.pathname = parsed.pathname.replace(/;([^/;=]*)=[^/;]*/g, ';$1=[REDACTED]')

    parsed.hash = ''
    return parsed.toString()
  }
  catch {
    return '[invalid-url]'
  }
}

export function assertSafeNavigationUrl(raw) {
  let parsed
  try {
    parsed = new URL(raw)
  }
  catch {
    throw new Error('Enter a valid http:// or https:// URL.')
  }

  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:')
    throw new Error('Only http:// and https:// URLs are allowed.')
  if (parsed.username || parsed.password)
    throw new Error('URLs must not contain embedded credentials.')
  return parsed.toString()
}
