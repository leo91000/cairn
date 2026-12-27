import type { Deliverable } from '../../../packages/contracts/artifacts'
import type { ActivityEntry } from './activity'
import { artifactLink as sharedArtifactLink, artifactUrl as sharedArtifactUrl } from '../../../packages/contracts/artifacts'
import { apiResourceUrl, apiUrl, state } from './api'
import {
  FileCode,
  FileImage,
  FileText,
  Play,
} from './icons'
import {
  SHARED_CHAT,
  sharedFile,
  sharedFileUrl,
  sharedSource,
} from './shared-source'

export function artifactUrl(item: Deliverable, action?: 'preview' | 'download') {
  if (sharedSource.value)
    return sharedFileUrl(sharedSource.value, item.id, action)
  return apiUrl(sharedArtifactUrl(item, action).slice(4))
}

// A lazy image in a horizontal strip can still fetch many neighboring files.
// Use the original only when it is small enough to stand in for a thumbnail.
export function hasArtifactThumbnail(item: Deliverable) {
  return item.previewStatus === 'ready'
    || (item.kind === 'image' && item.size > 0 && item.size <= 128 * 1024)
}

export function artifactIcon(item: Deliverable) {
  if (item.kind === 'image')
    return FileImage
  if (item.kind === 'code')
    return FileCode
  if (item.kind === 'video' || item.kind === 'audio')
    return Play
  return FileText
}

/** The address at which this page's reader opens a link that names a file. */
export function artifactHref(link: string, id: string) {
  return sharedSource.value ? sharedFileUrl(sharedSource.value, id) : apiResourceUrl(link)
}

export function artifactLink(link: string, origin: string) {
  if (sharedSource.value) {
    const id = sharedFile(sharedSource.value, link)
    return id ? { chatId: SHARED_CHAT, id } : null
  }

  try {
    const url = new URL(link, origin)
    const prefix = apiUrl('')
    if (state.installationId && url.pathname.startsWith(`${prefix}/`))
      url.pathname = `/api${url.pathname.slice(prefix.length)}`
    return sharedArtifactLink(url.href, origin)
  }
  catch { return null }
}

export function deliveryEntries(entries: ActivityEntry[], files: Deliverable[]) {
  const groups = new Map<number, Deliverable[]>()
  const versions = new Map<string, Deliverable>()
  for (const file of files) {
    const key = `${file.messageId ?? ''}:${file.key}`
    if ((versions.get(key)?.version ?? 0) < file.version)
      versions.set(key, file)
  }

  for (const file of versions.values()) {
    let position = entries.length - 1
    for (let index = 0; index < entries.length; index++) {
      const entry = entries[index]
      if (entry.kind === 'expiration' && entry.time != null && entry.time >= file.createdAt) {
        position = index - 1
        break
      }

      if (entry.kind !== 'message' || entry.time < file.createdAt)
        continue
      position = entry.role === 'user' ? index - 1 : index
      break
    }

    const group = groups.get(position) ?? []
    group.push(file)
    groups.set(position, group)
  }

  const result: (ActivityEntry | { kind: 'deliverables', id: string, files: Deliverable[] })[] = []

  function append(index: number) {
    const files = groups.get(index)
    if (!files)
      return

    // Paging changes positions. Keep the rail with its preceding entry so Vue
    // never treats files from another answer as additions to this one.
    const anchor = index < 0 ? 'start' : `after:${entries[index]!.id}`
    result.push({ kind: 'deliverables', id: `deliverables:${anchor}`, files })
  }

  append(-1)
  for (const [index, entry] of entries.entries()) {
    result.push(entry)
    append(index)
  }

  return result
}
