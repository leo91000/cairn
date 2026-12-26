import type { ChatAttachment } from '../../../packages/contracts/chats'
import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'

const { blob, summary, state } = vi.hoisted(() => ({
  blob: vi.fn(),
  summary: vi.fn(),
  state: { installationId: '', accountId: '', csrf: '' },
}))
vi.mock('../src/api', () => ({
  api: summary,
  apiBlob: blob,
  apiUrl: (path: string) => path,
  state,
  ApiError: class extends Error {
    constructor(message: string, readonly status: number) { super(message) }
  },
}))

const { ApiError } = await import('../src/api')
const {
  attachmentFile,
  attachmentUrl,
  loadPreview,
  loadSummary,
} = await import('../src/attachment-media')

afterEach(() => {
  vi.useRealTimers()
  vi.clearAllMocks()
  Object.assign(state, { installationId: '', accountId: '', csrf: '' })
})

function makeAttachment(id: string, name: string, mediaType: string, overrides: Partial<ChatAttachment> = {}): ChatAttachment {
  return {
    id,
    chatId: 'chat',
    digest: '',
    createdAt: 0,
    name,
    size: 10,
    kind: 'file',
    mediaType,
    ...overrides,
  }
}

it('retries a temporary preview failure after expiry even while its card remains mounted', async () => {
  vi.useFakeTimers()
  const attachment = makeAttachment('temporary', 'brief.pdf', 'application/pdf')
  blob.mockRejectedValueOnce(new ApiError('Installation unavailable', 503))
  const first = loadPreview(attachment)
  expect(await first.promise).toBeNull()
  await vi.advanceTimersByTimeAsync(61_000)

  blob.mockResolvedValueOnce(new Blob(['preview'], { type: 'image/jpeg' }))
  const reopened = loadPreview(attachment)
  const url = await reopened.promise
  expect(blob).toHaveBeenCalledTimes(2)
  expect(url).toMatch(/^blob:/)
  URL.revokeObjectURL(url!)
})

it('retries temporary summary failures but keeps unsupported previews missing', async () => {
  vi.useFakeTimers()
  const attachment = makeAttachment('summary', 'notes.txt', 'text/plain')
  summary.mockRejectedValueOnce(new TypeError('offline'))
  expect(await loadSummary(attachment).promise).toBeNull()
  blob.mockRejectedValueOnce(new ApiError('Preview unavailable', 404))
  expect(await loadPreview(attachment).promise).toBeNull()
  await vi.advanceTimersByTimeAsync(61_000)

  summary.mockResolvedValueOnce({ lines: 2, excerpt: 'one\ntwo' })
  expect(await loadSummary(attachment).promise).toEqual({ lines: 2, excerpt: 'one\ntwo' })
  expect(await loadPreview(attachment).promise).toBeNull()
  expect(summary).toHaveBeenCalledTimes(2)
  expect(blob).toHaveBeenCalledTimes(1)
})

it('revokes a pending preview after it is evicted and finishes loading', async () => {
  const revoked = vi.spyOn(URL, 'revokeObjectURL')
  const attachment = makeAttachment('evicted-pending', 'image.png', 'image/png', { kind: 'image' })
  let finish!: (blob: Blob) => void
  blob.mockImplementationOnce(() => new Promise<Blob>(resolve => finish = resolve))
  const pending = loadPreview(attachment)
  pending.users = 0 // The last card unmounted while its download was pending.
  blob.mockResolvedValue(new Blob(['preview'], { type: 'image/jpeg' }))
  for (let index = 0; index < 120; index++)
    await loadPreview({ ...attachment, id: `eviction-${index}` }).promise

  finish(new Blob(['late preview'], { type: 'image/jpeg' }))
  const url = await pending.promise
  expect(revoked).toHaveBeenCalledWith(url)
  const requests = blob.mock.calls.length
  await loadPreview(attachment).promise
  expect(blob).toHaveBeenCalledTimes(requests + 1)
  revoked.mockRestore()
})

it('downloads full originals through the binary stream route', async () => {
  const attachment = makeAttachment('original', 'archive.zip', 'application/zip', { size: 10 * 1024 * 1024 })
  blob.mockResolvedValueOnce(new Blob([new Uint8Array(attachment.size)], { type: attachment.mediaType }))
  const original = await attachmentFile(attachment)
  expect(original.size).toBe(attachment.size)
  expect(original.name).toBe(attachment.name)
  expect(blob).toHaveBeenCalledWith('/chats/chat/attachments/original/stream')
  expect(attachmentUrl(attachment)).toBe('/chats/chat/attachments/original')
})

it('does not retry a failed download in a newly selected installation', async () => {
  const attachment = makeAttachment('switched-download', 'notes.txt', 'text/plain', { size: 6 })
  let fail!: (reason: Error) => void
  blob.mockImplementationOnce(() => new Promise<Blob>((_, reject) => fail = reject))
  const pending = attachmentFile(attachment)
  state.installationId = 'other'
  fail(new ApiError('Not found', 404))
  await expect(pending).rejects.toMatchObject({ status: 404 })
  expect(blob).toHaveBeenCalledTimes(1)
})

it('isolates previews and summaries between installations, accounts and sessions', async () => {
  const attachment = makeAttachment('restored-id', 'brief.pdf', 'application/pdf', { chatId: 'restored-chat', size: 100 })
  blob.mockResolvedValue(new Blob(['preview'], { type: 'image/jpeg' }))
  const urls = new Set<string | null>()
  for (const scope of [
    { installationId: 'one', accountId: 'alice', csrf: 'first' },
    { installationId: 'two', accountId: 'alice', csrf: 'first' },
    { installationId: 'two', accountId: 'bob', csrf: 'first' },
    { installationId: 'two', accountId: 'bob', csrf: 'second' },
  ]) {
    Object.assign(state, scope)
    summary.mockResolvedValueOnce({ pages: urls.size + 1 })
    urls.add(await loadPreview(attachment).promise)
    expect(await loadSummary(attachment).promise).toEqual({ pages: urls.size })
  }

  expect(urls.size).toBe(4)
  expect(blob).toHaveBeenCalledTimes(4)
  expect(summary).toHaveBeenCalledTimes(4)
  for (const url of urls)
    URL.revokeObjectURL(url!)
})

it('types downloaded SVGs for image decoding without changing the server response', async () => {
  const attachment = makeAttachment('vector', 'logo.svg', 'application/octet-stream', { size: 100 })
  blob.mockResolvedValue(new Blob(['<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"/>'], { type: attachment.mediaType }))
  const url = await loadPreview(attachment).promise
  expect(blob).toHaveBeenCalledWith('/chats/chat/attachments/vector/stream')
  expect((await fetch(url!).then(response => response.blob())).type).toBe('image/svg+xml')
  expect((await attachmentFile(attachment)).type).toBe('image/svg+xml')
  URL.revokeObjectURL(url!)
})
