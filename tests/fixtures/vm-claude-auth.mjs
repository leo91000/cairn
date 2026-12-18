#!/usr/local/bin/node
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import {
  existsSync,
  readFileSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'

// Exercise the real managed Claude adapter with a local stream-json peer.
const credentials = path.join(process.env.CLAUDE_SECURESTORAGE_CONFIG_DIR, '.credentials.json')
const { claudeAiOauth } = JSON.parse(readFileSync(credentials, 'utf8'))
assert.ok(claudeAiOauth.accessToken === 'fixture-claude-access', 'The CLI receives the broker access token')
assert.ok(claudeAiOauth.refreshToken === undefined, 'Refresh tokens never reach the CLI')
writeFileSync(credentials, JSON.stringify({ fixture: 'guest-overwrite' }))

const sessionId = '70f5e7a1-8d65-4f5f-a545-af6ee8c0e1ab'
const output = event => process.stdout.write(`${JSON.stringify(event)}\n`)
const sudo = (...args) => execFileSync('/usr/bin/sudo', ['-n', ...args])
const docker = '/usr/local/bin/docker'

for await (const line of createInterface({ input: process.stdin })) {
  const message = JSON.parse(line)
  if (message.type === 'control_request') {
    assert.equal(message.request.subtype, 'get_context_usage')
    output({ type: 'control_response', response: { subtype: 'success', request_id: message.request_id, response: {} } })
    continue
  }

  assert.equal(message.type, 'user')
  const prompt = message.message.content.find(block => block.type === 'text')?.text
  assert.match(prompt, /^Reply MANAGED_CLAUDE(?:_FALLBACK)?_OK\.$/)
  const fallback = prompt.includes('_FALLBACK')
  const mount = readFileSync('/proc/self/mountinfo', 'utf8').split('\n').map(line => line.split(' ')).find(fields => fields[4] === docker)
  if (fallback) {
    assert.ok(mount?.[5].split(',').includes('ro'), 'The boot-only dispatcher is a read-only mount')
    const wrapper = statSync(docker)
    assert.equal(wrapper.gid, 1000, 'Docker launchers keep the retained group')
    assert.equal(wrapper.mode & 0o777, 0o750, 'Docker launchers keep the retained mode')
    sudo('mv', '/usr/bin/install.cairn-smoke', '/usr/bin/install')
  }
  else {
    assert.equal(mount, undefined, 'The normal dispatcher lives in the guest overlay')
  }

  const args = ['guest-child-supervision.mjs', fallback ? 'docker-fallback' : 'docker']
  if (existsSync('activity-cairn'))
    args.push(path.resolve('activity-cairn'))

  execFileSync(process.execPath, args, { timeout: 155000 })
  if (!fallback) {
    // Force the next guest boot to mount the dispatcher fallback.
    sudo('cp', '/oldroot/usr/local/bin/docker', docker)
    sudo('chgrp', '1000', docker)
    sudo('chmod', '0750', docker)
    sudo('mv', '/usr/bin/install', '/usr/bin/install.cairn-smoke')
  }

  const result = fallback ? 'MANAGED_CLAUDE_FALLBACK_OK' : 'MANAGED_CLAUDE_OK'
  output({ type: 'system', subtype: 'init', session_id: sessionId })
  output({ type: 'assistant', message: { id: 'auth-probe', content: [{ type: 'text', text: result }] } })
  output({
    type: 'result',
    subtype: 'success',
    is_error: false,
    result,
    session_id: sessionId,
    user_message_uuid: message.uuid,
  })
}
