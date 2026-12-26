<script setup lang="ts">
import type { ClassValue } from 'vue'
import {
  nextTick,
  onBeforeUnmount,
  ref,
  useId,
} from 'vue'
import { trackMenuAnchor } from '../menu-anchor'
import { revealClippedFocus } from '../navigation-focus'

// A trigger and a small action menu in the top layer, so it is never clipped by a scroller or a
// rounded mosaic and still opens above modal dialogs. Arrow keys, Home/End, Escape and Tab follow
// the menu button pattern; focus returns to the trigger.
const props = withDefaults(defineProps<{
  label: string
  menuLabel?: string
  title?: string
  disabled?: boolean
  triggerClass?: ClassValue
  responsiveNav?: string
  placement?: 'below' | 'above'
  /** Which trigger edge the menu lines up with. */
  align?: 'start' | 'end'
  width?: number
  /** Ids of content (such as the header slot) that screen readers announce with the menu. */
  describedby?: string
  /** Keep a menu at screen scale when its trigger lives in a zoomed graph. */
  teleport?: boolean
  /** Where to return focus when the trigger has scrolled out of view. */
  clippedTriggerFocus?: () => HTMLElement | null | undefined
}>(), { placement: 'below', align: 'end', width: 224 })
const emit = defineEmits<{ open: [], close: [] }>()
const trigger = ref<HTMLButtonElement>()
const menu = ref<HTMLElement>()
const open = ref(false)
const position = ref<Record<string, string>>({})
const id = useId()
let stopTracking: (() => void) | undefined
let contents: MutationObserver | undefined

function place(rect: DOMRect) {
  // The natural height, not the height a previous placement capped.
  const box = menu.value
  const height = box ? box.scrollHeight + box.offsetHeight - box.clientHeight : 0
  const left = Math.max(8, Math.min(props.align === 'start' ? rect.left : rect.right - props.width, innerWidth - props.width - 8))
  const below = rect.bottom + 6
  const roomBelow = innerHeight - 8 - below
  const roomAbove = rect.top - 6 - 8
  // When neither side fits, the roomier one scrolls the menu instead of cutting off its last items.
  const fitsBelow = height <= roomBelow
  const fitsAbove = height <= roomAbove
  const useAbove = props.placement === 'above'
    ? fitsAbove || (!fitsBelow && roomAbove > roomBelow)
    : !fitsBelow && (fitsAbove || roomAbove > roomBelow)
  const top = useAbove ? Math.max(8, rect.top - 6 - height) : below
  position.value = {
    left: `${left}px`,
    top: `${top}px`,
    maxHeight: `${useAbove ? rect.top - 6 - top : roomBelow}px`,
  }
}

function items() {
  return Array.from(menu.value?.querySelectorAll<HTMLElement>('[role^="menuitem"]:not(:disabled):not([aria-disabled="true"])') ?? [])
}

function dismiss() {
  const restore = !!menu.value?.contains(document.activeElement) && !!trigger.value?.getClientRects().length
  hide(restore)
}

function dismissForPalette(event: FocusEvent) {
  if (event.target instanceof Element && event.target.closest('[data-command-palette]'))
    hide(false)
}

async function show(focus: 'first' | 'last' = 'first') {
  if (open.value || props.disabled)
    return
  open.value = true
  emit('open')
  await nextTick()
  const anchor = trigger.value
  if (!open.value || !anchor)
    return

  menu.value?.showPopover?.()
  const bounds = anchor.getBoundingClientRect()
  place(bounds)
  // Focus once the height limit applies, so a scrolling menu shows the item it focuses.
  await nextTick()
  if (!open.value)
    return
  const list = items()
  // A menu of choices opens on the current one.
  const checked = list.find(item => item.getAttribute('aria-checked') === 'true')
  const item = checked ?? (focus === 'first' ? list[0] : list.at(-1))
  item?.focus({ preventScroll: true })
  item?.scrollIntoView({ block: 'nearest' })
  // An item that is removed or disabled while focused would drop focus to the page, where the
  // menu's keys no longer reach it: focus moves to the next enabled item (the first one when the
  // focused item was removed) instead. Focus the app moved elsewhere on purpose stays there.
  contents = new MutationObserver(() => {
    const active = document.activeElement as HTMLElement | null
    const lost = !active || active === document.body
    const disabledHere = !!active && !!menu.value?.contains(active) && active.matches(':disabled, [aria-disabled="true"]')
    if (!open.value || (!lost && !disabledHere))
      return
    const all = Array.from(menu.value?.querySelectorAll<HTMLElement>('[role^="menuitem"]') ?? [])
    const at = active ? all.indexOf(active) : -1
    const enabled = items()
    const next = at < 0 ? enabled[0] : [...all.slice(at + 1), ...all.slice(0, at)].find(item => enabled.includes(item))
    ;(next ?? trigger.value)?.focus({ preventScroll: true })
  })
  if (menu.value) {
    contents.observe(menu.value, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['disabled', 'aria-disabled'],
    })
  }

  document.addEventListener('pointerdown', outside, true)
  document.addEventListener('focusin', dismissForPalette)
  window.addEventListener('resize', dismiss)
  stopTracking = trackMenuAnchor(anchor, bounds, place, dismissClipped)
}

