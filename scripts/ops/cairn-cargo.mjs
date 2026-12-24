#!/opt/cairn-mbx/node
// Install alongside mbx, off the system PATH. See docs/BUILD-CACHE.md
// for the separate administrator and isolated workload paths.
import {
  accessSync,
  constants,
  lstatSync,
  mkdirSync,
  readFileSync,
} from 'node:fs'
import { dirname, join } from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const shim = fileURLToPath(import.meta.url)
const bin = dirname(shim)
const mbx = join(bin, 'mbx')
const { env } = process

function plainCargo() {
  const path = env.PATH.split(':').filter(entry => entry !== bin).join(':')
  process.execve('/usr/bin/env', ['env', 'cargo', ...process.argv.slice(2)], { ...env, PATH: path })
}

function configureServer(remote, namespace) {
  const grant = JSON.parse(readFileSync(join(env.HOME, '.config/cairn-mbx', namespace, `${remote.project}.json`), 'utf8'))
  const url = new URL(remote.server)
  if (url.protocol !== 'https:' || url.origin !== remote.server || grant.server !== remote.server
    || grant.namespace !== `cairn/${namespace}/${remote.project}`
    || typeof grant.token !== 'string' || !/^[\x21-\x7E]+$/.test(grant.token)) {
    throw new Error('Unprovisioned server')
  }

  env.MBX_REMOTE_URL = remote.server
  env.MBX_REMOTE_TOKEN = grant.token
}

function configureBucket(remote) {
  // Reject a credential rotation or policy change that points to a different
  // service. The host operator pins the destination separately from Cairn.
  const keys = JSON.parse(readFileSync(join(bin, '../credentials.json'), 'utf8'))
  const validKey = key => typeof key === 'string' && key.length > 0 && !key.includes('\0')
  if (keys.bucket !== remote.bucket || keys.endpoint !== remote.endpoint || keys.region !== remote.region
    || !validKey(keys.accessKeyId) || !validKey(keys.secretAccessKey)
    || (keys.sessionToken !== undefined && !validKey(keys.sessionToken))) {
    throw new Error('Unprovisioned bucket')
  }

  env.MBX_REMOTE_URL = `s3://${remote.bucket}`
  env.MBX_REMOTE_S3_REGION = remote.region
  if (remote.endpoint) {
    env.MBX_REMOTE_S3_ENDPOINT = remote.endpoint
    env.MBX_REMOTE_S3_FORCE_PATH_STYLE = 'true'
  }

  env.AWS_ACCESS_KEY_ID = keys.accessKeyId
  env.AWS_SECRET_ACCESS_KEY = keys.secretAccessKey
  delete env.AWS_SESSION_TOKEN
  if (keys.sessionToken)
    env.AWS_SESSION_TOKEN = keys.sessionToken
}

const policy = JSON.parse(env.CAIRN_BUILD_CACHE || 'null')
if (!policy || !/^[a-f0-9-]{36}$/.test(policy.namespace))
  plainCargo()

const isolated = bin === '/usr/local/lib/cairn-mbx/bin' || ['protected', 'firecracker'].includes(policy.client)
const scratch = join('/tmp', `cairn-mbx-${process.getuid()}-${policy.namespace}`)
const cache = isolated ? scratch : join(bin, '../cache', policy.namespace)
try {
  accessSync(mbx, constants.X_OK)
  mkdirSync(cache, { recursive: true, mode: 0o700 })
  if (isolated) {
    const dir = lstatSync(cache)
    if (!dir.isDirectory() || dir.uid !== process.getuid() || (dir.mode & 0o077))
      throw new Error('Unsafe scratch directory')
  }

  accessSync(cache, constants.W_OK)
}
catch {
  console.error('Cairn build cache unavailable on this machine. Running plain Cargo.')
  plainCargo()
}

for (const key of Object.keys(env)) {
  if (key.startsWith('MBX_REMOTE_'))
    delete env[key]
}

if (policy.remote || isolated) {
  try {
    const remote = policy.remote
    if (!/^[a-f0-9-]{36}$/.test(remote?.project))
      throw new Error('Missing project')
    if (isolated || remote.server)
      configureServer(remote, policy.namespace)
    else
      configureBucket(remote)
    env.MBX_REMOTE_NAMESPACE = `cairn/${policy.namespace}/${remote.project}`
    env.MBX_REMOTE_MODE = remote.publish ? 'read-write' : 'read-only'
    env.MBX_REMOTE_TRUST_WRITES = remote.publish ? 'true' : 'false'
  }
  catch {
    if (isolated) {
      console.error('Cairn private cache grant unavailable or mismatched. Running plain Cargo.')
      plainCargo()
    }

    console.error('Cairn build cache credentials unavailable or mismatched. Using local cache only.')
  }
}

Object.assign(env, {
  MBX_CARGO_SHIM_MODE: '1',
  MBX_CARGO_SHIM_PATH: shim,
  MBX_CACHE_DIR: cache,
  MBX_SHIMS_DIR: isolated ? join(cache, 'shims') : join(env.HOME, '.cache/cairn-mbx-shims'),
  MBX_GC_MAX_TOTAL_SIZE: isolated ? '1GiB' : `${policy.localGiB}GiB`,
  MBX_SCHEDULER: 'true',
  MBX_TARGET_VIEWS: 'false',
  MBX_RESTORE_HARDLINK: 'false',
})

process.execve(mbx, [mbx, ...process.argv.slice(2)], env)
