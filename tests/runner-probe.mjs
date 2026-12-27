import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { setTimeout } from 'node:timers/promises'

export function runnerPoll(defaultLabel, defaultTimeout = 180000, interval = 100) {
  return async function until(operation, timeout = defaultTimeout, label = defaultLabel) {
    const deadline = Date.now() + timeout
    while (Date.now() < deadline) {
      const result = await operation()
      if (result)
        return result
      await setTimeout(interval)
    }

    throw new Error(`${label} timed out after ${timeout}ms`)
  }
}

export function runnerClient(docker, name, { label = 'MicroVM test', timeout = 180000, interval = 100 } = {}) {
  const until = runnerPoll(label, timeout, interval)
  const headers = { authorization: 'Bearer fixture-runner-token' }
  let url

  async function api(endpoint, method = 'GET', body, expectedStatus) {
    const response = await fetch(url + endpoint, {
      method,
      headers: { ...headers, 'content-type': 'application/json' },
      body: body ? JSON.stringify(body) : undefined,
      signal: AbortSignal.timeout(timeout),
    })
    if (expectedStatus === undefined)
      assert.equal(response.ok, true, `${method} ${endpoint}: ${response.status}`)
    else
      assert.equal(response.status, expectedStatus, `${method} ${endpoint}`)
    return response
  }

  async function reconnect() {
    url = `http://${await until(() => {
      try {
        return docker('port', name, '4311/tcp')
      }
      catch { return false }
    }, 10000)}`
    await until(() => fetch(`${url}/health`).then(r => r.ok).catch(() => false))
  }

  return {
    api,
    headers,
    reconnect,
    until,
    get url() { return url },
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
