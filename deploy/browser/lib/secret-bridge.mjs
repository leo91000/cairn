// Fetches Cairn-managed secret references directly over the run-local channel
// so secrets never pass through the model context, prompts, or tool results.

import process from 'node:process'

const DEFAULT_ORIGIN = 'http://127.0.0.1:5202'

export function resolveChannelOrigin(raw = process.env.CAIRN_MCP_ORIGIN) {
  if (!raw)
    return DEFAULT_ORIGIN
  const match = /^http:\/\/127\.0\.0\.1:([1-9]\d{0,4})$/.exec(raw)
  if (!match)
    throw new Error('Invalid Cairn run channel origin.')
  const port = Number(match[1])
  if (!Number.isInteger(port) || port < 1 || port > 65535)
    throw new Error('Invalid Cairn run channel port.')
  return `http://127.0.0.1:${port}`
}

export function resolveChannelToken(raw = process.env.CAIRN_MCP_RUN_TOKEN) {
  if (!raw || typeof raw !== 'string')
    throw new Error('Missing Cairn run token. Run inside an active Cairn conversation.')
  return raw
}

export async function readSecretReference({
  plugin = 'onepassword',
  accountId,
  reference,
  origin = resolveChannelOrigin(),
  token = resolveChannelToken(),
  fetchImpl = globalThis.fetch,
}) {
  if (plugin !== 'onepassword')
    throw new Error(`Unsupported secret plugin: ${plugin}`)
  if (!accountId || typeof accountId !== 'string' || accountId.length > 100)
    throw new Error('Provide a valid 1Password accountId.')
  if (!reference || typeof reference !== 'string' || !reference.startsWith('op://') || reference.length > 2000)
    throw new Error('Provide a valid op://vault/item/field secret reference.')

  const response = await fetchImpl(`${origin}/plugin-command`, {
    method: 'POST',
    headers: {
      'authorization': `Bearer ${token}`,
      'content-type': 'application/json',
    },
    body: JSON.stringify({
      plugin: 'onepassword',
      command: 'read',
      args: ['--account', accountId, reference],
    }),
    redirect: 'error',
    signal: AbortSignal.timeout(30000),
  })

  let payload
  try {
    payload = await response.json()
  }
  catch {
    throw new Error('Invalid response from Cairn secret plugin channel.')
  }

  if (!response.ok) {
    const message = typeof payload?.error === 'string' && payload.error
      ? payload.error
      : 'Unable to resolve secret reference through Cairn.'
    throw new Error(message)
  }

  if (payload?.output !== 'secret' || typeof payload?.value !== 'string')
    throw new Error('Secret reference did not return a secret value.')

  return payload.value
}
