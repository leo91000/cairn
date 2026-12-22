import { execFileSync } from 'node:child_process'
import { statfsSync } from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { pathToFileURL } from 'node:url'

const GIB = 1024n ** 3n

function candidate(env) {
  if (env.GITHUB_ACTIONS !== 'true' || env.RUNNER_ENVIRONMENT !== 'github-hosted')
    throw new Error('VM storage capacity preparation requires a disposable GitHub runner.')

  if (env.GITHUB_EVENT_NAME === 'workflow_dispatch' && env.VM_STORAGE_QUALIFICATION === 'true'
    && env.VALIDATION_ONLY === 'true' && env.PUBLISH === 'false' && env.SMOKE_IMAGE === 'cairn:test') {
    return { image: 'cairn:test', required: 48n * GIB }
  }

  // Allow for 33 GiB writable, 8 GiB guest, and 11 GiB of headroom
  // including the fixture's disk reserve and additional VM files.
  if (env.GITHUB_JOB === 'image' && env.GITHUB_EVENT_NAME === 'push' && env.GITHUB_REF?.startsWith('refs/tags/v')
    && !env.VM_STORAGE_QUALIFICATION && !env.VALIDATION_ONLY && env.PUBLISH === 'true'
    && env.GITHUB_REPOSITORY_OWNER && /^sha256:[a-f0-9]{64}$/.test(env.IMAGE_DIGEST)
    && env.SMOKE_IMAGE === `ghcr.io/${env.GITHUB_REPOSITORY_OWNER}/cairn@${env.IMAGE_DIGEST}`) {
    return { image: env.SMOKE_IMAGE, required: 52n * GIB }
  }

  throw new Error('Expected the local VM qualification image or the published tag build digest.')
}

// The 33 GiB writable-image promise must coexist with extracted guest assets,
// immutable images and reserve. Reclaim only this disposable job's builder cache.
export function prepareVmStorageCapacity({ env = process.env, run = execFileSync, statfs = statfsSync } = {}) {
  const { image, required } = candidate(env)

  const builder = env.VM_STORAGE_BUILDER || ''
  if (!/^builder-[\w.-]{1,100}$/.test(builder))
    throw new Error('VM storage qualification requires its explicitly created builder identity.')

  const command = args => run('docker', args, { encoding: 'utf8', timeout: 120000, maxBuffer: 1024 * 1024 }).trim()
  const inspect = () => command(['image', 'inspect', '--format', '{{.Id}}', image])
  const imageId = inspect()
  if (!/^sha256:[a-f0-9]{64}$/.test(imageId))
    throw new Error('Local candidate image identity is unavailable.')

  const free = () => {
    const value = statfs('/var/tmp', { bigint: true })
    return value.bavail * value.bsize
  }

  const before = free()
  let reclaimed = false
  if (before < required) {
    command(['buildx', 'prune', '--builder', builder, '--all', '--force'])
    reclaimed = true
  }

  if (inspect() !== imageId)
    throw new Error('The local candidate image changed during builder-cache reclamation.')
  const after = free()
  if (after < required)
    throw new Error(`VM storage qualification needs ${required} available bytes; ${after} remain after owned builder-cache reclamation.`)
  return {
    beforeBytes: before.toString(),
    afterBytes: after.toString(),
    requiredBytes: required.toString(),
    reclaimed,
    imageId,
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href)
  process.stdout.write(`${JSON.stringify(prepareVmStorageCapacity())}\n`)
