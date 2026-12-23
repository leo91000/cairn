// Google Chrome runs with a real window, drawn on a private virtual screen (Xvfb):
// nothing appears on the machine's own desktop, and sites see an ordinary desktop
// browser instead of a headless one.

import { Buffer } from 'node:buffer'
import { spawn } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { rmSync } from 'node:fs'
import {
  mkdir,
  mkdtemp,
  readFile,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

export const CHROME_EXECUTABLE = fileURLToPath(new URL('../chrome/chrome', import.meta.url))
export const SCREEN = { width: 1440, height: 900 }

const DISPLAY_START_TIMEOUT_MS = 10000
const MAX_DISPLAY_LOG_LENGTH = 2000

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

function displayNumber(server) {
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
    server.once('error', error => fail(error.code === 'ENOENT' ? 'is not installed' : `could not start (${error.code || error.message})`))
    server.once('exit', code => fail(`exited with status ${code}`))
    // Xvfb picks a free display and reports it once it accepts connections.
    server.stdio[3].on('data', (chunk) => {
      output += chunk
      if (output.includes('\n')) {
        clearTimeout(timer)
        resolve(output.trim())
      }
    })
  })
}

export async function startVirtualDisplay({ command = 'Xvfb' } = {}) {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'cairn-browser-display-'))
  const authority = path.join(directory, 'Xauthority')
  let server = null

  const stop = () => {
    process.off('exit', stop)
    server?.kill()
    rmSync(directory, { recursive: true, force: true })
  }

  process.on('exit', stop)
  try {
    await writeFile(authority, xauthorityEntry(randomBytes(16)), { mode: 0o600 })
    // An unprivileged Xvfb does not create its socket directory itself.
    await mkdir('/tmp/.X11-unix', { mode: 0o1777 }).catch(() => {})

    server = spawn(command, [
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
      stdio: ['ignore', 'ignore', 'pipe', 'pipe'],
      env: { PATH: process.env.PATH, HOME: process.env.HOME, LANG: 'C.UTF-8' },
    })
    const number = await displayNumber(server)

    return { env: displayEnvironment(process.env, number, authority), stop }
  }
  catch (error) {
    stop()
    throw error
  }
}

// Chrome prefers Wayland and the session bus when it finds them: on a personal
// computer, its window or its notifications would then reach the user's desktop.
export function displayEnvironment(base, number, authority) {
  const env = {
    ...base,
    DISPLAY: `:${number}`,
    XAUTHORITY: authority,
    XDG_SESSION_TYPE: 'x11',
    DBUS_SESSION_BUS_ADDRESS: 'disabled:',
  }
  delete env.WAYLAND_DISPLAY
  delete env.WAYLAND_SOCKET
  return env
}

// Native Chrome windows are invisible to the agent. Printing would open one and block
// the page until it is answered; PDF files would open in a viewer instead of being saved.
export async function writeChromePreferences(userDataDir) {
  const file = path.join(userDataDir, 'Default', 'Preferences')
  let preferences = {}
  try {
    const saved = JSON.parse(await readFile(file, 'utf8'))
    if (saved && typeof saved === 'object' && !Array.isArray(saved))
      preferences = saved
  }
  catch {
    // A new profile has no preferences yet.
  }

  preferences.printing = { ...preferences.printing, enabled: false }
  preferences.plugins = { ...preferences.plugins, always_open_pdf_externally: true }
  await mkdir(path.dirname(file), { recursive: true, mode: 0o700 })
  await writeFile(file, JSON.stringify(preferences), { mode: 0o600 })
}
