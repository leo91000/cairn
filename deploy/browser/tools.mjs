export const BROWSER_TOOL_DEFINITIONS = [
  {
    name: 'browser_navigate',
    description: 'Open an HTTP(S) URL in the managed Patchright Chromium browser. Uses the agent\'s encrypted persistent profile automatically. Stops and reports humanVerificationRequired if a CAPTCHA or human verification gate appears.',
    inputSchema: {
      type: 'object',
      required: ['url'],
      additionalProperties: false,
      properties: {
        url: { type: 'string', minLength: 1, maxLength: 4096 },
        waitUntil: { type: 'string', enum: ['commit', 'domcontentloaded', 'load', 'networkidle'] },
        timeoutMs: { type: 'integer', minimum: 1000, maximum: 120000 },
      },
    },
  },
  {
    name: 'browser_snapshot',
    description: 'Inspect the current page via the DOM: returns URL, title, CAPTCHA/human-verification status, interactive elements with @eN references (password values redacted), and visible text. Console logs are intentionally unavailable under Patchright.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {
        maxLength: { type: 'integer', minimum: 500, maximum: 50000 },
        includeHidden: { type: 'boolean' },
      },
    },
  },
  {
    name: 'browser_click',
    description: 'Click an interactive element by snapshot ref (e.g. "@e3") or CSS selector. Refuses interacting with CAPTCHA or human-verification widgets/frames.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {
        ref: { type: 'string', minLength: 2, maxLength: 32 },
        selector: { type: 'string', minLength: 1, maxLength: 1000 },
        timeoutMs: { type: 'integer', minimum: 500, maximum: 60000 },
      },
    },
  },
  {
    name: 'browser_fill',
    description: 'Fill a non-secret text input by snapshot ref or CSS selector. Refuses password inputs; use browser_fill_secret with a Cairn secret reference (e.g. 1Password op://...) for passwords, OTPs, and credentials.',
    inputSchema: {
      type: 'object',
      required: ['value'],
      additionalProperties: false,
      properties: {
        ref: { type: 'string', minLength: 2, maxLength: 32 },
        selector: { type: 'string', minLength: 1, maxLength: 1000 },
        value: { type: 'string', maxLength: 20000 },
        submit: { type: 'boolean' },
        timeoutMs: { type: 'integer', minimum: 500, maximum: 60000 },
      },
    },
  },
  {
    name: 'browser_fill_secret',
    description: 'Fill a form field directly from a Cairn-managed secret reference (for example a granted 1Password service account and op://vault/item/field reference) without ever exposing the secret value to the conversation, logs, or DOM snapshot.',
    inputSchema: {
      type: 'object',
      required: ['accountId', 'reference'],
      additionalProperties: false,
      properties: {
        ref: { type: 'string', minLength: 2, maxLength: 32 },
        selector: { type: 'string', minLength: 1, maxLength: 1000 },
        plugin: { type: 'string', enum: ['onepassword'] },
        accountId: { type: 'string', minLength: 1, maxLength: 100 },
        reference: { type: 'string', minLength: 6, maxLength: 2000 },
        submit: { type: 'boolean' },
        timeoutMs: { type: 'integer', minimum: 500, maximum: 60000 },
      },
    },
  },
  {
    name: 'browser_select',
    description: 'Select an option in a <select> element by snapshot ref or CSS selector.',
    inputSchema: {
      type: 'object',
      required: ['value'],
      additionalProperties: false,
      properties: {
        ref: { type: 'string', minLength: 2, maxLength: 32 },
        selector: { type: 'string', minLength: 1, maxLength: 1000 },
        value: { type: 'string', maxLength: 1000 },
        timeoutMs: { type: 'integer', minimum: 500, maximum: 60000 },
      },
    },
  },
  {
    name: 'browser_press',
    description: 'Press a keyboard key on the active page (for example Enter, Tab, Escape, ArrowDown).',
    inputSchema: {
      type: 'object',
      required: ['key'],
      additionalProperties: false,
      properties: {
        key: { type: 'string', minLength: 1, maxLength: 64 },
      },
    },
  },
  {
    name: 'browser_wait',
    description: 'Wait for a selector, visible text, URL substring, or short delay, then check CAPTCHA/human-verification status.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {
        selector: { type: 'string', minLength: 1, maxLength: 1000 },
        text: { type: 'string', minLength: 1, maxLength: 500 },
        urlContains: { type: 'string', minLength: 1, maxLength: 1000 },
        timeoutMs: { type: 'integer', minimum: 100, maximum: 60000 },
      },
    },
  },
  {
    name: 'browser_history',
    description: 'Navigate browser history (back, forward, or reload).',
    inputSchema: {
      type: 'object',
      required: ['action'],
      additionalProperties: false,
      properties: {
        action: { type: 'string', enum: ['back', 'forward', 'reload'] },
        timeoutMs: { type: 'integer', minimum: 1000, maximum: 120000 },
      },
    },
  },
  {
    name: 'browser_tabs',
    description: 'List, select, open, or close browser tabs.',
    inputSchema: {
      type: 'object',
      required: ['action'],
      additionalProperties: false,
      properties: {
        action: { type: 'string', enum: ['list', 'select', 'new', 'close'] },
        index: { type: 'integer', minimum: 0, maximum: 64 },
      },
    },
  },
  {
    name: 'browser_network',
    description: 'Inspect recent browser network requests and responses (method, sanitized URL, status, resource type, failure). Cookies, Authorization headers, and bodies are never captured.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {
        limit: { type: 'integer', minimum: 1, maximum: 200 },
        statusMin: { type: 'integer', minimum: 100, maximum: 599 },
        failedOnly: { type: 'boolean' },
      },
    },
  },
  {
    name: 'browser_page_errors',
    description: 'Inspect uncaught JavaScript page errors captured on the page. Patchright omits console log capture.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {
        limit: { type: 'integer', minimum: 1, maximum: 100 },
        clear: { type: 'boolean' },
      },
    },
  },
  {
    name: 'browser_screenshot',
    description: 'Capture a PNG screenshot of the current page to a private file path (defaults to a private /tmp file). Do not publish screenshots containing sensitive account pages as public artifacts.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {
        path: { type: 'string', minLength: 1, maxLength: 4096 },
        fullPage: { type: 'boolean' },
      },
    },
  },
  {
    name: 'browser_query',
    description: 'Run a structured, read-only DOM query by CSS selector without executing arbitrary JavaScript (works under strict CSP and cannot access cookies or browser storage). Password input values are always redacted.',
    inputSchema: {
      type: 'object',
      required: ['selector'],
      additionalProperties: false,
      properties: {
        selector: { type: 'string', minLength: 1, maxLength: 500 },
        all: { type: 'boolean' },
        limit: { type: 'integer', minimum: 1, maximum: 50 },
        attributes: {
          type: 'array',
          items: { type: 'string', minLength: 1, maxLength: 100 },
          maxItems: 20,
        },
        includeHtml: { type: 'boolean' },
      },
    },
  },
  {
    name: 'browser_save_session',
    description: 'Flush and persist the encrypted browser profile to Cairn private storage immediately.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {},
    },
  },
  {
    name: 'browser_close',
    description: 'Close the browser cleanly, encrypt and persist the updated browser profile to Cairn, and remove temporary local profile files.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {},
    },
  },
]

export const BROWSER_TOOL_NAMES = BROWSER_TOOL_DEFINITIONS.map(tool => tool.name)
