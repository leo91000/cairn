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

const BLOCKED_EVAL_PATTERNS = [
  /\bdocument\s*\.\s*cookie\b/i,
  /\bcookieStore\b/i,
  /\blocalStorage\b/i,
  /\bsessionStorage\b/i,
  /\bindexedDB\b/i,
  /\bwindow\s*\.\s*caches\b/i,
  /\bself\s*\.\s*caches\b/i,
  /\bglobalThis\s*\.\s*caches\b/i,
  /\bcaches\s*\.\s*(?:open|keys|match)/i,
  /\bdocument\s*\[\s*['"`]cookie['"`]\s*\]/i,
  /\b(?:window|globalThis|self)\s*\[\s*['"`](?:localStorage|sessionStorage|indexedDB|cookieStore|caches)['"`]\s*\]/i,
]

export class SecretRedactor {
  constructor() {
    this.secrets = new Set()
  }

  remember(value) {
    if (typeof value === 'string' && value.length >= 4)
      this.secrets.add(value)
  }

  redactString(text) {
    if (typeof text !== 'string' || !text || this.secrets.size === 0)
      return text
    let output = text
    for (const secret of this.secrets) {
      if (output.includes(secret))
        output = output.split(secret).join('[REDACTED]')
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
      if (SENSITIVE_QUERY_KEYS.has(lower) || lower.includes('token') || lower.includes('secret') || lower.includes('password') || value.length >= 48)
        parsed.searchParams.set(key, '[REDACTED]')
    }

    parsed.hash = ''
    return parsed.toString()
  }
  catch {
    return '[invalid-url]'
  }
}

export function assertSafeEvaluateExpression(expression) {
  if (typeof expression !== 'string' || !expression.trim())
    throw new Error('Evaluation expression must be non-empty.')
  for (const pattern of BLOCKED_EVAL_PATTERNS) {
    if (pattern.test(expression))
      throw new Error('Access to browser cookies, localStorage, sessionStorage, indexedDB, or caches is forbidden.')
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
