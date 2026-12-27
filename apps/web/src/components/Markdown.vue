<script setup lang="ts">
import type { Deliverable } from '../../../../packages/contracts/artifacts'
import type { ArtifactResolver, ImageResolver } from '../markdown-media'
import DOMPurify from 'dompurify'
import { marked, Renderer } from 'marked'
import {
  computed,
  onBeforeUnmount,
  ref,
} from 'vue'
import { api, notify } from '../api'
import { clientPerformance } from '../client-performance'
import { artifactHref, artifactLink } from '../deliverables'
import { isDiagramLanguage } from '../diagram'
import { DiagramCache, diagramFigure, diagramFonts } from '../diagram-svg'
import { HighlightCache } from '../highlight-cache'
import { Check, Copy, ExternalLink } from '../icons'
import { inlinePage } from '../inline-page'
import { useLiveMoments } from '../live-moments'
import { markdownHtml as vMarkdownHtml } from '../markdown-html'
import { markdownMedia, MarkdownPreviews } from '../markdown-media'
import { ArtifactViewer, DiagramViewer } from '../markdown-viewers'
import { prepareReplyTables } from '../reply-tables'
import { sharedSource } from '../shared-source'
import { streamCaret } from '../stream-caret'
import { streamingText } from '../stream-text'
import { iconBase } from '../ui'
import { copyText } from '../use-copy-text'

const props = defineProps<{
  content: string
  streaming?: boolean
  reply?: boolean
  compactLinks?: boolean
  resolveArtifact?: ArtifactResolver
  resolveImage?: ImageResolver
}>()
// A caret marks where the reply being written continues, and fades once it is complete.
const live = useLiveMoments()
const caret = streamCaret(() => !!props.streaming, () => !live())
const opening = ref<{ key: number, items: Deliverable[], id: string }>()
// A viewer that failed to load never mounts again: each opening has its own.
let openings = 0
const viewing = ref<{ key: number, source: string, returnFocus: HTMLElement }>()
const unavailable = ref(false)
const loading = ref(false)
const error = ref('')
const previews = new MarkdownPreviews()
let highlights: HighlightCache | undefined
let diagrams: DiagramCache | undefined
// Sources whose figure shows its code; re-renders while streaming keep the reader's choice.
const sourceViews = new Set<string>()
let request: AbortController | undefined
const copyTimers = new Map<HTMLButtonElement, ReturnType<typeof setTimeout>>()
onBeforeUnmount(() => {
  request?.abort()
  for (const timer of copyTimers.values())
    clearTimeout(timer)
})

async function copyDiagram(button: HTMLButtonElement, source: string) {
  if (!await copyText(source) || !button.isConnected)
    return
  const icon = button.querySelector('i')
  icon?.classList.replace(Copy, Check)
  button.title = 'Copied'
  clearTimeout(copyTimers.get(button))
  copyTimers.set(button, setTimeout(() => {
    icon?.classList.replace(Check, Copy)
    button.title = 'Copy source'
    copyTimers.delete(button)
  }, 1500))
}

function diagramAction(event: MouseEvent) {
  const button = event.target instanceof Element ? event.target.closest<HTMLButtonElement>('button[data-diagram-action]') : null
  const figure = button?.closest<HTMLElement>('figure.diagram')
  if (!button || !figure)
    return false
  const source = figure.querySelector('.diagram-source code')?.textContent ?? ''
  const kind = button.dataset.diagramAction
  if (kind === 'source') {
    const showing = figure.classList.toggle('diagram-showing-source')
    button.setAttribute('aria-pressed', String(showing))
    if (showing)
      sourceViews.add(source)
    else
      sourceViews.delete(source)
  }
  else if (kind === 'copy') {
    void copyDiagram(button, source)
  }
  else if (kind === 'expand') {
    error.value = ''
    unavailable.value = false
    viewing.value = { key: ++openings, source, returnFocus: button }
  }

  return true
}

function onClick(event: MouseEvent) {
  if (!diagramAction(event))
    void openLink(event)
}

