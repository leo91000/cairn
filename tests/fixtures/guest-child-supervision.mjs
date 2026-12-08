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
import { createInterface } from 'node:readline'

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

const sudo = (...args) => execFileSync('/usr/bin/sudo', ['-n', ...args], { encoding: 'utf8', timeout: 15000 })
const sudoers = '/etc/sudoers.d/cairn'
const sudoersBackup = `${sudoers}.probe-backup`
const restoreRule = `/usr/bin/mv ${sudoersBackup} ${sudoers}`

function restrictDockerSudo(mode = 'managed') {
  const rules = {
    'legacy-allowlist': [
      'Defaults:node listpw=always',
      `node ALL=(root) NOPASSWD: /usr/bin/docker info, /usr/bin/docker ps, /usr/bin/dockerd --host=unix\\:///var/run/docker.sock, ${restoreRule}`,
    ],
    'legacy-terminal': [
      'Defaults!/usr/bin/dockerd requiretty',
      `node ALL=(root) NOPASSWD: /usr/bin/docker, /usr/bin/dockerd, ${restoreRule}`,
    ],
    'managed': [
      'Defaults:node secure_path="/opt/cairn-docker-probe:/usr/sbin:/usr/bin:/sbin:/bin"',
      'Defaults!/opt/cairn-docker-probe/dockerd env_keep += "CAIRN_DOCKER_FIXTURE"',
      'Defaults!/usr/bin/docker log_input, iolog_dir="/run/cairn-docker-audit"',
      `node ALL=(root) NOPASSWD: /usr/bin/docker, /opt/cairn-docker-probe/dockerd, ${restoreRule}`,
    ],
  }[mode]

  sudo(process.execPath, '-e', `
    const fs = require('node:fs')
    if (${mode === 'managed'}) {
      const directory = '/opt/cairn-docker-probe'
      fs.mkdirSync(directory, { recursive: true })
      fs.writeFileSync(directory + '/dockerd',
        '#!/bin/sh\\n[ "$CAIRN_DOCKER_FIXTURE" = retained ] || exit 42\\nexec /usr/bin/dockerd "$@"\\n',
        { mode: 0o755 })
    }
    const pending = '/run/cairn-sudoers-probe'
    fs.writeFileSync(pending, ${JSON.stringify(`${rules.join('\n')}\n`)}, { mode: 0o440 })
    require('node:child_process').execFileSync('/usr/sbin/visudo', ['-cf', pending])
    fs.renameSync(${JSON.stringify(sudoers)}, ${JSON.stringify(sudoersBackup)})
    fs.copyFileSync(pending, ${JSON.stringify(sudoers)})
  `)
}

function restoreDockerSudo() {
  sudo('/usr/bin/mv', sudoersBackup, sudoers)
}

function assertActivationEnvironmentWasNotAudited() {
  sudo(process.execPath, '-e', `
    const assert = require('node:assert/strict')
    const fs = require('node:fs')
    const path = require('node:path')
    const zlib = require('node:zlib')
    const audit = '/run/cairn-docker-audit'
    for (const name of fs.readdirSync(audit, { recursive: true })) {
      if (path.basename(name) !== 'stdin') continue
      let contents = fs.readFileSync(path.join(audit, name))
      if (contents[0] === 31 && contents[1] === 139) contents = zlib.gunzipSync(contents)
      assert.equal(contents.includes('CAIRN_DOCKER_FIXTURE'), false)
    }
  `)
}

async function assertActivity(executable, containers) {
  const environment = spawn(executable, ['environment-entry'], {
    env: { ...process.env, CAIRN_ENVIRONMENT_FD: '3' },
    stdio: ['ignore', 'ignore', 'inherit', 'pipe'],
  })
  const control = environment.stdio[3]
  const records = createInterface({ input: control })
  const messages = records[Symbol.asyncIterator]()
  const read = async () => JSON.parse((await messages.next()).value)
  const send = value => control.write(`${JSON.stringify(value)}\n`)
  const exited = once(environment, 'close')
  try {
    assert.equal((await read()).event, 'ready')
    send({ operation: 'activity', requestId: 'docker-activity' })
    assert.deepEqual(await read(), {
      event: 'activity',
      requestId: 'docker-activity',
      jobs: false,
      containers,
    })
    send({ operation: 'close', requestId: 'close-activity' })
    assert.equal((await read()).event, 'accepted')
    assert.equal((await exited)[0], 0)
  }
  finally {
    records.close()
    control.destroy()
    environment.kill()
  }
}

