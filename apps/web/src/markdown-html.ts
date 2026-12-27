import type { ObjectDirective } from 'vue'
import { DURATION, EASE_SETTLE } from './motion'
import { ReplyTables } from './reply-tables'

const tables = new WeakMap<HTMLElement, ReplyTables>()

const arrivalAlpha = [25, 45, 64, 78, 89, 96]
const arrivalTones = new Map<string, number>()
let arrivalSheet: CSSStyleSheet | undefined

// Fade each fragment from its own colour: links, quotes and code keep their tone.
// Chromium can resolve currentColor in ::highlight() to black, so use the computed value.
function arrivalTone(color: string) {
  let tone = arrivalTones.get(color)
  if (tone !== undefined)
    return tone

  if (!arrivalSheet) {
    arrivalSheet = new CSSStyleSheet()
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, arrivalSheet]
  }

  tone = arrivalTones.size
  arrivalTones.set(color, tone)
  arrivalAlpha.forEach((alpha, step) => {
    arrivalSheet!.insertRule(`::highlight(cairn-arrival-${tone}-${step}) { color: color-mix(in srgb, ${color} ${alpha}%, transparent); }`)
  })
  return tone
}

// A range changes paint only. Wrapping individual tokens would split words, selection
// and shaping, and force the next Markdown comparison to replace those wrappers.
function revealText(text: Text, start: number) {
  if (!CSS.highlights || !text.parentElement || !text.data.slice(start).trim())
    return

  const range = new Range()
  range.setStart(text, start)
  range.setEnd(text, text.length)
  const tone = arrivalTone(getComputedStyle(text.parentElement).color)
  const began = performance.now()
  let previous: Highlight | undefined

  function paint() {
    previous?.delete(range)
    const step = Math.floor((performance.now() - began) / 24)
    if (step >= arrivalAlpha.length || !text.isConnected)
      return

    const name = `cairn-arrival-${tone}-${step}`
    previous = CSS.highlights.get(name)
    if (!previous) {
      previous = new Highlight()
      CSS.highlights.set(name, previous)
    }

    previous.add(range)
    requestAnimationFrame(paint)
  }

  paint()
}

// A row added to a table being written fades in as it rises the last few pixels into place.
const ROW_ARRIVAL: Keyframe[] = [
  { opacity: 0, transform: 'translateY(4px)' },
  { opacity: 1, transform: 'none' },
]

// Fade only the characters after the words the reader has already seen.
function revealAfter(node: Node, seen: number) {
  if (node instanceof Text) {
    revealText(node, seen)
    return
  }

  const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT)
  for (let text = walker.nextNode() as Text | null; text; text = walker.nextNode() as Text | null) {
    if (seen < text.length)
      revealText(text, seen)
    seen = Math.max(0, seen - text.length)
  }
}

// Only descend into ordinary Markdown containers with identical attributes.
// Keep media, interactive diagrams and foreign markup on the whole-node path.
// Returns the visible words a closing delimiter moved out of a text node, or false.
function patchGrowingNode(current: ChildNode, next: ChildNode, animate: boolean): string | false {
  if (current instanceof Text && next instanceof Text) {
    // Closing a Markdown delimiter can move the last words into a new inline
    // element. Keep the text node that owns the selection before those words.
    if (current.data.startsWith(next.data)) {
      const moved = current.data.slice(next.length)
      current.deleteData(next.length, moved.length)
      return moved
    }

    // Marked terminates even an unfinished code line with a newline. Insert
    // before it so the browser keeps ranges in the already visible code.
    const terminalBreak = current.data.endsWith('\n') && current.parentElement?.matches('pre.reply-code > code')
    const start = terminalBreak ? current.length - 1 : current.length
    if (!next.data.startsWith(current.data.slice(0, start)))
      return false

    current.replaceData(start, current.length - start, next.data.slice(start))
    if (animate)
      revealText(current, start)
    return ''
  }

  if (current instanceof HTMLElement && next instanceof HTMLElement
    && current.matches('p,strong,em,del,h1,h2,h3,h4,h5,h6,ul,ol,li,blockquote,div.reply-grid,div.markdown-table,table,thead,tbody,tr,th,td,pre.reply-code,pre.reply-code > code')
    && current.cloneNode(false).isEqualNode(next.cloneNode(false))) {
    updateHtml(current, next, animate)
    return ''
  }

  return false
}

/** Move sanitized document nodes directly; retain equal prefix/suffix blocks in the reader. */
function updateHtml(element: HTMLElement, next: HTMLElement, animate: boolean) {
  const previous = [...element.childNodes]
  const incoming = [...next.childNodes]
  let start = 0
  while (start < previous.length && start < incoming.length && previous[start]!.isEqualNode(incoming[start]!))
    start++

  let oldEnd = previous.length
  let newEnd = incoming.length
  while (oldEnd > start && newEnd > start && previous[oldEnd - 1]!.isEqualNode(incoming[newEnd - 1]!)) {
    oldEnd--
    newEnd--
  }

  let moved = ''
  if (start < oldEnd && start < newEnd) {
    const patched = patchGrowingNode(previous[start]!, incoming[start]!, animate)
    if (patched !== false) {
      moved = patched
      start++
    }
  }

  const anchor = previous[oldEnd] ?? null
  for (let index = start; index < oldEnd; index++)
    previous[index]!.remove()

  const fragment = document.createDocumentFragment()
  for (let index = start; index < newEnd; index++)
    fragment.append(incoming[index]!)
  element.insertBefore(fragment, anchor)
  if (animate && start === oldEnd) {
    for (let index = start; index < newEnd; index++) {
      const node = incoming[index]!
      // A completed link or emphasis wraps words already on screen: keep them still.
      const text = node.textContent ?? ''
      const seen = moved.startsWith(text) ? text.length : text.startsWith(moved) ? moved.length : 0
      moved = moved.slice(seen)
      if (seen || node instanceof Text)
        revealAfter(node, seen)
      else if (node instanceof HTMLTableRowElement || node instanceof HTMLTableSectionElement)
        node.animate(ROW_ARRIVAL, { duration: DURATION.quick, easing: EASE_SETTLE })
      else if (node instanceof HTMLElement)
        node.animate({ opacity: [0.25, 1] }, { duration: 160, easing: 'ease-out' })
    }
  }

  // The computed container must not retain the unused copies of unchanged blocks.
  next.replaceChildren()
}

// Only Markdown.vue supplies this directive: its value has passed through DOMPurify,
// highlighting, table wrapping and the existing link/image transformations.
export const markdownHtml: ObjectDirective<HTMLElement, HTMLElement> = {
  beforeMount(element, { value }) {
    // A new reply has no prefix or suffix to reconcile.
    while (value.firstChild)
      element.append(value.firstChild)
  },
  mounted(element) {
    const reader = new ReplyTables(updateHtml)
    tables.set(element, reader)
    reader.refresh(element)
  },
  beforeUnmount(element) {
    tables.get(element)?.destroy()
    tables.delete(element)
  },
  updated(element, { value, oldValue }) {
    if (value !== oldValue) {
      const reader = tables.get(element)
      reader?.reset()
      const animate = element.hasAttribute('data-streaming')
        && !element.closest('.restoring-motion')
        && !matchMedia('(prefers-reduced-motion: reduce)').matches
      updateHtml(element, value, animate)
      reader?.refresh(element, animate)
    }
  },
}