function hide(restore = true) {
  if (!open.value)
    return
  open.value = false
  contents?.disconnect()
  contents = undefined
  document.removeEventListener('pointerdown', outside, true)
  document.removeEventListener('focusin', dismissForPalette)
  window.removeEventListener('resize', dismiss)
  stopTracking?.()
  stopTracking = undefined
  if (menu.value?.matches(':popover-open'))
    menu.value.hidePopover()
  if (restore)
    trigger.value?.focus({ preventScroll: true })
  emit('close')
}

function dismissClipped() {
  const hadFocus = menu.value?.contains(document.activeElement)
  const fallback = hadFocus ? props.clippedTriggerFocus?.() : undefined
  hide(Boolean(hadFocus && !fallback && trigger.value?.isConnected && trigger.value.getClientRects().length))
  if (fallback?.getClientRects().length) {
    fallback.focus({ preventScroll: true })
    revealClippedFocus(fallback)
  }
}

function outside(event: Event) {
  const target = event.target as Node
  if (!menu.value?.contains(target) && !trigger.value?.contains(target))
    hide(false)
}

function toggle() {
  if (open.value)
    hide()
  else
    void show()
}

function triggerKeydown(event: KeyboardEvent) {
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault()
    void show(event.key === 'ArrowDown' ? 'first' : 'last')
  }
}

function menuKeydown(event: KeyboardEvent) {
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k')
    return

  // Keep arrows and Escape from reaching a surrounding viewer or dialog.
  event.stopPropagation()
  if (event.key === 'Escape') {
    event.preventDefault()
    hide()
  }
  else if (event.key === 'Tab') {
    hide(false)
  }
  else if (['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) {
    event.preventDefault()
    const list = items()
    const current = list.indexOf(document.activeElement as HTMLElement)
    // With no item focused (after a click on the menu's own content), arrows start from either end.
    const step = event.key === 'ArrowDown' ? 1 : -1
    const next = event.key === 'Home'
      ? 0
      : event.key === 'End' || (current < 0 && step < 0)
        ? list.length - 1
        : (current + step + list.length) % list.length
    list[next]?.focus()
  }
}

/** Closes the menu, then runs the chosen action (focus goes back to the trigger first). */
function select(action: () => void, restore = true) {
  hide(restore)
  action()
}

onBeforeUnmount(() => hide(false))
defineExpose({ show, hide, trigger })
</script>

<template>
  <button
    :id="`${id}-trigger`"
    ref="trigger"
    type="button"
    :class="triggerClass"
    :aria-label="label"
    :title="title ?? label"
    aria-haspopup="menu"
    :aria-expanded="open"
    :aria-controls="open ? id : undefined"
    :data-responsive-nav="responsiveNav"
    :disabled="disabled"
    @click.stop="toggle"
    @keydown="triggerKeydown"
  >
    <slot name="trigger" :open="open" />
  </button>
  <Teleport to="body" :disabled="!teleport">
    <!-- Its button can float in a layer that lets presses through: the menu takes its own. -->
    <!-- A header (what the menu is about) sits beside the menu, which may own only its items. -->
    <div
      ref="menu"
      popover="manual"
      :data-menu-trigger="`${id}-trigger`"
      tabindex="-1"
      :style="{ width: `${width}px`, ...position }"
      class="pointer-events-auto fixed inset-auto m-0 overflow-y-auto overscroll-contain rounded-xl border border-line bg-raised p-1.5 text-ink shadow-[0_9px_25px_#0003] outline-none"
      @keydown="menuKeydown"
      @click.stop
    >
      <template v-if="open">
        <slot name="header" />
        <div
          :id="id"
          role="menu"
          class="[&_[role^=menuitem]:focus-visible]:inset-focus-ring"
          :aria-label="menuLabel ?? label"
          :aria-describedby="describedby"
        >
          <slot :select="select" :close="hide" />
        </div>
      </template>
    </div>
  </Teleport>
</template>

<style>
.menu-item {
  display: flex;
  width: 100%;
  min-height: 38px;
  align-items: center;
  gap: 10px;
  border-radius: 8px;
  padding: 7px 10px;
  text-align: left;
  font-size: 13px;
  color: var(--color-ink);
  text-decoration: none;
}
.menu-item:hover:not(:disabled),
.menu-item:focus {
  background: var(--color-hover);
}
.menu-item.text-danger { color: var(--color-danger); }
.menu-item:disabled { opacity: .5; cursor: default; }
@media (pointer: coarse) {
  .menu-item { min-height: 44px; }
}
</style>
