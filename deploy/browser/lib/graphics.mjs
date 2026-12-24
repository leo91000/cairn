// A native node may offer its graphics card to Chrome (CAIRN_BROWSER_GPU=1, set by
// Cairn unless the node's switch is off). Drivers vary from one machine to the next, so
// each choice is tried on the real browser and software rendering remains the last one.

import {
  access,
  constants,
  readdir,
  readFile,
} from 'node:fs/promises'
import process from 'node:process'
import { clearTimeout, setTimeout } from 'node:timers'
import { setTimeout as sleep } from 'node:timers/promises'

const CHECK_TIMEOUT_MS = 10000
// A driver that hangs must not hold the browser for Patchright's own three minutes.
const LAUNCH_TIMEOUT_MS = 30000
const CLOSE_GRACE_MS = 2000
const END_TIMEOUT_MS = 5000
const SOFTWARE_RENDERER_RE = /swiftshader|llvmpipe|softpipe|software/i
const NVIDIA_EGL_VENDORS = [
  '/usr/share/glvnd/egl_vendor.d/10_nvidia.json',
  '/etc/glvnd/egl_vendor.d/10_nvidia.json',
]

// EGL draws without a card attached to the screen, which Xvfb never has. Vulkan would
// too, but it leaves some 3D pages black.
const EGL_ARGS = ['--use-angle=gl-egl']

async function firstUsable(files, mode) {
  for (const file of files) {
    try {
      await access(file, mode)
      return file
    }
    catch {
      // Absent, or not allowed for this account.
    }
  }

  return null
}

// What Chrome may draw with, in order. The last entry adds nothing: it is Chrome's own
// software rendering.
export async function graphicsChoices({ env = process.env, devices = '/dev', vendors = NVIDIA_EGL_VENDORS } = {}) {
  const software = { name: 'software rendering', args: [], env: {} }
  if (env.CAIRN_BROWSER_GPU !== '1')
    return [software]

  const card = (name, extra = {}) => ({
    name,
    args: EGL_ARGS,
    env: extra,
    timeout: LAUNCH_TIMEOUT_MS,
  })
  const usable = constants.R_OK | constants.W_OK
  const nodes = (await readdir(`${devices}/dri`).catch(() => [])).filter(file => file.startsWith('renderD'))
  const node = await firstUsable(nodes.map(file => `${devices}/dri/${file}`), usable)
  const nvidia = await firstUsable([`${devices}/nvidiactl`], usable)
  const vendor = nvidia && await firstUsable(vendors, constants.R_OK)

  return [
    // The system's first choice: the integrated chip on a laptop with an NVIDIA card.
    ...(node || nvidia ? [card('the default graphics card')] : []),
    ...(vendor ? [card('the NVIDIA card', { __EGL_VENDOR_LIBRARY_FILENAMES: vendor })] : []),
    software,
  ]
}

// Runs in the page: names the renderer and draws one green surface with it.
function drawSample() {
  const canvas = document.createElement('canvas')
  canvas.width = 16
  canvas.height = 16
  const gl = canvas.getContext('webgl')
  if (!gl)
    return { renderer: '', drawn: false }

  const program = gl.createProgram()
  for (const [type, source] of [
    [gl.VERTEX_SHADER, 'attribute vec2 p; void main() { gl_Position = vec4(p, 0.0, 1.0); }'],
    [gl.FRAGMENT_SHADER, 'precision mediump float; void main() { gl_FragColor = vec4(0.0, 1.0, 0.0, 1.0); }'],
  ]) {
    const shader = gl.createShader(type)
    gl.shaderSource(shader, source)
    gl.compileShader(shader)
    gl.attachShader(program, shader)
  }

  gl.bindAttribLocation(program, 0, 'p')
  gl.linkProgram(program)
  gl.useProgram(program)
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer())
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW)
  gl.enableVertexAttribArray(0)
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0)
  gl.clearColor(1, 0, 0, 1)
  gl.clear(gl.COLOR_BUFFER_BIT)
  gl.drawArrays(gl.TRIANGLES, 0, 3)

  const pixel = new Uint8Array(4)
  gl.readPixels(8, 8, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel)
  const info = gl.getExtension('WEBGL_debug_renderer_info')
  return {
    renderer: String(gl.getParameter(info ? info.UNMASKED_RENDERER_WEBGL : gl.RENDERER) || ''),
    drawn: pixel[0] === 0 && pixel[1] === 255 && pixel[2] === 0,
  }
}

// Throws unless this Chrome really draws with a card.
export async function requireGraphicsCard(context, timeoutMs = CHECK_TIMEOUT_MS) {
  let timer = null
  const expired = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error('the drawing test did not finish')), timeoutMs)
  })
  const sample = (async () => {
    const page = context.pages()[0] || await context.newPage()
    return page.evaluate(drawSample)
  })()

  try {
    const { renderer, drawn } = await Promise.race([sample, expired])
    if (!renderer || SOFTWARE_RENDERER_RE.test(renderer))
      throw new Error(`Chrome draws with ${renderer || 'no 3D renderer'}`)
    if (!drawn)
      throw new Error(`${renderer} did not draw the test image`)
  }
  finally {
    clearTimeout(timer)
    // The browser is closed after a timeout, which ends the drawing test too.
    sample.catch(() => {})
  }
}

async function processGroup(pid) {
  const stat = await readFile(`/proc/${pid}/stat`, 'utf8').catch(() => '')
  // "pid (name) state parent group …", where the name may itself hold spaces.
  return Number(stat.slice(stat.lastIndexOf(')') + 2).split(' ')[2]) || 0
}

// Who to end for this profile, found by command line: Chrome's lock appears late and
// disappears as soon as Chrome starts closing. Patchright gives each Chrome its own process
// group, which includes helpers that do not name the profile and can outlive Chrome when
// its graphics process is stuck.
async function profileHolders(userDataDir) {
  const own = await processGroup('self')
  const targets = new Set()
  for (const pid of (await readdir('/proc')).filter(name => /^\d+$/.test(name))) {
    const command = await readFile(`/proc/${pid}/cmdline`, 'utf8').catch(() => '')
    // Chrome's child processes rewrite theirs with spaces between the arguments.
    if (!`${command.replaceAll('\0', ' ')} `.includes(` --user-data-dir=${userDataDir} `))
      continue
    const group = await processGroup(pid)
    targets.add(group > 1 && group !== own ? -group : Number(pid))
  }

  return targets
}

async function settledWithin(promise, ms) {
  let timer = null
  await Promise.race([promise, new Promise(resolve => timer = setTimeout(resolve, ms))])
  clearTimeout(timer)
}

// Makes sure no Chrome keeps the profile once its card is refused: the next one could not
// open it. A launch that failed leaves no context, but Patchright may still be waiting for
// the process. One held by a stuck driver would only close after thirty seconds.
export async function closeRefusedBrowser(context, userDataDir, graceMs = CLOSE_GRACE_MS, endMs = END_TIMEOUT_MS) {
  const closed = context?.close().catch(() => {})
  if (closed)
    await settledWithin(closed, graceMs)

  const deadline = Date.now() + endMs
  while (Date.now() < deadline) {
    const targets = await profileHolders(userDataDir)
    if (targets.size === 0)
      break
    for (const target of targets) {
      try {
        process.kill(target, 'SIGKILL')
      }
      catch {
        // It has just exited.
      }
    }

    await sleep(50)
  }

  // A process blocked inside the driver cannot even be killed, and Patchright waits for it.
  // The profile is free once Chrome itself is gone, so do not wait with it.
  if (closed)
    await settledWithin(closed, Math.max(0, deadline - Date.now()))
}
