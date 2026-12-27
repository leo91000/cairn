import type { Renderer } from 'marked'
import type { Deliverable } from '../../../packages/contracts/artifacts'
import { apiResourceUrl } from './api'
import { beaconOrigin, installationSubdomains } from './beacon-location'
import { artifactIcon, artifactLink, artifactUrl } from './deliverables'
import { CircleAlert, Maximize2 } from './icons'
import { DURATION } from './motion'
import { sharedSource } from './shared-source'
import { iconBase } from './ui'

export type ArtifactResolver = (id: string, source: 'reference' | 'url') => Deliverable | undefined

// A streamed reply is parsed repeatedly. Keep its first layout even if the
// thumbnail arrives later, and reproduce the same DOM for already playing media.
export class MarkdownPreviews {
  failed = new Set<string>()
  ready = new Set<string>()
  private occurrences = new Map<string, number>()

  beginRender() {
    this.occurrences.clear()
  }

  slot(src: string) {
    const index = this.occurrences.get(src) ?? 0
    this.occurrences.set(src, index + 1)
    return `${src}#${index}`
  }

  sizes = new Map<string, { width: number, ratio: number }>()

  size(item: Deliverable) {
    const url = artifactUrl(item)
    const previous = this.sizes.get(url)
    if (previous)
      return previous

    const { width, height } = item
    const known = width && width > 0 && height && height > 0
    const ratio = known ? width / height : 16 / 9
    const size = { width: Math.min(known ? width : Infinity, 384 * ratio), ratio }
    this.sizes.set(url, size)
    return size
  }
}

/** Where an image of the text really is: an address, null while it is read, '' when it cannot be, nothing for the ones it does not know. */
export type ImageResolver = (source: string) => string | null | undefined

// cloneNode omits event handlers and page properties. Recreate only previews generated from
// resolved artifacts, never a lookalike supplied as raw Markdown HTML.
const renderCopies = new WeakMap<Element, (copy: Element, previews: MarkdownPreviews) => void>()

// Keep the custom scheme out of HTML. Only Marked image tokens can create a
// placeholder, and the per-render attribute is removed before mounting.
export function markdownMedia(renderer: Renderer, previews: MarkdownPreviews, renderPage?: (item: Deliverable, label: string) => HTMLElement) {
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

  return (container: HTMLElement, resolve: ArtifactResolver | undefined, beforePreviews: () => void, resolveImage?: ImageResolver) => {
    for (const placeholder of container.querySelectorAll(`span[${marker}]`))
      placeholder.textContent = references[Number(placeholder.getAttribute(marker))]!.alt
    beforePreviews()
    previews.beginRender()
    // Number repeated sources in reading order, including legacy private URLs.
    for (const placeholder of container.querySelectorAll(`img[src], span[${marker}]`)) {
      if (placeholder instanceof HTMLImageElement) {
        const local = resolveImage?.(placeholder.getAttribute('src')!)
        if (local)
          placeholder.src = local
        else if (local === '')
          placeholder.replaceWith(unavailable(placeholder.alt))
        else if (local === null)
          placeholder.replaceWith(unavailable(placeholder.alt, 'Loading…'))
        else
          prepareImage(placeholder, previews, resolve)
        continue
      }

      const { destination, alt } = references[Number(placeholder.getAttribute(marker))]!
      const id = /^artifact:([\w-]+)$/.exec(destination)?.[1]
      const item = id ? resolve?.(id, 'reference') : undefined
      if (renderPage && item?.kind === 'code' && /\.html?$/i.test(item.name)) {
        const label = alt || item.title
        const page = renderPage(item, label)
        placeholder.replaceWith(page)
        if (page.closest('table'))
          renderCopies.set(page, copy => copy.replaceWith(renderPage(item, label)))
      }
      else {
        showArtifact(placeholder, alt, item, previews)
      }
    }
  }
}

export function cloneReplyTable(table: HTMLTableElement, previews: MarkdownPreviews) {
  previews.beginRender()
  const copy = table.cloneNode(true) as HTMLTableElement
  const selector = '.artifact-frame, cairn-html-preview'
  const frames = copy.querySelectorAll(selector)
  table.querySelectorAll(selector).forEach((frame, index) => {
    renderCopies.get(frame)?.(frames[index]!, previews)
  })
  return copy
}

