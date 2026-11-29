import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  rmSync,
} from 'node:fs'
import { tmpdir, uptime } from 'node:os'
import path from 'node:path'
import process from 'node:process'

const provider = `
  const { spawn } = require('node:child_process')
  const { writeFileSync } = require('node:fs')
  const child = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 30000)'], {
    detached: true,
    stdio: 'ignore',
  })
  child.once('spawn', () => {
    writeFileSync(process.argv[1], String(child.pid))
    child.unref()
  })
`

const dockerProvider = `
  const { execFileSync } = require('node:child_process')
  const docker = (...args) => execFileSync('/usr/local/bin/docker', args, {
    encoding: 'utf8', timeout: 120000,
  })
  docker('run', '-d', '--name', 'turn-supervision-probe', '--stop-timeout', '15',
    'busybox:1.37', 'sh', '-c', 'trap "" TERM; echo ready; while :; do sleep 1; done')
  const wait = new Int32Array(new SharedArrayBuffer(4))
  const deadline = Date.now() + 10000
  while (!docker('logs', 'turn-supervision-probe').includes('ready')) {
    if (Date.now() >= deadline) throw new Error('Docker test container did not start')
    Atomics.wait(wait, 0, 0, 100)
  }
`

async function main() {
  const mode = process.argv[2]
  const dockerTurn = mode === 'docker' || mode === 'docker-fallback'
  const root = mkdtempSync(path.join(tmpdir(), 'cairn-child-'))
  const pidFile = path.join(root, 'child')
  const helper = spawn('/usr/local/bin/cairn', ['background-job-helper'], {
    stdio: ['ignore', 'ignore', 'inherit', 'pipe'],
  })
  const control = helper.stdio[3]
  try {
    let output = ''
    control.setEncoding('utf8')
    control.on('data', (chunk) => {
      output += chunk
    })
    const closed = Promise.race([
      once(helper, 'close', { signal: AbortSignal.timeout(dockerTurn ? 150000 : 10000) }),
      new Promise((_, reject) => control.once('error', reject)),
    ])
    control.write(`${JSON.stringify({
      command: '',
      program: dockerTurn
        ? [process.execPath, '-e', dockerProvider]
        : [process.execPath, '-e', provider, pidFile],
      environment: dockerTurn ? { PATH: '/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin' } : {},
      deadlineBootMs: Math.floor(uptime() * 1000) + (dockerTurn ? 140000 : 20000),
    })}\n`)

    const [code] = await closed
    assert.equal(code, 0)
    const receipt = JSON.parse(output)
    assert.equal(receipt.exitCode, 0)
    assert.equal(receipt.timedOut, false)
    if (dockerTurn) {
      const sudo = (...args) => execFileSync('/usr/bin/sudo', ['-n', ...args], { encoding: 'utf8', timeout: 15000 })
      const docker = (...args) => sudo('/usr/bin/docker', ...args)
      assert.equal(docker('inspect', '-f', '{{.State.Running}}', 'turn-supervision-probe').trim(), 'true')
      docker('rm', '-f', 'turn-supervision-probe')
      if (mode === 'docker') {
        const wrapper = '/usr/local/bin/docker'
        const moved = `${wrapper}.probe`
        sudo('mv', wrapper, moved)
        sudo('mv', moved, wrapper)
      }

      return
    }

    const pid = readFileSync(pidFile, 'utf8')
    assert.match(pid, /^\d+$/)
    assert.equal(existsSync(`/proc/${pid}`), false, 'The helper must reap the adopted descendant before returning the turn receipt')
  }
  finally {
    control.destroy()
    helper.kill()
    rmSync(root, { recursive: true, force: true })
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
