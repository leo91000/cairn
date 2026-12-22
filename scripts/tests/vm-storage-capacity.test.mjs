import { expect, it } from 'vitest'
import { prepareVmStorageCapacity } from '../ci/prepare-vm-storage-capacity.mjs'

const identity = `sha256:${'a'.repeat(64)}`
const valid = {
  GITHUB_ACTIONS: 'true',
  RUNNER_ENVIRONMENT: 'github-hosted',
  GITHUB_EVENT_NAME: 'workflow_dispatch',
  VM_STORAGE_QUALIFICATION: 'true',
  VALIDATION_ONLY: 'true',
  PUBLISH: 'false',
  SMOKE_IMAGE: 'cairn:test',
  VM_STORAGE_BUILDER: 'builder-owned-qualification',
}

function fixture(spaces, replacement = false) {
  const calls = []
  let inspections = 0
  return {
    calls,
    env: valid,
    statfs: (target) => {
      expect(target).toBe('/var/tmp')
      return { bavail: BigInt(spaces.shift()) * 1024n ** 3n, bsize: 1n }
    },
    run: (binary, args) => {
      expect(binary).toBe('docker')
      calls.push(args)
      if (args[0] === 'image')
        return replacement && inspections++ > 0 ? `sha256:${'b'.repeat(64)}` : identity
      return ''
    },
  }
}

it('refuses local, publishing, foreign-image and unowned-builder invocations before any command', () => {
  for (const change of [{ GITHUB_ACTIONS: 'false' }, { RUNNER_ENVIRONMENT: 'self-hosted' }, { PUBLISH: 'true' }, { SMOKE_IMAGE: 'other:image' }, { VM_STORAGE_BUILDER: 'default' }]) {
    const state = fixture([80, 80])
    expect(() => prepareVmStorageCapacity({ ...state, env: { ...valid, ...change } })).toThrow()
    expect(state.calls).toEqual([])
  }
})
it('preserves existing capacity without pruning any cache', () => {
  const state = fixture([80, 80])
  expect(prepareVmStorageCapacity(state).reclaimed).toBe(false)
  expect(state.calls.every(args => args[0] === 'image')).toBe(true)
})
it('reclaims only the explicitly selected disposable builder and preserves candidate identity', () => {
  const state = fixture([20, 60])
  expect(prepareVmStorageCapacity(state)).toMatchObject({ reclaimed: true, imageId: identity })
  expect(state.calls).toContainEqual(['buildx', 'prune', '--builder', valid.VM_STORAGE_BUILDER, '--all', '--force'])
  expect(state.calls).toHaveLength(3)
})
it('fails qualification when capacity remains missing instead of skipping the growth boundary', () => {
  const state = fixture([20, 30])
  expect(() => prepareVmStorageCapacity(state)).toThrow('available bytes')
  expect(state.calls.filter(args => args[0] === 'buildx')).toHaveLength(1)
})
it('rejects candidate replacement during reclamation', () => {
  expect(() => prepareVmStorageCapacity(fixture([20, 60], true))).toThrow('candidate image changed')
})

const digest = `sha256:${'c'.repeat(64)}`
const tag = {
  ...valid,
  GITHUB_EVENT_NAME: 'push',
  GITHUB_REF: 'refs/tags/v0.93.0',
  GITHUB_JOB: 'image',
  GITHUB_REPOSITORY_OWNER: 'leo91000',
  PUBLISH: 'true',
  VM_STORAGE_QUALIFICATION: '',
  VALIDATION_ONLY: '',
  IMAGE_DIGEST: digest,
  SMOKE_IMAGE: `ghcr.io/leo91000/cairn@${digest}`,
}

it('reclaims the tag builder on a cold build and checks the pulled digest twice', () => {
  const state = fixture([41, 65])
  const receipt = prepareVmStorageCapacity({ ...state, env: tag })
  expect(receipt).toMatchObject({ reclaimed: true, imageId: identity })
  const inspect = ['image', 'inspect', '--format', '{{.Id}}', tag.SMOKE_IMAGE]
  expect(state.calls).toEqual([
    inspect,
    ['buildx', 'prune', '--builder', tag.VM_STORAGE_BUILDER, '--all', '--force'],
    inspect,
  ])
})

it('allows warm tag builds without reclamation and reserves guest extraction space', () => {
  expect(prepareVmStorageCapacity({ ...fixture([52, 52]), env: tag }).reclaimed).toBe(false)
  expect(() => prepareVmStorageCapacity({ ...fixture([48, 51]), env: tag })).toThrow('available bytes')
  expect(() => prepareVmStorageCapacity({ ...fixture([41, 65], true), env: tag })).toThrow('candidate image changed')
})

it('refuses any other publication or mismatched tag candidate before touching Docker', () => {
  for (const change of [
    { RUNNER_ENVIRONMENT: 'self-hosted' },
    { GITHUB_JOB: 'other' },
    { GITHUB_EVENT_NAME: 'workflow_dispatch' },
    { GITHUB_REF: 'refs/heads/main' },
    { VM_STORAGE_QUALIFICATION: 'true' },
    { VALIDATION_ONLY: 'true' },
    { VM_STORAGE_BUILDER: 'default' },
    { PUBLISH: 'false' },
    { IMAGE_DIGEST: identity },
    { IMAGE_DIGEST: 'latest', SMOKE_IMAGE: 'ghcr.io/leo91000/cairn@latest' },
    { SMOKE_IMAGE: 'cairn:test' },
    { GITHUB_REPOSITORY_OWNER: 'other' },
  ]) {
    const state = fixture([41, 65])
    expect(() => prepareVmStorageCapacity({ ...state, env: { ...tag, ...change } })).toThrow()
    expect(state.calls).toEqual([])
  }
})
