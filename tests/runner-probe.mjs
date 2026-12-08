import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import fs from 'node:fs'

// Guest inbox imports may briefly unlink messages.json while tar replaces it.
// Keep the caller's deadline authoritative, including when input never arrives.
export function inboxContains(file, marker) {
  try {
    return fs.readFileSync(file, 'utf8').includes(marker)
  }
  catch (error) {
    if (error.code === 'ENOENT')
      return false
    throw error
  }
}

export function attemptOutput(records) {
  const chunks = records
    .filter(record => record.type === 'output')
    .map(record => Buffer.from(record.data, 'base64'))
  return Buffer.concat(chunks).toString()
}

export async function finishProviderTurn(api, until, { id, turnId }) {
  const receipt = await until(async () => {
    const response = await api(`/runs/${id}/turn/${turnId}`)
    if (response.status === 200)
      return response.json()

    assert.equal(response.status, 202)
    return false
  })
  assert.equal(receipt.attemptId, id)
  assert.equal(receipt.turnId, turnId)
  assert.equal(receipt.code, 0, 'Provider turn must succeed before closing the environment')
  const requestId = `close-${turnId}`
  const closed = await (await api(`/runs/${id}/environment`, 'POST', { operation: 'close', requestId })).json()
  assert.deepEqual(closed, { event: 'accepted', requestId })
  const exit = await (await api(`/runs/${id}/wait`, 'POST')).json()
  assert.equal(exit.StatusCode, 0, 'Guest must flush and exit cleanly after the provider turn')
}