async function openLink(event: MouseEvent) {
  if (event.defaultPrevented || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)
    return
  const anchor = event.target instanceof Element ? event.target.closest('a[href]') : null
  const target = anchor && artifactLink(anchor.getAttribute('href')!, window.location.origin)
  if (!target)
    return
  event.preventDefault()
  request?.abort()
  const controller = new AbortController()
  request = controller
  loading.value = true
  unavailable.value = false
  error.value = ''
  try {
    const items = sharedSource.value?.files ?? await api<Deliverable[]>(`/chats/${target.chatId}/artifacts`, { signal: controller.signal })
    if (controller.signal.aborted)
      return
    if (!items.some(item => item.id === target.id && item.chatId === target.chatId)) {
      unavailable.value = true
      return
    }

    opening.value = { key: ++openings, items, id: target.id }
  }
  catch (e) {
    if (!controller.signal.aborted)
      error.value = (e as Error).message
  }
  finally {
    if (!controller.signal.aborted)
      loading.value = false
  }
}

/** A real closing delimiter is present in raw Markdown but excluded from its parsed literal. */
function closedFence(raw: string, literal: string) {
  const opening = /^ {0,3}(`{3,}|~{3,})/.exec(raw)?.[1]
  if (!opening)
    return false
  const trailingFences = (text: string) => {
    let count = 0
    let end = text.length
    while (end > 0) {
      const start = text.lastIndexOf('\n', end - 1)
      const line = text.slice(start + 1, end).replace(/^[ \t>]*/, '').trim()
      end = start
      if (!line)
        continue
      if (line.length < opening.length || line !== opening[0]!.repeat(line.length))
        break
      count++
    }

    return count
  }

  // Literal lines may themselves end with indented ticks; count the entire trailing run.
  return trailingFences(raw) > trailingFences(literal)
}

const html = computed(() => clientPerformance.measure('MARKDOWN', () => {
  let rawHtml = false
  // Streaming fences stay code until their closing fence arrives, so drawings never flicker.
  const codeRenderer = new Renderer()
  const renderMedia = markdownMedia(codeRenderer, previews, props.reply ? inlinePage : undefined)
  const tableAttribute = `data-table-${crypto.randomUUID()}`
  const renderTable = codeRenderer.table.bind(codeRenderer)
  if (props.reply)
    codeRenderer.table = token => renderTable(token).replace('<table>', `<table ${tableAttribute}>`)
  const snippetAttribute = `data-snippet-${crypto.randomUUID()}`
  const closedFenceAttribute = `data-diagram-${crypto.randomUUID()}`
  let hasDiagrams = false
  const renderCode = codeRenderer.code.bind(codeRenderer)
  codeRenderer.code = (token) => {
    const rendered = renderCode(token)
    if (!isDiagramLanguage(token.lang?.split(/\s/)[0])) {
      return props.reply && /^ {0,3}(?:`{3,}|~{3,})/.test(token.raw)
        ? rendered.replace('<pre>', `<pre ${snippetAttribute}>`)
        : rendered
    }

    if (!closedFence(token.raw, token.text))
      return rendered
    hasDiagrams = true
    return rendered.replace('<pre>', `<pre ${closedFenceAttribute}>`)
  }

  const parsed = marked.parse(props.streaming ? streamingText(props.content) : props.content, {
    async: false,
    renderer: codeRenderer,
    walkTokens(token) {
      if (token.type === 'html')
        rawHtml = true
      // Sync parsing needs no callback results. Avoid growing the result array
      // that Marked concatenates at each token while collecting async work.
      return []
    },
  }) as string
  // Keep image sources inert until URLs are checked and error handlers installed.
  const inert = document.createElement('template').content.ownerDocument
  const container = inert.createElement('div')
  container.innerHTML = DOMPurify.sanitize(parsed)
  const blocks = container.querySelectorAll('pre code')
  if (blocks.length) {
    highlights ??= new HighlightCache()
    highlights.beginRender()
  }
  else {
    highlights = undefined
  }

  if (hasDiagrams) {
    // Layouts measured before the web fonts loaded are redone once they arrive.
    void diagramFonts.value
    diagrams ??= new DiagramCache()
    diagrams.beginRender()
  }
  else {
    diagrams = undefined
  }

  const diagramFigures = new Set<Element>()

  for (const code of blocks) {
    const language = [...code.classList].find(name => name.startsWith('language-'))?.slice(9)
    const source = (code.textContent || '').replace(/\n$/, '')
    const closed = code.parentElement!.hasAttribute(closedFenceAttribute)
    code.parentElement!.removeAttribute(closedFenceAttribute)
    const figure = isDiagramLanguage(language) && closed && diagramFigure(source, diagrams!, sourceViews.has(source))
    if (figure) {
      diagramFigures.add(figure)
      code.parentElement!.replaceWith(figure)
      continue
    }

    code.innerHTML = highlights!.render(code.textContent || '', language)
  }

  for (const table of container.querySelectorAll('table')) {
    const scroll = document.createElement('div')
    scroll.className = 'markdown-table'
    if (table.tHead)
      scroll.style.setProperty('--columns', String(table.tHead.rows[0]?.cells.length ?? 1))
    table.replaceWith(scroll)
    scroll.append(table)
  }

  if (props.compactLinks) {
    // Reports often contain bare artifact paths. Link only this known route,
    // leaving existing links and code untouched, and retain the viewer handler.
    const walker = document.createTreeWalker(container, NodeFilter.SHOW_TEXT)
    const nodes: Text[] = []
    while (walker.nextNode()) {
      const parent = walker.currentNode.parentElement
      const figure = parent?.closest('figure.diagram')
      if (!parent?.closest('a, code, pre') && (!figure || !diagramFigures.has(figure)))
        nodes.push(walker.currentNode as Text)
    }

    for (const node of nodes) {
      const matches = [...node.data.matchAll(/(?<![\w/])\/api\/chats\/[\w-]+\/artifacts\/[\w-]+/g)]
      if (!matches.length)
        continue
      const fragment = document.createDocumentFragment()
      let offset = 0
      for (const match of matches) {
        fragment.append(node.data.slice(offset, match.index))
        const link = document.createElement('a')
        link.setAttribute('href', match[0])
        link.textContent = match[0]
        fragment.append(link)
        offset = match.index + match[0].length
      }

      fragment.append(node.data.slice(offset))
      node.replaceWith(fragment)
    }
  }

  for (const link of container.querySelectorAll('a[href]')) {
    link.setAttribute('target', '_blank')
    link.setAttribute('rel', 'noopener noreferrer')
    const href = link.getAttribute('href')!
    const file = artifactLink(href, window.location.origin)
    if (file)
      link.setAttribute('href', artifactHref(href, file.id))
    const figure = link.closest('figure.diagram')
    const generated = figure !== null && diagramFigures.has(figure)
    if (props.compactLinks && !generated && link.textContent === href) {
      try {
        const url = new URL(href, window.location.href)
        if (!['https:', 'http:'].includes(url.protocol))
          continue
        const github = url.hostname === 'github.com'
        link.textContent = artifactLink(href, window.location.origin)
          ? 'View file'
          : github && /^\/[^/]+\/[^/]+\/actions\/runs\/\d+/.test(url.pathname)
            ? 'View workflow'
            : github && /^\/[^/]+\/[^/]+\/commit\//.test(url.pathname)
              ? 'View commit'
              : url.hostname
        link.setAttribute('title', href)
      }
      catch { /* Keep the original label for malformed URLs. */ }
    }
  }

  if (rawHtml) {
    // Existing link/table transformations can create nodes in parser-sensitive
    // contexts (SVG, textarea, etc.). Preserve their historical HTML round-trip.
    const transformed = container.innerHTML
    container.innerHTML = transformed
  }

  if (props.reply) {
    for (const link of container.querySelectorAll<HTMLAnchorElement>(':scope > p > a[href]')) {
      const href = link.getAttribute('href')!
      const label = link.textContent ?? ''
      // The streaming tail stays an inline link: its next words would turn a pill back.
      const tail = props.streaming && link.parentElement === container.lastElementChild
      if (tail || link.parentElement!.childNodes.length !== 1 || link.childElementCount || !label || label.length > 36
        || label === href || !/^https?:\/\//.test(href) || href.includes('/artifacts/')) {
        continue
      }

      link.classList.add('reply-source')
      const icon = document.createElement('i')
      icon.className = `${iconBase} ${ExternalLink}`
      icon.setAttribute('aria-hidden', 'true')
      link.prepend(icon)
    }

    // Only fences emitted by the Markdown renderer get a clipboard action.
    // Install it after normalization so it survives a document containing raw HTML.
    for (const pre of container.querySelectorAll(`pre[${snippetAttribute}]`)) {
      pre.removeAttribute(snippetAttribute)
      const code = pre.querySelector('code')
      if (pre.parentElement !== container || !code)
        continue
      const language = [...code.classList].find(name => name.startsWith('language-'))?.slice(9, 41)
      pre.setAttribute('data-language', language || 'Code')
      pre.classList.add('reply-code')
      const copy = document.createElement('button')
      copy.type = 'button'
      copy.title = 'Copy code'
      copy.setAttribute('aria-label', copy.title)
      copy.className = 'reply-code-copy'
      const icon = document.createElement('i')
      icon.className = `${iconBase} ${Copy}`
      icon.setAttribute('aria-hidden', 'true')
      copy.append(icon)
      copy.addEventListener('click', async () => {
        // The button may outlive several streamed revisions of its sibling.
        const current = copy.nextElementSibling?.textContent ?? ''
        if (await copyText(current.replace(/\n$/, '')))
          notify('Code copied')
      })
      pre.prepend(copy)
    }
  }

  renderMedia(container, props.resolveArtifact, () => {
    if (props.reply)
      prepareReplyTables(container, tableAttribute)
  }, props.resolveImage)
  return container
}))
</script>

