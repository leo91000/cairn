import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import process from 'node:process'

export function current(pid, read = readFileSync) {
  let text
  try {
    text = read(`/proc/${pid}/stat`, 'utf8')
  }
  catch (error) {
    if (error.code === 'ENOENT' || error.code === 'ESRCH')
      return undefined
    throw error
  }

  const header = `${pid} (`
  const end = text.lastIndexOf(') ')
  assert.ok(text.startsWith(header) && end >= header.length, 'Invalid process identity header')
  const fields = text.slice(end + 2).trim().split(/\s+/)
  assert.ok(fields.length >= 20, 'Incomplete process identity')
  assert.match(fields[0], /^[RSDZTtXxKWPI]$/, 'Invalid process state')
  assert.match(fields[19], /^\d+$/, 'Invalid process start time')
  return { pid, start: fields[19], state: fields[0] }
}

export function isLive(item, read = current) {
  const snapshot = read(item.pid)
  return snapshot?.pid === item.pid && snapshot.start === item.startTicks && snapshot.state !== 'Z'
}

export function signalOwned(item, read = current, kill = process.kill) {
  if (!isLive(item, read))
    return

  try {
    kill(item.pid, 'SIGKILL')
  }
  catch (error) {
    if (error.code !== 'ESRCH')
      throw error
  }
}
