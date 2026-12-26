import type { Deliverable } from '../../../packages/contracts/artifacts'
import type { ActivityEntry } from '../src/activity'
import { describe, expect, it } from 'vitest'
import { artifactLink, artifactUrl, latestArtifacts } from '../../../packages/contracts/artifacts'
import { deliveryEntries, hasArtifactThumbnail } from '../src/deliverables'

function image(id: string, version: number, createdAt: number, messageId = 'turn1'): Deliverable {
  return {
    id,
    chatId: 'chat',
    messageId,
    key: 'mobile',
    version,
    title: 'Mobile',
    name: 'mobile.png',
    kind: 'image',
    mediaType: 'image/png',
    size: 12,
    createdAt,
    url: 'javascript:alert(1)',
    group: '',
    previewStatus: 'none',
  }
}

describe('published deliverables', () => {
  it('uses small images or generated previews for thumbnails', () => {
    const file = image('shot', 1, 0)
    expect(hasArtifactThumbnail(file)).toBe(true)
    expect(hasArtifactThumbnail({ ...file, size: 0 })).toBe(false)
    expect(hasArtifactThumbnail({ ...file, size: 128 * 1024 + 1 })).toBe(false)
    expect(hasArtifactThumbnail({ ...file, size: 64 * 1024 * 1024, previewStatus: 'ready' })).toBe(true)
    expect(hasArtifactThumbnail({ ...file, kind: 'code' })).toBe(false)
  })

  it('keeps versions with their answer while the library selects the latest revision', () => {
    const entries: ActivityEntry[] = [{
      kind: 'message',
      role: 'user',
      id: 'a',
      time: 1,
      text: 'Create',
    }, {
      kind: 'message',
      id: 'b',
      time: 5,
      text: 'Done',
    }, {
      kind: 'message',
      role: 'user',
      id: 'c',
      time: 6,
      text: 'Improve',
    }, {
      kind: 'message',
      id: 'd',
      time: 10,
      text: 'Improved',
    }]
    const files = [image('old', 1, 3), image('new', 2, 8, 'turn2')]
    const result = deliveryEntries(entries, files)
    expect(result.map(entry => entry.id)).toEqual(['a', 'b', 'deliverables:after:b', 'c', 'd', 'deliverables:after:d'])
    expect(latestArtifacts(files).map(item => item.id)).toEqual(['new'])
  })
  it('keeps rails attached to the same answers when earlier history arrives', () => {
    const message = (time: number, role?: 'user'): ActivityEntry => ({
      kind: 'message',
      id: String(time),
      text: 'Message',
      time,
      role,
    })
    const recent = [message(100, 'user'), message(110)]
    const files = [image('a', 1, 95), image('b', 1, 105, 'turn2')]
    const rails = (entries: ActivityEntry[]) => deliveryEntries(entries, files)
      .filter(entry => entry.kind === 'deliverables')
      .map(entry => entry.id)
    const before = rails(recent)
    const after = rails([message(90, 'user'), message(99), ...recent])

    expect(before[1]).toBe('deliverables:after:110')
    expect(after[1]).toBe(before[1])
    expect(after[0]).not.toBe(before[1])
  })

  it('keeps a publication before expiration when the agent stopped without replying', () => {
    const entries: ActivityEntry[] = [
      {
        kind: 'message',
        role: 'user',
        id: 'a',
        time: 1,
        text: 'Create',
      },
      { kind: 'expiration', id: 'expiration:3', time: 3 },
      {
        kind: 'message',
        role: 'user',
        id: 'b',
        time: 4,
        text: 'Continue',
      },
    ]
    const files = [image('file', 1, 2), image('new', 2, 5, 'turn2')]
    expect(deliveryEntries(entries, files).map(entry => entry.id))
      .toEqual(['a', 'deliverables:after:a', 'expiration:3', 'b', 'deliverables:after:b'])
  })

  it('shows published files before an unfinished answer and never crosses a later user message', () => {
    const entries: ActivityEntry[] = [{
      kind: 'message',
      id: 'a',
      time: 1,
      text: 'Working',
    }, {
      kind: 'message',
      role: 'user',
      id: 'b',
      time: 5,
      text: 'Next',
    }]
    expect(deliveryEntries(entries, [image('file', 1, 3)]).map(entry => entry.kind)).toEqual(['message', 'deliverables', 'message'])
    expect(deliveryEntries([], [image('file', 1, 3)])[0].kind).toBe('deliverables')
    expect(artifactUrl(image('file', 1, 3))).toBe('/api/chats/chat/artifacts/file')
  })
})

it('resolves artifact message links only against the connected origin', () => {
  const origin = 'https://cairn.example'
  for (const link of ['/api/chats/chat/artifacts/file', 'https://cairn.example/api/chats/chat/artifacts/file?download=1#top'])
    expect(artifactLink(link, origin)).toEqual({ chatId: 'chat', id: 'file' })
  for (const link of ['https://other.example/api/chats/chat/artifacts/file', '//other.example/api/chats/chat/artifacts/file', 'https://user@cairn.example/api/chats/chat/artifacts/file', 'https://cairn.example:444/api/chats/chat/artifacts/file', '/api/chats/chat/artifacts', '/api/chats/chat/artifacts/file/preview', '/api/runs/run/artifacts/file', 'javascript:alert(1)', 'file:///api/chats/chat/artifacts/file'])
    expect(artifactLink(link, origin)).toBeNull()
})
