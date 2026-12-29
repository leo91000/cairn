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

async function pluginCommand({
  command,
  args,
  browserHandoff,
  origin,
  token,
  fetchImpl,
}) {
  const response = await fetchImpl(`${origin}/plugin-command`, {
    method: 'POST',
    headers: {
      'authorization': `Bearer ${token}`,
      'content-type': 'application/json',
    },
    body: JSON.stringify({
      plugin: 'onepassword',
      command,
      args,
      browserHandoff,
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

  return payload
}

// The agent's only granted 1Password account, or an error listing the choices.
export async function resolveSecretAccount({ origin, token, fetchImpl }) {
  const payload = await pluginCommand({
    command: 'accounts',
    args: [],
    origin,
    token,
    fetchImpl,
  })
  const accounts = Array.isArray(payload?.value?.accounts) ? payload.value.accounts : []
  if (accounts.length === 1 && typeof accounts[0]?.id === 'string')
    return accounts[0].id
  if (accounts.length === 0)
    throw new Error('No 1Password account is granted to this agent.')
  const choices = accounts
    .map(account => `${account.id}${account.name ? ` (${account.name})` : ''}`)
    .join(', ')
  throw new Error(`This agent can use several 1Password accounts; set secret.accountId to one of: ${choices}.`)
}

// Reads an op:// reference through Cairn. A TOTP field read with
// op://vault/item/one-time password?attribute=otp returns the current code.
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
  if (accountId !== undefined && (!accountId || typeof accountId !== 'string' || accountId.length > 100))
    throw new Error('Provide a valid 1Password accountId.')
  if (!reference || typeof reference !== 'string' || !reference.startsWith('op://') || reference.length > 2000)
    throw new Error('Provide a valid op://vault/item/field secret reference.')

  const account = accountId ?? await resolveSecretAccount({ origin, token, fetchImpl })
  const payload = await pluginCommand({
    command: 'read',
    args: ['--account', account, reference],
    origin,
    token,
    fetchImpl,
  })
  if (payload?.output !== 'secret' || typeof payload?.value !== 'string')
    throw new Error('Secret reference did not return a secret value.')

  return payload.value
}

// Only the private channel receives this response. Never propagate provider
// messages, response bodies or transport errors to the tool.
export async function readApprovedSecret({
  requestId,
  pageOrigin,
  selector,
  origin = resolveChannelOrigin(),
  token = resolveChannelToken(),
  fetchImpl = globalThis.fetch,
}) {
  const payload = await pluginCommand({
    browserHandoff: { requestId, origin: pageOrigin, selector },
    origin,
    token,
    fetchImpl,
  }).catch(() => null)
  if (payload?.output !== 'secret' || typeof payload.value !== 'string' || payload.value.length < 3)
    throw new Error('Private fill unavailable. Check the request status and destination. Never ask for the value in chat.')

  return payload.value
}
