import { expect, it, vi } from 'vitest'
import { listNativeCallers } from '../../../packages/contracts/generated/listNativeCallers'
import { listNodes } from '../../../packages/contracts/generated/listNodes'
import { updateNode } from '../../../packages/contracts/generated/updateNode'
import { updateNodeStorage } from '../../../packages/contracts/generated/updateNodeStorage'
import * as nodes from '../../../packages/contracts/nodes'
import corpus from '../../../tests/fixtures/node-contracts.json'
import { nodeBackend } from '../src/agent-access'
import { machineOrder } from '../src/machine-work'
import { setupComponent } from './setup-component'

const node = corpus.views[0]!

function setup(component = 'views/Nodes.vue') {
  const api = vi.fn().mockResolvedValue([])
  const refresh = vi.fn().mockResolvedValue(undefined)
  const share = vi.fn()
  const emit = vi.fn()
  const state = { agents: [{ id: 'agent', access: { backend: 'firecracker' } }] }
  const page = setupComponent(component, {
    '../api': {
      api,
      refresh,
      notify() {},
      state,
    },
    '../space-status': { shareSpaceRead: () => share },
    '../navigation-focus': { useBusyFocus() {}, useSteadyFocus() {} },
    '../agent-access': { nodeBackend },
    '../machine-work': { machineOrder },
    '../../../../packages/contracts/nodes': nodes,
    '../../../../packages/contracts/generated/listNodes': { listNodes },
    '../../../../packages/contracts/generated/listNativeCallers': { listNativeCallers },
    '../../../../packages/contracts/generated/updateNode': { updateNode },
    '../../../../packages/contracts/generated/updateNodeStorage': { updateNodeStorage },
  }, { props: { node }, emit })
  return {
    page,
    api,
    refresh,
    share,
    emit,
  }
}

it('preserves exact MiB budgets when renaming a machine', async () => {
  const { page, api } = setup()
  const limits = { cpu: 4, memoryMiB: 4095, diskMiB: 4097 }
  page.edit({ ...node, limits })
  page.editing.value.name = 'Renamed'
  await page.save()

  expect(JSON.parse(api.mock.calls[0]![1].body)).toMatchObject({ name: 'Renamed', limits })
})

it('keeps the newest inventory error through an older failure and an older success', async () => {
  const { page, api, share } = setup()
  const first = Promise.withResolvers()
  const second = Promise.withResolvers()
  api.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise).mockRejectedValueOnce(new Error('Newest'))
  const olderFailure = page.load()
  const olderSuccess = page.load()
  await page.load()
  first.reject(new Error('Older'))
  await olderFailure
  second.resolve([])
  await olderSuccess

  expect(page.loaded.value).toBe(true)
  expect(page.refreshError.value).toBe('Newest')
  expect(share).toHaveBeenCalledExactlyOnceWith(undefined)
  await page.load()
  expect(page.refreshError.value).toBe('')
  expect(share).toHaveBeenLastCalledWith([])
})

it('offers retirement after successful grants even when a workspace list fails', async () => {
  const { page, api, refresh } = setup()
  const next = { ...node, id: 'next', capabilities: { ...node.capabilities, backend: 'firecracker' } }
  page.switchBackend(node)
  page.enrollment.value = { nodeId: next.id, backend: 'firecracker' }
  api.mockResolvedValueOnce([node, next])
  await page.load()
  page.granted.value = ['agent']
  refresh.mockRejectedValueOnce(new Error('Projects unavailable'))
  await page.saveGrants()

  expect(api).toHaveBeenCalledWith('/nodes/next/agents', expect.objectContaining({ method: 'PUT' }))
  expect(page.retiring.value).toMatchObject({ previous: { id: node.id }, next: { id: next.id } })
  expect(page.error.value).toBe('')
})

it.each([true, false])('keeps a reopened storage draft when a previous save settles (success %s)', async (success) => {
  const { page, api, emit } = setup('components/NodeStorage.vue')
  const pending = Promise.withResolvers()
  api.mockReturnValueOnce(pending.promise)
  page.open()
  const saving = page.save()
  page.policy.value = null
  page.open()
  page.policy.value.reserveMiB = 4096
  if (success)
    pending.resolve(node)
  else
    pending.reject(new Error('Earlier save failed'))
  await saving

  expect(page.policy.value.reserveMiB).toBe(4096)
  expect(page.error.value).toBe('')
  expect(page.busy.value).toBe(false)
  expect(emit).toHaveBeenCalledTimes(success ? 1 : 0)
})