async function main() {
  const mode = process.argv[2]
  if (mode === 'legacy-allowlist' || mode === 'legacy-terminal') {
    if (mode === 'legacy-terminal') {
      // The disposable guest needs an explicit devpts mount to model a terminal.
      sudo('/usr/bin/mkdir', '-p', '/dev/pts')
      sudo('/usr/bin/mount', '-t', 'devpts', '-o', 'mode=0620,ptmxmode=0666', 'devpts', '/dev/pts')
    }

    restrictDockerSudo(mode)
    try {
      if (mode === 'legacy-terminal')
        execFileSync('/usr/bin/script', ['-q', '-e', '-c', '/usr/local/bin/docker ps', '/dev/null'], { timeout: 30000 })
      else
        execFileSync('/usr/local/bin/docker', ['ps'], { timeout: 25000 })
      assert.equal(existsSync('/var/run/docker.sock'), true)
    }
    finally {
      restoreDockerSudo()
    }

    return
  }

  const dockerTurn = mode === 'docker' || mode === 'docker-fallback'
  const activityBinary = process.argv[3] ?? '/run/cairn-entrypoint/cairn'
  if (dockerTurn) {
    await assertActivity(activityBinary, false)
    assert.equal(existsSync('/var/run/docker.sock'), false, 'Activity polling must not start Docker')
    assert.throws(() => execFileSync('/usr/bin/setpriv', [
      '--no-new-privs',
      '/usr/local/bin/docker',
      'info',
    ], { timeout: 35000, stdio: 'pipe' }), error => error.status === 1)
    assert.equal(existsSync('/var/run/docker.sock'), false, 'A caller that cannot elevate cannot start Docker')
  }

  const root = mkdtempSync(path.join(tmpdir(), 'cairn-child-'))
  const pidFile = path.join(root, 'child')
  const helper = spawn(dockerTurn ? '/run/cairn-entrypoint/cairn' : '/usr/local/bin/cairn', ['background-job-helper'], {
    stdio: ['ignore', 'ignore', 'inherit', 'pipe'],
  })
  const control = helper.stdio[3]
  let restricted = false
  try {
    if (mode === 'docker') {
      restrictDockerSudo()
      restricted = true
    }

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
      environment: dockerTurn
        ? {
            PATH: '/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin',
            CAIRN_DOCKER_FIXTURE: 'retained',
            FIXTURE_LARGE_ENV_A: 'a'.repeat(70000),
            FIXTURE_LARGE_ENV_B: 'b'.repeat(70000),
          }
        : {},
      deadlineBootMs: Math.floor(uptime() * 1000) + (dockerTurn ? 140000 : 20000),
    })}\n`)

    const [code] = await closed
    assert.equal(code, 0)
    const receipt = JSON.parse(output)
    assert.equal(receipt.exitCode, 0)
    assert.equal(receipt.timedOut, false)
    if (dockerTurn) {
      const docker = (...args) => sudo('/usr/bin/docker', ...args)
      assert.equal(docker('inspect', '-f', '{{.State.Running}}', 'turn-supervision-probe').trim(), 'true')
      await assertActivity(activityBinary, true)
      docker('kill', 'turn-supervision-probe')
      docker('wait', 'turn-supervision-probe')
      assert.equal(docker('inspect', '-f', '{{.State.Running}}', 'turn-supervision-probe').trim(), 'false')
      await assertActivity(activityBinary, false)
      docker('rm', 'turn-supervision-probe')
      if (mode === 'docker') {
        restoreDockerSudo()
        restricted = false
        assertActivationEnvironmentWasNotAudited()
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
    if (restricted)
      restoreDockerSudo()
  }
}

main().catch((error) => {
  console.error(error)
  process.exitCode = 1
})
