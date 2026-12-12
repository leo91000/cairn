import type { Renderer } from 'marked'
import type { Deliverable } from '../../../packages/contracts/artifacts'
import { apiResourceUrl } from './api'
import { artifactUrl } from './deliverables'

export type ArtifactResolver = (id: string) => Deliverable | undefined

// Keep the custom scheme out of HTML. Only Marked image tokens can create a
// placeholder, and the per-render attribute is removed before mounting.
export function markdownMedia(renderer: Renderer, failedPreviews: Set<string>) {
  const marker = `data-media-${crypto.randomUUID()}`
  const references: { destination: string, alt: string }[] = []
  const image = renderer.image.bind(renderer)
  renderer.image = (token) => {
    if (!/^artifact:/i.test(token.href))
      return image(token)
    const alt = renderer.parser.parseInline(token.tokens, renderer.parser.textRenderer)
    const index = references.push({ destination: token.href, alt }) - 1
    return `<span ${marker}="${index}"></span>`
  }

  return (container: HTMLElement, resolve?: ArtifactResolver) => {
    if (!references.length)
      return
    for (const placeholder of container.querySelectorAll(`span[${marker}]`)) {
      const { destination, alt } = references[Number(placeholder.getAttribute(marker))]!
      const id = /^artifact:([\w-]+)$/.exec(destination)?.[1]
      const item = id && resolve?.(id)
      if (!item || (item.kind !== 'image' && item.kind !== 'video')) {
        placeholder.replaceWith(unavailable(alt))
        continue
      }

      const label = alt || item.title || item.name
      const link = document.createElement('a')
      link.href = artifactUrl(item)
      link.target = '_blank'
      link.rel = 'noopener noreferrer'
      link.className = 'inline-block max-w-full'
      const media = document.createElement(item.kind === 'image' ? 'img' : 'video')
      media.className = 'block max-h-96 max-w-full rounded-lg object-contain'
      if (media instanceof HTMLImageElement) {
        media.alt = label
        media.loading = 'lazy'
        link.append(media)
        placeholder.replaceWith(link)
      }
      else {
        media.controls = true
        media.playsInline = true
        media.preload = 'metadata'
        media.setAttribute('aria-label', label)
        if (item.previewStatus === 'ready')
          media.poster = artifactUrl(item, 'preview')
        link.textContent = `Open video · ${label}`
        placeholder.replaceWith(media, link)
      }

      const src = artifactUrl(item, item.kind === 'image' && item.previewStatus === 'ready' ? 'preview' : undefined)
      const fallback = () => {
        failedPreviews.add(src)
        media.remove()
        link.textContent = `Preview unavailable · Open ${label}`
      }

      if (failedPreviews.has(src)) {
        fallback()
        continue
      }

      media.addEventListener('error', fallback, { once: true })
      media.src = src
    }
  }
}

function unavailable(alt: string) {
  const message = document.createElement('span')
  message.className = 'text-muted'
  message.textContent = alt ? `${alt} · File unavailable` : 'File unavailable'
  return message
}

export function prepareImages(container: HTMLElement) {
  for (const image of container.querySelectorAll<HTMLImageElement>('img[src]')) {
    const src = apiResourceUrl(image.getAttribute('src')!)
    let url: URL
    try {
      url = new URL(src, window.location.href)
    }
    catch {
      image.replaceWith(unavailable(image.alt))
      continue
    }

    // An ordinary image URL must not bypass the conversation's artifact list.
    if (/^\/api\/(?:installations\/[^/]+\/api\/)?(?:chats|runs)\/[^/]+\/artifacts\//i.test(url.pathname)) {
      image.replaceWith(unavailable(image.alt))
      continue
    }

    image.src = src
    if (url.origin === window.location.origin || !['https:', 'http:'].includes(url.protocol) || url.username || url.password)
      continue
    image.addEventListener('error', () => {
      const label = image.alt || 'Open image'
      if (image.closest('a')) {
        image.replaceWith(label)
        return
      }

      const link = document.createElement('a')
      link.href = url.href
      link.target = '_blank'
      link.rel = 'noopener noreferrer'
      link.textContent = label
      image.replaceWith(link)
    }, { once: true })
  }
}