<template>
  <div
    v-markdown-html="html"
    :data-streaming="streaming || undefined"
    :data-caret="caret"
    class="markdown text-sm leading-[1.8] wrap-anywhere"
    @click="onClick"
  />
  <p v-if="loading" role="status" class="text-sm text-muted">
    Opening file…
  </p>
  <p v-if="unavailable" role="status" class="text-sm text-muted">
    This file is no longer available. It may have been deleted.
  </p>
  <p v-if="error" role="alert" class="text-sm text-danger">
    {{ error }}
  </p>
  <ArtifactViewer
    v-if="opening"
    :key="opening.key"
    :items="opening.items"
    :initial="opening.id"
    @close="opening = undefined"
  />
  <DiagramViewer
    v-if="viewing"
    :key="viewing.key"
    :source="viewing.source"
    :return-focus="viewing.returnFocus"
    :opening-link="loading"
    :link-error="unavailable ? 'This file is no longer available.' : error"
    @open-link="openLink"
    @close="viewing = undefined"
  />
</template>

<style>
.markdown[data-caret='ending'] {
  --markdown-caret-fade: markdown-caret-out var(--duration-quick) ease-out forwards;
}

/* The caret follows the last words of the text being written: the last paragraph, list item or
   heading, within lists and quotes. It is drawn, never part of the text to select or copy, and
   holds still: the words arriving are the reply's sign of life. Code and tables have none. */
.markdown[data-caret] :is(p, li, h1, h2, h3, h4, h5, h6):last-child:not(
  .markdown[data-caret] :not(:last-child) *,
  :is(pre, table, figure) *,
  :has(> :is(p, ul, ol, pre, blockquote, div, table, figure, h1, h2, h3, h4, h5, h6))
)::after {
  content: '';
  display: inline-block;
  width: 2px;
  height: 1.1em;
  margin-inline-start: 3px;
  vertical-align: -0.2em;
  border-radius: 1px;
  background: currentColor;
  opacity: 0.55;
  pointer-events: none;
  user-select: none;
  animation: var(--markdown-caret-fade, none);
}

@keyframes markdown-caret-out {
  to {
    opacity: 0;
  }
}
</style>
