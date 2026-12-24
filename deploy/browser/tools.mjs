export const BROWSER_TOOL_DEFINITIONS = [
  {
    name: 'browser_navigate',
    description: 'Open an HTTP(S) URL in the managed Patchright browser (Google Chrome). Uses the agent\'s encrypted persistent profile automatically. Reports a CAPTCHA or human-verification challenge in humanVerification without blocking interaction, so you can solve it with the browser tools. A URL that serves a file (or a PDF) is saved and reported in downloads.',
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
    description: 'Inspect the current page and its visible child frames via the light DOM: returns URL, title, CAPTCHA/human-verification status, interactive elements with @eN references (password values redacted; widgets inside child frames are included with a sanitized frameUrl and their refs work with the other browser tools), visible text, and truncated when output was cut. Hidden iframes are skipped unless includeHidden is true. Shadow roots, even open ones, are not traversed. Console logs are intentionally unavailable under Patchright.',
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
    description: 'Click an interactive element on the active page by snapshot ref (e.g. "@e3") or CSS selector. Refs from browser_snapshot also target child-frame controls, including CAPTCHA and human-verification widgets; CSS selectors intentionally apply only to the active page. Tabs opened by the click are reported in newTabs without becoming active. Files it downloads (including through a new tab, or a PDF shown in the browser) are saved and reported in downloads with path, fileName and sizeBytes.',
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
    description: 'Fill a text field by snapshot ref (page or child frame) or active-page CSS selector, with exactly one source. Child-frame fields require a snapshot ref; a secret with a CSS selector never falls back to a child frame. value: plain text, accepted in any field (passwords, one-time codes, CAPTCHA answers and card data included). secret: a credential Cairn reads and types into the page without returning it to you; it is masked in later results. Use secret whenever the credential is in 1Password or a local file, rather than reading it yourself to pass as value. 1Password: { "reference": "op://vault/item/password" }, or the current TOTP code with { "reference": "op://vault/item/one-time password?attribute=otp" }; accountId is needed only when several 1Password accounts are granted (the error lists them). Local file: { "file": "/path/.env", "key": "INDY_PASSWORD" } reads that variable of a .env file; without key the whole file is used, minus its final line break. For a code split across one-character fields, fill each field or click the first and use browser_press per character. submit presses Enter afterwards. Attach files with browser_upload.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {
        ref: { type: 'string', minLength: 2, maxLength: 32 },
        selector: { type: 'string', minLength: 1, maxLength: 1000 },
        value: { type: 'string', maxLength: 20000 },
        secret: {
          type: 'object',
          additionalProperties: false,
          description: 'Exactly one source: reference (1Password, with optional accountId) or file (with optional key).',
          properties: {
            reference: {
              type: 'string',
              pattern: '^op://',
              minLength: 6,
              maxLength: 2000,
            },
            accountId: { type: 'string', minLength: 1, maxLength: 100 },
            file: { type: 'string', minLength: 1, maxLength: 4096 },
            key: { type: 'string', minLength: 1, maxLength: 200 },
          },
        },
        submit: { type: 'boolean' },
        timeoutMs: { type: 'integer', minimum: 500, maximum: 60000 },
      },
    },
  },
  {
    name: 'browser_select',
    description: 'Select an option in a <select> element by snapshot ref or active-page CSS selector. Use a snapshot ref for child-frame selects; CSS selectors apply only to the active page.',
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
    description: 'Press a keyboard key or type one character on the active page (for example Enter, Tab, Escape, ArrowDown, or a digit of a one-time code).',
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
    description: 'Wait for a visible selector (including inside visible child frames), visible text, URL substring, or short delay, then report CAPTCHA/human-verification status.',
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
    description: 'List, select, open, or close browser tabs. Actions never switch tabs on their own: when an action opens a popup or target="_blank" tab, its result lists it in newTabs (index, sanitized URL, title), and you select it here. If the active tab closes itself (for example a sign-in popup), the action result reports activeTabClosed and the activeTab that regained control (its opener when still open).',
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
    description: 'Capture a PNG screenshot of the current page to a private file path (defaults to a private /tmp file), useful for inspecting visual challenges such as CAPTCHAs. Do not publish screenshots containing sensitive account pages as public artifacts.',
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
    name: 'browser_evaluate',
    description: 'Run arbitrary JavaScript in the current page and return the JSON-serialized result. Pass an expression (`document.title`) or a function, sync or async (`async () => { ... }`). Works under strict CSP in both worlds. world "isolated" (default) shares the DOM, page-visible cookies, localStorage and sessionStorage but not the page\'s JavaScript variables, and stays invisible to page scripts. world "main" runs alongside the page scripts and can read their globals (for example `window.appState`); use it only when you need them, because page scripts can observe it, which makes automation more detectable. Known Cairn secrets are redacted from the result; the result is capped by maxLength (truncated JSON is returned as resultJsonPrefix) and the call by timeoutMs: at the deadline a blocking synchronous loop is terminated, but timers, requests or promises the script already started keep running in the page. Tabs opened by the script are reported in newTabs. Prefer browser_snapshot for reading visible page content and refs.',
    inputSchema: {
      type: 'object',
      required: ['expression'],
      additionalProperties: false,
      properties: {
        expression: { type: 'string', minLength: 1, maxLength: 20000 },
        world: { type: 'string', enum: ['isolated', 'main'] },
        timeoutMs: { type: 'integer', minimum: 100, maximum: 60000 },
        maxLength: { type: 'integer', minimum: 100, maximum: 200000 },
      },
    },
  },
  {
    name: 'browser_upload',
    description: 'Attach one or more local files to a file field by snapshot ref (page or child frame) or active-page CSS selector. Use a snapshot ref for child-frame fields; CSS selectors apply only to the active page. The target can be an <input type="file"> (even hidden) or a button/label that opens the file chooser. Paths may be absolute or relative to the working directory; at most 20 regular files, 100 MiB each and 250 MiB in total. Files from the browser profile are refused. Several files require a field that accepts multiple files.',
    inputSchema: {
      type: 'object',
      required: ['paths'],
      additionalProperties: false,
      properties: {
        ref: { type: 'string', minLength: 2, maxLength: 32 },
        selector: { type: 'string', minLength: 1, maxLength: 1000 },
        paths: {
          type: 'array',
          minItems: 1,
          maxItems: 20,
          items: { type: 'string', minLength: 1, maxLength: 4096 },
        },
        timeoutMs: { type: 'integer', minimum: 500, maximum: 60000 },
      },
    },
  },
  {
    name: 'browser_downloads',
    description: 'List files downloaded in this browser session (id, state in_progress/completed/failed, fileName, path, sizeBytes, sanitized url, error). Actions already report the downloads they start and wait up to 60 s for them; use waitMs to wait longer for in-progress ones, or, when none is in progress, for a slow download to start and finish. Files are saved under a private agent-readable directory (CAIRN_BROWSER_DOWNLOAD_DIR, default <tmp>/cairn-browser-downloads) with sanitized unique names, limited to 256 MiB and 10 minutes each. They are not part of the persistent profile and are never published automatically.',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: {
        waitMs: { type: 'integer', minimum: 0, maximum: 300000 },
        clear: { type: 'boolean' },
      },
    },
  },
  {
    name: 'browser_save_session',
    description: 'Flush and persist the encrypted browser profile to Cairn private storage immediately. This closes and relaunches Chrome, then reopens every HTTP(S) tab in the same order with the same active tab. Unsaved page state is lost: form input in progress, sessionStorage, scroll position, per-tab back/forward history, and non-HTTP(S) tabs. Save after signing in, not in the middle of filling a form. While a download is still in progress (after waiting up to 30 s) the save is refused and nothing is closed: wait with browser_downloads, then retry.',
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
