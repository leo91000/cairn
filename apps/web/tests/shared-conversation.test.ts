import type { Deliverable } from '../../../packages/contracts/artifacts'
import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import { artifactLink, artifactUrl } from '../src/deliverables'
import {
  continueSharedMessage,
  readSharedConversation,
  sharedDeliverable,
  SharedReadError,
} from '../src/shared-conversation'
import { sharedSource } from '../src/shared-source'

const url = 'https://cairn.build/api/public/installations/home/conversations/token'
const file = { id: 'file-1', chatId: 'shared' } as Deliverable

afterEach(() => {
  sharedSource.value = undefined
  vi.unstubAllGlobals()
})

it('reads every file through the conversation link', () => {
  expect(artifactUrl(file)).toBe('/api/chats/shared/artifacts/file-1')
  sharedSource.value = { url, files: [file] }
  expect(artifactUrl(file)).toBe(`${url}/artifacts/file-1`)
  expect(artifactUrl(file, 'preview')).toBe(`${url}/artifacts/file-1?preview=1`)
  expect(artifactUrl(file, 'download')).toBe(`${url}/artifacts/file-1?download=1`)
})

it('opens the shared files a message names, and leaves every other link alone', () => {
  vi.stubGlobal('window', { location: new URL(url) })
  sharedSource.value = { url, files: [file] }
  const target = { chatId: 'shared', id: 'file-1' }
  for (const link of [
    '/api/chats/chat-1/artifacts/file-1',
    'https://leo.cairn.build/api/chats/chat-1/artifacts/file-1',
    'https://cairn.build/api/installations/home/api/chats/chat-1/artifacts/file-1?download=1',
    `${url}/artifacts/file-1`,
  ])
    expect(artifactLink(link, 'https://cairn.build'), link).toEqual(target)
  // A file this link does not publish is still a file, for the page to say so.
  for (const link of ['/api/chats/chat-1/artifacts/other', 'https://leo.cairn.build/api/chats/chat-1/artifacts/other', `${url}/artifacts/other`])
    expect(artifactLink(link, 'https://cairn.build'), link).toEqual({ chatId: 'shared', id: 'other' })
  for (const link of [
    'https://example.test/api/chats/chat-1/artifacts/other',
    'https://cairn.build/api/public/installations/home/conversations/other/artifacts/other',
    'https://example.test/artifacts/file-1',
    'https://[',
  ])
    expect(artifactLink(link, 'https://cairn.build'), link).toBeNull()
})

it('tells the versions of a file and the files of an answer apart', () => {
  const shared = {
    version: 1,
    title: 'Report',
    name: 'report.md',
    kind: 'markdown',
    mediaType: 'text/markdown',
    size: 1,
    createdAt: 1,
    previewStatus: 'none',
  } as const
  const [first, second, other] = [
    {
      ...shared,
      id: 'a',
      file: 0,
      answer: 0,
    },
    {
      ...shared,
      id: 'b',
      file: 0,
      answer: 1,
      version: 2,
    },
    {
      ...shared,
      id: 'c',
      file: 1,
      answer: 1,
    },
  ].map(sharedDeliverable)
  expect(first!.key).toBe(second!.key)
  expect(other!.key).not.toBe(second!.key)
  expect(first!.messageId).not.toBe(second!.messageId)
  expect(other!.messageId).toBe(second!.messageId)
  expect(first).toMatchObject({
    id: 'a',
    title: 'Report',
    url: '',
    group: '',
  })
})

function answer(status: number, body: unknown, type = 'application/json') {
  const fetched = vi.fn(async () => new Response(typeof body === 'string' ? body : JSON.stringify(body), { status, headers: { 'content-type': type } }))
  vi.stubGlobal('fetch', fetched)
  return fetched
}

it('tells why a link shows no conversation', async () => {
  for (const [status, reason] of [[404, 'gone'], [502, 'offline'], [503, 'offline'], [504, 'offline'], [429, 'busy'], [500, 'failed']] as const) {
    answer(status, '')
    const error = await readSharedConversation(url).catch(error => error)
    expect(error).toBeInstanceOf(SharedReadError)
    expect(error.reason).toBe(reason)
  }

  answer(200, '<!doctype html>', 'text/html; charset=utf-8')
  expect(await readSharedConversation(url)).toBeUndefined()
})

it('appends the next section of a long message', async () => {
  const fetched = answer(200, { id: 'a/b', text: ' end', nextOffset: null })
  const message = await continueSharedMessage(url, {
    id: 'a/b',
    role: 'agent',
    text: 'start',
    createdAt: 1,
    nextOffset: 5,
  })
  expect(fetched).toHaveBeenCalledWith(`${url}?data=1&message=a%2Fb&offset=5`, { signal: undefined, credentials: 'omit' })
  expect(message).toMatchObject({ text: 'start end', nextOffset: null, createdAt: 1 })
})
