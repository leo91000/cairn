import { Buffer } from 'node:buffer'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import {
  afterEach,
  describe,
  expect,
  it,
} from 'vitest'
import { createInboxReader } from '../../tests/fixtures/vm-inbox.mjs'
import { attemptOutput } from '../../tests/runner-probe.mjs'

const roots = []

afterEach(() => {
  for (const root of roots)
    fs.rmSync(root, { recursive: true, force: true })
  roots.length = 0
})

describe('vM smoke probe inbox', () => {
  it('waits through the unlink and replacement phases of a guest tar import', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'cairn-inbox-probe-'))
    roots.push(root)
    const file = path.join(root, 'messages.json')
    const readInbox = createInboxReader(() => fs.readFileSync(file, 'utf8'))
    fs.writeFileSync(file, '[{"text":"old"}]')
    expect(readInbox()).toEqual([{ text: 'old' }])

    fs.unlinkSync(file)
    expect(readInbox()).toEqual([])
    fs.writeFileSync(file, '')
    expect(readInbox()).toEqual([])
    fs.writeFileSync(file, '[{"text":"capture-update"}]')
    expect(readInbox()).toEqual([{ text: 'capture-update' }])
  })

  it('surfaces persistent read errors and resets the grace period after recovery', () => {
    let now = 0
    let readable = false
    const denied = Object.assign(new Error('permission denied'), { code: 'EACCES' })
    const readInbox = createInboxReader(() => {
      if (!readable)
        throw denied
      return '[]'
    }, () => now)

    expect(readInbox()).toEqual([])
    now = 4000
    readable = true
    expect(readInbox()).toEqual([])
    readable = false
    expect(readInbox()).toEqual([])
    now = 6000
    expect(readInbox()).toEqual([])
    now = 9000
    expect(readInbox).toThrow(denied)
  })

  it('surfaces other filesystem failures immediately', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'cairn-inbox-probe-'))
    roots.push(root)
    const readInbox = createInboxReader(() => fs.readFileSync(root, 'utf8'))
    expect(readInbox).toThrow('EISDIR')
  })
})

describe('vM smoke probe output', () => {
  it('finds an update marker across every possible stdout record boundary', () => {
    const message = 'probe.updated\n'
    for (let boundary = 1; boundary < message.length; boundary++) {
      const records = [message.slice(0, boundary), message.slice(boundary)].map(text => ({
        type: 'output',
        data: Buffer.from(text).toString('base64'),
      }))
      expect(attemptOutput(records)).toContain('probe.updated')
    }
  })

  it('keeps stderr and split UTF-8 intact while excluding non-output events', () => {
    const bytes = Buffer.from('guest failed: é')
    const records = [
      { type: 'heartbeat' },
      { type: 'output', stderr: true, data: bytes.subarray(0, -1).toString('base64') },
      { type: 'output', stderr: true, data: bytes.subarray(-1).toString('base64') },
    ]
    expect(attemptOutput(records)).toBe('guest failed: é')
  })
})
