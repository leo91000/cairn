// Google Chrome runs with a real window, drawn on a private virtual screen (Xvfb):
// nothing appears on the machine's own desktop, and sites see an ordinary desktop
// browser instead of a headless one.

import { Buffer } from 'node:buffer'
import { spawn } from 'node:child_process'
import { randomBytes, randomInt } from 'node:crypto'
import {
  mkdir,
  mkdtemp,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const MACOS = process.platform === 'darwin'
// A Mac uses its installed Chrome, with Cairn's own profile.
export const CHROME_EXECUTABLE = MACOS
  ? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
  : fileURLToPath(new URL('../chrome/chrome', import.meta.url))
export const SCREEN = { width: 1440, height: 900 }

const DISPLAY_START_TIMEOUT_MS = 10000
const MAX_DISPLAY_LOG_LENGTH = 2000
const DISPLAY_START_ATTEMPTS = 3

// One Xauthority entry valid for any host and display number (FamilyWild), so only
// processes that can read this private file may connect to the screen.
export function xauthorityEntry(cookie) {
  const field = (bytes) => {
    const length = Buffer.alloc(2)
    length.writeUInt16BE(bytes.length)
    return Buffer.concat([length, bytes])
  }

  return Buffer.concat([
    Buffer.from([0xFF, 0xFF]),
    field(Buffer.alloc(0)),
    field(Buffer.alloc(0)),
    field(Buffer.from('MIT-MAGIC-COOKIE-1')),
    field(cookie),
  ])
}

// Runs Xvfb until this process closes the script's input, which also happens when this
// process is killed: no screen outlives its browser. The script has its own process
// group, so a signal sent to the MCP server's group cannot take the screen away before
// Chrome has saved its session. When the script itself is signalled, `wait` returns at
// once and the cleanup below still runs.
const SUPERVISOR = `
directory=$1
shift
trap : TERM INT HUP
exec 4<&0
"$@" 4<&- </dev/null &
server=$!
{ read -r _; kill "$server"; } <&4 3>&- 2>/dev/null &
watcher=$!
wait "$server"
status=$?
kill "$server" "$watcher" 2>/dev/null
rm -rf "$directory"
exit "$status"
`

function displayReady(server) {
  return new Promise((resolve, reject) => {
    let output = ''
    let log = ''
    let timer = null
    const fail = (reason) => {
      clearTimeout(timer)
      const detail = log.trim().split('\n').at(-1)
      reject(new Error(`Xvfb ${reason}${detail ? `: ${detail}` : ''}`))
    }

    timer = setTimeout(fail, DISPLAY_START_TIMEOUT_MS, 'did not start in time')
    server.stderr.on('data', (chunk) => {
      log = `${log}${chunk}`.slice(-MAX_DISPLAY_LOG_LENGTH)
    })
    server.once('error', error => fail(`could not start (${error.code || error.message})`))
    server.once('exit', (code) => {
      // The shell's status for a command it cannot find.
      if (code === 127)
        log = ''
      fail(code === 127 ? 'is not installed' : `exited with status ${code}`)
    })
    // Xvfb reports its display once it accepts connections.
    server.stdio[3].on('data', (chunk) => {
      output += chunk
      if (output.includes('\n')) {
        clearTimeout(timer)
        resolve()
      }
    })
  })
}

// A native unit sees neither the desktop's sockets in /tmp nor its lock files, but
// shares its abstract sockets: a display number the desktop uses would take over the
// person's own X applications. Desktops count from 0, so stay far above.
function privateDisplayNumber() {
  return randomInt(1000, 50000)
}

export async function startVirtualDisplay(options) {
  // A window would appear on the desktop of the person who uses this Mac.
  if (MACOS)
    throw new Error('macOS has no private virtual screen')

  for (let attempt = 1; ; attempt++) {
    try {
      return await startXvfb(options)
    }
    catch (error) {
      // Another private screen may hold the same number.
      if (attempt === DISPLAY_START_ATTEMPTS || !error.message.includes('exited'))
        throw error
    }
  }
}

async function startXvfb({ command = 'Xvfb' } = {}) {
  const number = privateDisplayNumber()
  const directory = await mkdtemp(path.join(os.tmpdir(), 'cairn-browser-display-'))
  const authority = path.join(directory, 'Xauthority')
  let server = null

  try {
    await writeFile(authority, xauthorityEntry(randomBytes(16)), { mode: 0o600 })
    // An unprivileged Xvfb does not create its socket directory itself.
    await mkdir('/tmp/.X11-unix', { mode: 0o1777 }).catch(() => {})

    server = spawn('/bin/sh', [
      '-c',
      SUPERVISOR,
      'cairn-display',
      directory,
      command,
      `:${number}`,
      '-displayfd',
      '3',
      '-screen',
      '0',
      `${SCREEN.width}x${SCREEN.height}x24`,
      '-auth',
      authority,
      '-nolisten',
      'tcp',
      '-noreset',
    ], {
      detached: true,
      stdio: ['pipe', 'ignore', 'pipe', 'pipe'],
      env: { PATH: process.env.PATH, HOME: process.env.HOME, LANG: 'C.UTF-8' },
    })
    server.stdin.on('error', () => {})
    await displayReady(server)

    return {
      env: browserEnvironment(process.env, { number, authority }),
      stop: () => server.stdin.end(),
    }
  }
  catch (error) {
    server?.stdin?.end()
    await rm(directory, { recursive: true, force: true })
    throw error
  }
}

// Chrome prefers Wayland and the session bus when it finds them: on a personal
// computer, its window or its notifications would then reach the user's desktop.
export function browserEnvironment(base, screen) {
  const env = { ...base, DBUS_SESSION_BUS_ADDRESS: 'disabled:' }
  for (const name of ['DISPLAY', 'XAUTHORITY', 'WAYLAND_DISPLAY', 'WAYLAND_SOCKET', 'XDG_SESSION_TYPE'])
    delete env[name]
  if (screen)
    Object.assign(env, { DISPLAY: `:${screen.number}`, XAUTHORITY: screen.authority, XDG_SESSION_TYPE: 'x11' })
  return env
}

async function mergeJson(file, merge) {
  let content = {}
  try {
    const saved = JSON.parse(await readFile(file, 'utf8'))
    if (saved && typeof saved === 'object' && !Array.isArray(saved))
      content = saved
  }
  catch {
    // A new profile has no such file yet.
  }

  merge(content)
  await mkdir(path.dirname(file), { recursive: true, mode: 0o700 })
  await writeFile(file, JSON.stringify(content), { mode: 0o600 })
}

// Permissions a page can request. Chrome's names, from its content settings.
const BLOCKED_PERMISSIONS = [
  'notifications',
  'geolocation',
  'clipboard',
  'media_stream_camera',
  'media_stream_mic',
  'midi_sysex',
  'window_placement',
  'local_fonts',
  'idle_detection',
  'local_network_access',
  'local_network',
  'loopback_network',
  'serial_guard',
  'usb_guard',
  'hid_guard',
  'bluetooth_guard',
  'payment_handler',
  'file_system_read_guard',
  'file_system_write_guard',
]

// Addresses a page may open. Any other scheme belongs to an application (zoommtg:,
// slack:, mailto:) and would ask to start it on the machine.
const WEB_ADDRESSES = ['http://*', 'https://*', 'about:*', 'blob:*', 'data:*']

// Chrome's own dialogs are invisible to the agent and hold the page until someone
// answers. Settle each question in advance, as a browser without a window does.
export async function writeChromePreferences(userDataDir) {
  await mergeJson(path.join(userDataDir, 'Default', 'Preferences'), (preferences) => {
    // Without a window manager Chrome opens a narrow window: fill the virtual screen.
    // Popups keep the size their page asks for, unlike with --window-size.
    const area = {
      left: 0,
      top: 0,
      right: SCREEN.width,
      bottom: SCREEN.height,
    }
    preferences.browser = {
      ...preferences.browser,
      window_placement: {
        ...area,
        maximized: false,
        ...Object.fromEntries(Object.entries(area).map(([side, value]) => [`work_area_${side}`, value])),
      },
    }
    preferences.policy = { ...preferences.policy, url_blocklist: ['*'], url_allowlist: WEB_ADDRESSES }
    preferences.printing = { ...preferences.printing, enabled: false }
    preferences.hardware = { ...preferences.hardware, screen_capture_enabled: false }
    // PDF files are saved instead of opening in a viewer.
    preferences.plugins = { ...preferences.plugins, always_open_pdf_externally: true }
    preferences.profile = {
      ...preferences.profile,
      default_content_setting_values: {
        ...preferences.profile?.default_content_setting_values,
        ...Object.fromEntries(BLOCKED_PERMISSIONS.map(name => [name, 2])),
        automatic_downloads: 1,
      },
    }
  })
  await mergeJson(path.join(userDataDir, 'Local State'), (state) => {
    // Components (speech voices, lists) would be downloaded for every short-lived profile.
    state.component_updates = { ...state.component_updates, component_updates_enabled: false }
    // Only browser_upload and browser_downloads exchange files with the machine.
    state.select_file_dialogs = { ...state.select_file_dialogs, allowed: false }
    // Without a supported scheme, an HTTP sign-in request is an ordinary 401 response.
    state.auth = { ...state.auth, schemes: '' }
  })
}