function showArtifact(placeholder: Element, alt: string, item: Deliverable | undefined, previews: MarkdownPreviews) {
  if (!item || (item.kind !== 'image' && item.kind !== 'video')) {
    placeholder.replaceWith(unavailable(alt))
    return
  }

  const label = alt || item.title || item.name
  const link = document.createElement('a')
  link.href = artifactUrl(item)
  link.target = '_blank'
  link.rel = 'noopener noreferrer'
  const frame = document.createElement('span')
  frame.className = 'artifact-frame'
  const { width, ratio } = previews.size(item)
  frame.style.width = `${width}px`
  frame.style.aspectRatio = String(ratio)

  const media = document.createElement(item.kind === 'image' ? 'img' : 'video')
  const image = media instanceof HTMLImageElement
  const src = artifactUrl(item, image && item.previewStatus === 'ready' ? 'preview' : undefined)
  if (image) {
    media.alt = label
    media.loading = 'lazy'
    link.append(frame)
    placeholder.replaceWith(link)
  }
  else {
    media.controls = true
    media.playsInline = true
    media.preload = 'metadata'
    media.setAttribute('aria-label', label)
    if (item.previewStatus === 'ready')
      media.poster = artifactUrl(item, 'preview')
    const expand = document.createElement('i')
    expand.className = `${iconBase} ${Maximize2} size-3.5`
    expand.setAttribute('aria-hidden', 'true')
    const caption = document.createElement('span')
    caption.className = 'truncate'
    caption.textContent = `Open video · ${label}`
    link.className = 'artifact-open'
    link.setAttribute('aria-label', caption.textContent)
    link.append(expand, caption)
    placeholder.replaceWith(frame)

    // Fade the action without changing DOM attributes. Streamed Markdown
    // compares nodes for equality to preserve the playing video.
    let fade: Animation | undefined
    media.addEventListener('playing', () => {
      fade?.cancel()
      fade = link.animate(
        [{ opacity: 1, visibility: 'visible' }, { opacity: 0, visibility: 'hidden' }],
        { duration: matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : DURATION.quick, fill: 'forwards' },
      )
    })
    for (const event of ['pause', 'ended', 'error'])
      media.addEventListener(event, () => fade?.cancel())
  }

  if (frame.closest('table')) {
    renderCopies.set(frame, (copy, expanded) => {
      showArtifact(image ? copy.parentElement! : copy, alt, item, expanded)
    })
  }

  const slot = previews.slot(src)
  const icon = document.createElement('i')
  icon.setAttribute('aria-hidden', 'true')
  const fallback = () => {
    previews.failed.add(slot)
    frame.dataset.state = 'error'
    const badge = document.createElement('span')
    badge.className = 'grid size-8 shrink-0 place-items-center rounded-full bg-danger-surface text-danger'
    icon.className = `${iconBase} ${CircleAlert} size-5`
    badge.append(icon)
    const message = document.createElement('span')
    message.className = 'artifact-preview-error'
    const explanation = document.createElement('span')
    explanation.className = 'artifact-explanation'
    explanation.textContent = 'Preview unavailable'
    message.append(badge, explanation)
    link.setAttribute('aria-label', `Preview unavailable · Open ${label}`)
    if (image) {
      const action = document.createElement('span')
      action.className = 'max-w-full truncate text-accent underline'
      const name = document.createElement('span')
      name.className = 'artifact-name'
      name.textContent = ` ${label}`
      action.append('Open', name)
      message.append(action)
    }
    else {
      message.append(link)
    }

    frame.replaceChildren(message)
  }

  if (previews.failed.has(slot)) {
    fallback()
    return
  }

  frame.append(media)
  if (!image)
    frame.append(link)

  const loading = () => {
    frame.dataset.state = 'loading'
    const loader = document.createElement('span')
    loader.className = 'artifact-loader'
    loader.setAttribute('role', 'status')
    loader.setAttribute('aria-label', `Loading ${label}`)
    icon.className = `${iconBase} ${artifactIcon(item)}`
    loader.append(icon)
    media.after(loader)
    media.addEventListener(image ? 'load' : 'loadedmetadata', () => {
      if (!media.isConnected)
        return
      previews.ready.add(slot)
      loader.remove()
      frame.dataset.state = 'ready'
    }, { once: true })
  }

  // A ready slot is a hint for DOM comparison only. If reconciliation mounts
  // a replacement (e.g. a new poster), it must wait for its own load event.
  if (previews.ready.has(slot)) {
    frame.dataset.state = 'ready'
    queueMicrotask(() => {
      if (media.isConnected) {
        previews.ready.delete(slot)
        loading()
      }
    })
  }
  else {
    loading()
  }

  // Reconciliation discards duplicate players in the inert document. Their
  // cancelled loads must not mark the visible player as unavailable.
  media.addEventListener('error', () => {
    if (media.isConnected)
      fallback()
  }, { once: true })
  media.src = src
}

function unavailable(alt: string, state = 'File unavailable') {
  const message = document.createElement('span')
  message.className = 'text-muted'
  message.textContent = alt ? `${alt} · ${state}` : state
  return message
}

function prepareImage(image: HTMLImageElement, previews: MarkdownPreviews, resolve?: ArtifactResolver) {
  const src = apiResourceUrl(image.getAttribute('src')!)
  let url: URL
  try {
    url = new URL(src, window.location.href)
  }
  catch {
    image.replaceWith(unavailable(image.alt))
    return
  }

  // Older replies embedded the private download URL. Match the installation and
  // chat before resolving its ID, then rebuild the URL just like a new embed.
  const privateFile = /^\/api\/(?:installations\/[^/]+\/api\/)?(?:chats|runs)\/[^/]+\/artifacts\//i.test(url.pathname)
  if (sharedSource.value) {
    // On the page of a conversation link, any address of one of its files names that file.
    // Elsewhere in Cairn, its reader only reaches public files.
    const target = artifactLink(url.href, window.location.origin)
    if (target || privateFile || (url.origin === window.location.origin && !/^\/api\/public\/installations\/[^/]+\/(?:conversations\/[^/]+\/)?artifacts\/[^/]+$/.test(url.pathname))) {
      showArtifact(image, image.alt, target ? resolve?.(target.id, 'url') : undefined, previews)
      return
    }
  }
  else if (privateFile) {
    const local = url.origin === window.location.origin || url.origin === beaconOrigin
    const sibling = installationSubdomains && url.hostname.endsWith(`.${new URL(beaconOrigin).hostname}`)
    if (local || sibling) {
      const target = artifactLink(url.href, window.location.origin)
      const item = target ? resolve?.(target.id, 'url') : undefined
      showArtifact(image, image.alt, target && item?.chatId === target.chatId ? item : undefined, previews)
      return
    }
  }

  if (url.origin === window.location.origin || !['https:', 'http:'].includes(url.protocol) || url.username || url.password) {
    image.src = src
    return
  }

  const fallback = () => {
    previews.failed.add(url.href)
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

  if (previews.failed.has(url.href)) {
    fallback()
    return
  }

  image.addEventListener('error', fallback, { once: true })
  image.src = src
}
