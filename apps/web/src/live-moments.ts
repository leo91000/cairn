import type { InjectionKey } from 'vue'
import { inject, provide, watch } from 'vue'
import { DURATION, EASE_SETTLE } from './motion'

/**
 * Key moments of a conversation (a question to answer, an automatic recovery, an outcome that needs
 * attention, new deliverables) appear and leave in place. What a conversation opens with, or what
 * joins while it opens, is already there: only a change observed afterwards moves. Android mirrors
 * this in Moments.kt.
 */
export const OPENING_GRACE = 700

/** Mirrors `--ease-spring` in `signal.css`, which the Web Animations API cannot read. */
export const EASE_SPRING = 'cubic-bezier(0.34, 1.4, 0.64, 1)'

const liveMomentsKey: InjectionKey<() => boolean> = Symbol('live moments')

export function reducedMotion() {
  return typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches
}

/** Tells whether a moment changing now was observed live, given when its conversation last opened. */
export function liveMoments(now: () => number = Date.now) {
  let openingUntil = 0
  return {
    opened() {
      openingUntil = now() + OPENING_GRACE
    },
    live(loading = false) {
      return now() >= openingUntil && !loading && !reducedMotion()
    },
  }
}

/** Lets the moments of the conversation opened under [opening] know when they are observed live. */
export function provideLiveMoments(opening: () => unknown, loading: () => boolean = () => false) {
  const moments = liveMoments()
  watch(opening, () => moments.opened(), { immediate: true })
  provide(liveMomentsKey, () => moments.live(loading()))
}

/** Outside a conversation, only reduced motion keeps a moment still. */
export function useLiveMoments() {
  return inject(liveMomentsKey, () => !reducedMotion())
}

const closed: Keyframe = {
  height: '0px',
  paddingTop: '0px',
  paddingBottom: '0px',
  marginTop: '0px',
  marginBottom: '0px',
  borderTopWidth: '0px',
  borderBottomWidth: '0px',
  opacity: 0,
  transform: 'translateY(6px)',
}

/** The element as it stands, mid-animation included, so an interrupted collapse turns back smoothly. */
function standing(element: HTMLElement): Keyframe {
  const style = getComputedStyle(element)
  return {
    height: `${element.offsetHeight}px`,
    paddingTop: style.paddingTop,
    paddingBottom: style.paddingBottom,
    marginTop: style.marginTop,
    marginBottom: style.marginBottom,
    borderTopWidth: style.borderTopWidth,
    borderBottomWidth: style.borderBottomWidth,
    opacity: Number(style.opacity || 1),
    transform: 'none',
  }
}

const collapsing = new WeakMap<Element, { animation: Animation, overflow: string }>()

/** Ends a collapse in progress and returns the element to its own style. */
export function stopCollapse(element: Element) {
  const current = collapsing.get(element)
  if (!current)
    return
  collapsing.delete(element)
  current.animation.cancel()
  ;(element as HTMLElement).style.overflow = current.overflow
}

function collapse(element: HTMLElement, keyframes: Keyframe[], done: () => void) {
  const overflow = element.style.overflow
  element.style.overflow = 'hidden'
  const animation = element.animate(keyframes, { duration: DURATION.base, easing: EASE_SETTLE, fill: 'forwards' })
  collapsing.set(element, { animation, overflow })
  animation.onfinish = () => {
    stopCollapse(element)
    done()
  }
}

/** Opens the element's height as it fades in and rises a few pixels; it ends exactly at rest. */
export function expandIn(element: HTMLElement, done: () => void, live: boolean) {
  stopCollapse(element)
  if (!live)
    return done()

  collapse(element, [closed, standing(element)], done)
}

/** Closes the element's height as it fades out, from wherever it stands. */
export function collapseOut(element: HTMLElement, done: () => void, live: boolean) {
  const from = standing(element)
  stopCollapse(element)
  if (!live)
    return done()

  collapse(element, [from, closed], done)
}

/** A deliverable joining a rail rises 8px from slightly smaller, one after another. */
export const CASCADE = {
  keyframes: [
    { opacity: 0, transform: 'translateY(8px) scale(0.97)' },
    { opacity: 1, transform: 'none' },
  ] as Keyframe[],
  options: { duration: DURATION.slow, easing: EASE_SETTLE, fill: 'backwards' } as KeyframeAnimationOptions,
  stagger: 60,
}

/** Lets [elements] arrive in order; each waits hidden for its turn. */
export function cascade(elements: Element[]) {
  return elements.map((element, index) => element.animate(CASCADE.keyframes, { ...CASCADE.options, delay: index * CASCADE.stagger }))
}

/** What identifies a deliverable across its versions: a new version replaces its card in place. */
export function deliverableIdentity(item: { messageId?: string | null, key: string }) {
  return `${item.messageId ?? ''}:${item.key}`
}

/** The identities of [current] that [previous] did not have, in rail order. */
export function joined(previous: string[], current: string[]) {
  const known = new Set(previous)
  return current.filter(identity => !known.has(identity))
}

const marked = new Set<string>()

/** Whether a moment is marked for the first time: a card mounted again elsewhere is not. */
export function firstMark(key: string) {
  if (marked.has(key))
    return false

  marked.add(key)
  return true
}
