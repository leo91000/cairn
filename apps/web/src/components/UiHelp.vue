<script setup lang="ts">
import {
  nextTick,
  onBeforeUnmount,
  ref,
  useId,
} from 'vue'
import { Info } from '../icons'
import { trackMenuAnchor } from '../menu-anchor'
import Icon from './Icon.vue'

// The longer explanation of a setting, behind a small "i". A mouse reads it by resting on the
// button; a press keeps it open, which is how touch and the keyboard read it. What a person must
// know before acting (losses, costs, access) stays written on the page.
// Never place it inside a <label>: it would take the label's name and presses.
defineProps<{
  /** What it explains, as named on the page. */
  about: string
  text?: string
  /** Names the explanation for a control's `aria-describedby`. */
  id?: string
  /** Sits at the end of the field's name, in a `relative` parent that holds the label. */
  corner?: boolean
}>()
const WIDTH = 320
const OPEN_DELAY_MS = 120
const CLOSE_DELAY_MS = 180
const trigger = ref<HTMLButtonElement>()
const bubble = ref<HTMLElement>()
const open = ref(false)
const position = ref<Record<string, string>>({})
const generated = useId()
let kept = false
let timer: ReturnType<typeof setTimeout> | undefined
let stopTracking: (() => void) | undefined

function place(rect: DOMRect) {
  const width = Math.min(WIDTH, innerWidth - 16)
  const left = Math.max(8, Math.min(rect.left - 12, innerWidth - width - 8))
  const roomBelow = innerHeight - rect.bottom - 14
  const roomAbove = rect.top - 14
  const above = roomBelow < 200 && roomAbove > roomBelow
  position.value = {
    width: 'max-content',
    maxWidth: `${width}px`,
    left: `${left}px`,
    top: above ? 'auto' : `${rect.bottom + 6}px`,
    bottom: above ? `${innerHeight - rect.top + 6}px` : 'auto',
    maxHeight: `${above ? roomAbove : roomBelow}px`,
  }
}

async function show(keep: boolean) {
  clearTimeout(timer)
  kept ||= keep
  if (open.value)
    return

  open.value = true
  await nextTick()
  const anchor = trigger.value
  if (!open.value || !anchor)
    return

  const bounds = anchor.getBoundingClientRect()
  place(bounds)
  bubble.value?.showPopover?.()
  document.addEventListener('pointerdown', outside, true)
  document.addEventListener('keydown', escape, true)
  stopTracking = trackMenuAnchor(anchor, bounds, place, hide)
}

function hide() {
  clearTimeout(timer)
  kept = false
  if (!open.value)
    return

  open.value = false
  document.removeEventListener('pointerdown', outside, true)
  document.removeEventListener('keydown', escape, true)
  stopTracking?.()
  stopTracking = undefined
  // Closing what holds the focus would leave the keyboard nowhere.
  if (bubble.value?.contains(document.activeElement))
    trigger.value?.focus({ preventScroll: true })
  if (bubble.value?.matches(':popover-open'))
    bubble.value.hidePopover()
}

function toggle() {
  if (open.value && kept)
    hide()
  else
    void show(true)
}

function enter(event: PointerEvent) {
  if (event.pointerType !== 'mouse')
    return

  clearTimeout(timer)
  timer = setTimeout(() => void show(false), OPEN_DELAY_MS)
}

function leave() {
  clearTimeout(timer)
  if (!kept)
    timer = setTimeout(hide, CLOSE_DELAY_MS)
}

function blur(event: FocusEvent) {
  // Only the keyboard moves focus to another control without a press, which `outside` handles.
  // A long explanation takes the focus itself, to be scrolled.
  const next = event.relatedTarget as Node | null
  if (next && !bubble.value?.contains(next) && !trigger.value?.contains(next))
    hide()
}

function outside(event: Event) {
  const target = event.target as Node
  if (!bubble.value?.contains(target) && !trigger.value?.contains(target))
    hide()
}

// Escape closes the explanation only, not the dialog around it.
function escape(event: KeyboardEvent) {
  if (event.key !== 'Escape')
    return

  event.preventDefault()
  event.stopPropagation()
  hide()
}

onBeforeUnmount(hide)
</script>

<template>
  <span class="inline-flex shrink-0" :class="corner ? 'absolute -top-1 right-0' : 'relative'">
    <button
      ref="trigger"
      type="button"
      class="relative inline-grid size-6 place-items-center rounded-full text-muted transition-colors after:absolute after:-inset-1 hover:bg-hover hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent phone:after:-inset-2.5"
      :class="{ 'bg-hover text-ink': open }"
      :aria-label="`About ${about}`"
      :aria-describedby="id ?? generated"
      :aria-expanded="open"
      @click="toggle"
      @pointerenter="enter"
      @pointerleave="leave"
      @blur="blur"
    >
      <Icon :name="Info" :size="15" />
    </button>
    <!-- Always in the page, so that a control can be described by it while it is closed. -->
    <span
      :id="id ?? generated"
      ref="bubble"
      popover="manual"
      :style="position"
      class="pointer-events-auto fixed inset-auto m-0 overflow-y-auto overscroll-contain rounded-xl border border-line bg-raised px-3.5 py-2.5 text-left text-[13px] leading-relaxed font-normal wrap-anywhere whitespace-pre-line text-ink normal-case shadow-[0_9px_25px_#0003]"
      @pointerenter="enter"
      @pointerleave="leave"
      @blur="blur"
    ><slot>{{ text }}</slot></span>
  </span>
</template>
