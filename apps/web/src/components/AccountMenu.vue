<script setup lang="ts">
import {
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  useId,
  watch,
} from 'vue'
import { Keyboard, LogOut, Settings } from '../icons'
import Icon from './Icon.vue'

// `labelled` shows the email beside the avatar and opens the menu above it, at the foot of the
// workspace sidebar; `shortcuts` adds the keyboard shortcuts there, since the sidebar has no button for them.
const props = withDefaults(defineProps<{
  email: string
  disabled?: boolean
  labelled?: boolean
  shortcuts?: boolean
  responsiveNav?: boolean
}>(), { labelled: false, shortcuts: false })
const emit = defineEmits<{ settings: [keyboard: boolean], signOut: [], shortcuts: [] }>()
const id = useId()
const root = ref<HTMLElement>()
const trigger = ref<HTMLButtonElement>()
const menu = ref<HTMLElement>()
const open = ref(false)
const position = ref({ left: '0px', top: '0px' })

function place() {
  if (!open.value || !trigger.value)
    return
  const anchor = trigger.value.getBoundingClientRect()
  if (anchor.width === 0 && anchor.height === 0) {
    close(false)
    return
  }

  if (props.labelled) {
    const height = menu.value?.offsetHeight ?? 0
    position.value = {
      left: `${Math.max(12, Math.min(anchor.left, innerWidth - 244))}px`,
      top: `${Math.max(12, anchor.top - height - 6)}px`,
    }
    return
  }

  position.value = {
    left: `${Math.max(12, Math.min(anchor.right - 232, innerWidth - 244))}px`,
    top: `${anchor.bottom + 6}px`,
  }
}

function close(restoreFocus = true) {
  menu.value?.hidePopover()
  open.value = false
  if (restoreFocus)
    trigger.value?.focus({ preventScroll: true })
}

function settings(event: MouseEvent) {
  close()
  emit('settings', event.detail === 0)
}

async function show(last = false) {
  if (props.disabled)
    return
  open.value = true
  await nextTick()
  menu.value?.showPopover()
  place()
  const items = menu.value?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')
  items?.[last ? items.length - 1 : 0]?.focus({ preventScroll: true })
}

function navigate(event: KeyboardEvent) {
  if (!event.metaKey && !event.ctrlKey && !event.altKey)
    event.stopPropagation()
  if (event.key === 'Escape') {
    event.preventDefault()
    event.stopPropagation()
    close()
  }
  else if (event.key === 'Tab') {
    close(false)
  }
  else if (['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) {
    event.preventDefault()
    const items = Array.from(menu.value?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]') || [])
    const current = items.indexOf(document.activeElement as HTMLButtonElement)
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1 : (current + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length
    items[next]?.focus()
  }
}

// Focus follows the outside click; only Escape and menu actions return it to the trigger.
function outside(event: Event) {
  if (open.value && event.target instanceof Node && !root.value?.contains(event.target))
    close(false)
}

watch(() => props.disabled, (disabled) => {
  if (disabled && open.value)
    close(false)
})
onMounted(() => {
  document.addEventListener('pointerdown', outside, true)
  document.addEventListener('focusin', outside)
  window.addEventListener('resize', place)
})
onBeforeUnmount(() => {
  menu.value?.hidePopover()
  document.removeEventListener('pointerdown', outside, true)
  document.removeEventListener('focusin', outside)
  window.removeEventListener('resize', place)
})
</script>

<template>
  <div ref="root" :class="labelled ? 'min-w-0 flex-1' : 'shrink-0'">
    <button
      :id="`${id}-trigger`"
      ref="trigger"
      type="button"
      :aria-label="labelled && email ? `Account: ${email}` : 'Account'"
      :title="email"
      aria-haspopup="menu"
      :aria-expanded="open"
      :aria-controls="`${id}-menu`"
      :disabled="disabled"
      data-account-menu-trigger
      :data-responsive-nav="responsiveNav ? 'account-menu' : undefined"
      class="focus-visible:outline-2 focus-visible:outline-offset-3 focus-visible:outline-accent disabled:opacity-50"
      :class="labelled ? 'flex w-full min-w-0 items-center gap-2.5 rounded-lg p-1 text-left hover:bg-hover' : 'grid size-11 place-items-center rounded-full border border-line bg-soft text-sm font-semibold text-accent hover:bg-hover'"
      @click="open ? close() : show()"
      @keydown.down.prevent="show()"
      @keydown.up.prevent="show(true)"
    >
      <template v-if="labelled">
        <span class="grid size-8 shrink-0 place-items-center rounded-full border border-line bg-soft text-xs font-semibold text-accent">{{ email.slice(0, 1).toUpperCase() }}</span>
        <span class="min-w-0 truncate text-[12.5px] font-medium text-ink">{{ email }}</span>
      </template>
      <template v-else>
        {{ email.slice(0, 1).toUpperCase() }}
      </template>
    </button>
    <div
      :id="`${id}-menu`"
      ref="menu"
      popover="manual"
      role="menu"
      aria-label="Account"
      :data-menu-trigger="`${id}-trigger`"
      :style="position"
      class="fixed inset-auto m-0 w-58 rounded-xl border border-line bg-raised p-1.5 text-ink shadow-lift"
      @keydown="navigate"
    >
      <button
        type="button"
        role="menuitem"
        tabindex="-1"
        class="flex min-h-11 w-full items-center gap-3 rounded-lg px-3 text-sm hover:bg-hover focus-visible:bg-soft focus-visible:inset-focus-ring"
        @click="settings"
      >
        <Icon :name="Settings" :size="17" />Account settings
      </button>
      <button
        v-if="shortcuts"
        type="button"
        role="menuitem"
        tabindex="-1"
        class="flex min-h-11 w-full items-center gap-3 rounded-lg px-3 text-sm hover:bg-hover focus-visible:bg-soft focus-visible:inset-focus-ring"
        @click="close(); emit('shortcuts')"
      >
        <Icon :name="Keyboard" :size="17" />Keyboard shortcuts
      </button>
      <div role="separator" class="my-1.5 border-t border-line" />
      <button
        type="button"
        role="menuitem"
        tabindex="-1"
        class="flex min-h-11 w-full items-center gap-3 rounded-lg px-3 text-sm text-danger hover:bg-danger-surface focus-visible:bg-danger-surface focus-visible:inset-focus-ring"
        @click="close(); emit('signOut')"
      >
        <Icon :name="LogOut" :size="17" />Sign out
      </button>
    </div>
  </div>
</template>
