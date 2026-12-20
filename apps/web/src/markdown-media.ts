import type { Renderer } from 'marked'
import type { Deliverable } from '../../../packages/contracts/artifacts'
import { apiResourceUrl } from './api'
import { beaconOrigin, installationSubdomains } from './beacon-location'
import { artifactLink, artifactUrl } from './deliverables'
import { inlinePage } from './inline-page'

export type ArtifactResolver = (id: string, source: 'reference' | 'url') => Deliverable | undefined

// Keep the custom scheme out of HTML. Only Marked image tokens can create a
// placeholder, and the per-render attribute is removed before mounting.
export function markdownMedia(renderer: Renderer, failedPreviews: Set<string>, reply = false) {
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

  return (container: HTMLElement, resolve: ArtifactResolver | undefined, beforePreviews: () => void) => {
    for (const placeholder of container.querySelectorAll(`span[${marker}]`))
      placeholder.textContent = references[Number(placeholder.getAttribute(marker))]!.alt
    beforePreviews()
    prepareImages(container, failedPreviews, resolve)
    if (!references.length)
      return
    for (const placeholder of container.querySelectorAll(`span[${marker}]`)) {
      const { destination, alt } = references[Number(placeholder.getAttribute(marker))]!
      const id = /^artifact:([\w-]+)$/.exec(destination)?.[1]
      const item = id ? resolve?.(id, 'reference') : undefined
      if (reply && item?.kind === 'code' && /\.html?$/i.test(item.name))
        placeholder.replaceWith(inlinePage(item, alt || item.title))
      else
        showArtifact(placeholder, alt, item, failedPreviews)
    }
  }
}

function showArtifact(placeholder: Element, alt: string, item: Deliverable | undefined, failedPreviews: Set<string>) {
  if (!item || (item.kind !== 'image' && item.kind !== 'video')) {
    placeholder.replaceWith(unavailable(alt))
    return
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
    return
  }

  media.addEventListener('error', () => {
    // Reconciliation can discard a duplicate video in the inert document.
    // Its load error says nothing about the video kept in the reply.
    if (media instanceof HTMLVideoElement && !media.isConnected)
      return

    fallback()
  }, { once: true })
  media.src = src
}

function unavailable(alt: string) {
  const message = document.createElement('span')
  message.className = 'text-muted'
  message.textContent = alt ? `${alt} · File unavailable` : 'File unavailable'
  return message
}

function prepareImages(container: HTMLElement, failedPreviews: Set<string>, resolve?: ArtifactResolver) {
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

    // Older replies embedded the private download URL. Match the installation and
    // chat before resolving its ID, then rebuild the URL just like a new embed.
    if (/^\/api\/(?:installations\/[^/]+\/api\/)?(?:chats|runs)\/[^/]+\/artifacts\//i.test(url.pathname)) {
      const local = url.origin === window.location.origin || url.origin === beaconOrigin
      const sibling = installationSubdomains && url.hostname.endsWith(`.${new URL(beaconOrigin).hostname}`)
      if (local || sibling) {
        const target = artifactLink(url.href, window.location.origin)
        const item = target ? resolve?.(target.id, 'url') : undefined
        showArtifact(image, image.alt, target && item?.chatId === target.chatId ? item : undefined, failedPreviews)
        continue
      }
    }

    if (url.origin === window.location.origin || !['https:', 'http:'].includes(url.protocol) || url.username || url.password) {
      image.src = src
      continue
    }

    const fallback = () => {
      failedPreviews.add(url.href)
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
    }

    if (failedPreviews.has(url.href)) {
      fallback()
      continue
    }

    image.addEventListener('error', fallback, { once: true })
    image.src = src
  }
}
