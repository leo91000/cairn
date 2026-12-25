import { expect, it, vi } from 'vitest'
import { ApiError } from '../src/api'
import { useResourceSave } from '../src/resourceSave'

vi.mock('../src/api', () => ({
  ApiError: class extends Error {
    constructor(message: string, readonly status: number) { super(message) }
  },
}))

interface Resource { id: string, name?: string }

/** An editor whose form is read again by each update, while its creation is read once. */
function editor<Form extends object>(form: Form) {
  const saver = useResourceSave()
  const create = vi.fn<(input: Form & { creationId: string }) => Promise<Resource>>()
  const update = vi.fn<(id: string, latest: Form) => Promise<Resource>>()
  const save = () => saver.save({
    creation: creationId => ({ ...form, creationId }),
    create,
    update: id => update(id, { ...form }),
  })

  return {
    saver,
    create,
    update,
    save,
  }
}

it('replays an uncertain creation unchanged and applies later edits to the acquired id', async () => {
  const form = { name: 'Original mission', schedule: { cron: '0 9 * * 1' } }
  const {
    saver,
    create,
    update,
    save,
  } = editor(form)
  create
    .mockRejectedValueOnce(new ApiError('', 0))
    .mockResolvedValueOnce({ id: 'created-id' })
  update
    .mockRejectedValueOnce(new ApiError('Invalid schedule', 400))
    .mockResolvedValueOnce({ id: 'created-id', name: 'Edited mission' })

  await expect(save()).rejects.toThrow()
  const original = structuredClone(create.mock.calls[0][0])
  form.name = 'Edited mission'
  form.schedule.cron = 'invalid'
  await expect(save()).rejects.toThrow('Invalid schedule')
  expect(create.mock.calls[1][0]).toEqual(original)
  expect(original).toMatchObject({ name: 'Original mission', schedule: { cron: '0 9 * * 1' } })
  expect(update.mock.calls[0]).toEqual(['created-id', { name: 'Edited mission', schedule: { cron: 'invalid' } }])
  expect(saver.savedId.value).toBe('created-id')

  form.schedule.cron = ''
  expect(await save()).toMatchObject({ name: 'Edited mission' })
  expect(update.mock.calls[1][0]).toBe('created-id')
  expect(create).toHaveBeenCalledTimes(2)
})

it('returns a creation confirmed at once without updating it', async () => {
  const { create, update, save } = editor({ name: 'Agent' })
  create.mockResolvedValueOnce({ id: 'agent-id', name: 'Agent' })

  expect(await save()).toEqual({ id: 'agent-id', name: 'Agent' })
  expect(update).not.toHaveBeenCalled()
})

it('allows correction after a rejected creation without changing the session identity', async () => {
  const form = { path: '/missing' }
  const {
    saver,
    create,
    update,
    save,
  } = editor(form)
  create
    .mockRejectedValueOnce(new ApiError('Directory does not exist', 400))
    .mockResolvedValue({ id: 'project-id' })
  update.mockResolvedValue({ id: 'project-id' })

  await expect(save()).rejects.toThrow('Directory does not exist')
  expect(saver.pendingCreation.value).toBe(false)
  form.path = '/existing'
  await save()

  expect(create.mock.calls[1][0]).toEqual({ path: '/existing', creationId: create.mock.calls[0][0].creationId })
})

it('retains a server-error creation payload and resets the identity for the next editor session', async () => {
  const form = { name: 'First' }
  const { saver, create, save } = editor(form)
  create
    .mockRejectedValueOnce(new ApiError('Response failed after commit', 500))
    .mockResolvedValueOnce({ id: 'second-agent' })
  await expect(save()).rejects.toThrow()
  expect(saver.pendingCreation.value).toBe(true)

  saver.reset()
  form.name = 'Second'
  await save()
  expect(create.mock.calls[1][0].name).toBe('Second')
  expect(create.mock.calls[1][0].creationId).not.toBe(create.mock.calls[0][0].creationId)
})

