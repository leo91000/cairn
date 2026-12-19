import type { ObjectDirective } from 'vue'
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

// Only descend into ordinary Markdown containers with identical attributes.
// Keep media, interactive diagrams and foreign markup on the whole-node path.
function patchGrowingNode(current: ChildNode, next: ChildNode, animate: boolean): boolean {
  if (current instanceof Text && next instanceof Text) {
    // Closing a Markdown delimiter can move the last words into a new inline
    // element. Keep the text node that owns the selection before those words.
    if (current.data.startsWith(next.data)) {
      current.deleteData(next.length, current.length - next.length)
      return true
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
    return true
  }

  if (current instanceof HTMLElement && next instanceof HTMLElement
    && current.matches('p,strong,em,del,h1,h2,h3,h4,h5,h6,ul,ol,li,blockquote,div.reply-grid,div.markdown-table,table,thead,tbody,tr,th,td,pre.reply-code,pre.reply-code > code')
    && current.cloneNode(false).isEqualNode(next.cloneNode(false))) {
    updateHtml(current, next, animate)
    return true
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

  if (start < oldEnd && start < newEnd && patchGrowingNode(previous[start]!, incoming[start]!, animate))
    start++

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
      if (node instanceof Text)
        revealText(node, 0)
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
      updateHtml(element, value, element.hasAttribute('data-streaming') && !matchMedia('(prefers-reduced-motion: reduce)').matches)
      reader?.refresh(element)
    }
  },
}