it('applies current edits after an uncertain creation followed by a rejected replay', async () => {
  const form = { name: 'Original project' }
  const {
    saver,
    create,
    update,
    save,
  } = editor(form)
  create
    .mockRejectedValueOnce(new ApiError('', 0))
    .mockRejectedValueOnce(new ApiError('Rate limited', 429))
    .mockResolvedValueOnce({ id: 'existing-project', name: 'Original project' })
  update.mockResolvedValueOnce({ id: 'existing-project', name: 'Latest project' })

  await expect(save()).rejects.toThrow()
  await expect(save()).rejects.toThrow('Rate limited')
  expect(saver.pendingCreation.value).toBe(true)
  form.name = 'Latest project'
  expect((await save()).name).toBe('Latest project')
  expect(update.mock.calls).toEqual([['existing-project', { name: 'Latest project' }]])
})

it('treats a timeout response as an uncertain creation', async () => {
  const form = { name: 'Original mission' }
  const {
    saver,
    create,
    update,
    save,
  } = editor(form)
  create
    .mockRejectedValueOnce(new ApiError('Timed out', 408))
    .mockResolvedValueOnce({ id: 'created-mission' })
  update.mockResolvedValueOnce({ id: 'created-mission' })

  await expect(save()).rejects.toThrow('Timed out')
  expect(saver.pendingCreation.value).toBe(true)
  form.name = 'Updated mission'
  await save()
  expect(create.mock.calls[1]).toEqual(create.mock.calls[0])
})

it('recovers a GitHub import before updating its editable project fields', async () => {
  const saver = useResourceSave()
  const form = { name: 'Imported project', path: '', sourceMode: 'remote' }
  const create = vi.fn()
    .mockRejectedValueOnce(new ApiError('', 0))
    .mockResolvedValueOnce({ id: 'imported-project', path: '/cloned/repository', sourceMode: 'local' })
  const update = vi.fn(async (id: string, latest: typeof form) => ({ id, ...latest }))
  const save = () => saver.save({
    creation: () => ({ repository: 'owner/repository', name: 'Imported project' }),
    create,
    update: id => update(id, { ...form }),
    onCreated: (saved) => {
      expect(saver.savedId.value).toBe(saved.id)
      form.path = saved.path
      form.sourceMode = saved.sourceMode
    },
  })

  await expect(save()).rejects.toThrow()
  form.name = 'Renamed project'
  await save()
  expect(create.mock.calls[1]).toEqual(create.mock.calls[0])
  expect(update.mock.calls).toEqual([['imported-project', { name: 'Renamed project', path: '/cloned/repository', sourceMode: 'local' }]])
})

it('recovers a committed creation whose response lacks its identity', async () => {
  const {
    saver,
    create,
    update,
    save,
  } = editor({ name: 'Created agent' })
  create
    .mockResolvedValueOnce({} as Resource)
    .mockResolvedValueOnce({ id: 'created-agent' })
  update.mockResolvedValue({ id: 'created-agent' })

  await expect(save()).rejects.toThrow('resource identity')
  expect(saver.savedId.value).toBeNull()
  expect(saver.pendingCreation.value).toBe(true)
  await save()
  expect(create.mock.calls[1]).toEqual(create.mock.calls[0])
  expect(saver.savedId.value).toBe('created-agent')
})

it('submits a corrected creation again after another lost reply', async () => {
  const form = { name: 'Original agent' }
  const {
    saver,
    create,
    update,
    save,
  } = editor(form)
  create.mockRejectedValueOnce(new ApiError('', 0))
  await expect(save()).rejects.toThrow()
  const { creationId } = create.mock.calls[0][0]
  expect(() => saver.replacePendingCreation({ creationId: 'another' })).toThrow('No matching creation')

  saver.replacePendingCreation({ name: 'Corrected agent', creationId } as { creationId: string })
  create.mockResolvedValueOnce({ id: 'agent-id' })
  update.mockResolvedValueOnce({ id: 'agent-id' })
  await save()
  expect(create.mock.calls[1][0]).toEqual({ name: 'Corrected agent', creationId })
})
