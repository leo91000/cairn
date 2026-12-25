<script lang="ts">
/** The dialogs on screen, the topmost last. */
</script>

<script setup lang="ts">
import type { DialogReturnFocus } from '../navigation-focus'
import { twMerge } from 'tailwind-merge'
import {
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  useId,
  watch,
} from 'vue'
import { state } from '../api'
import { useDrawerViewport } from '../conversation-drawers'
import { X } from '../icons'
import { restoreDialogOpener } from '../navigation-focus'
import { iconButton } from '../ui'
import Icon from './Icon.vue'

// `drawer` opens a panel along the right edge, and a bottom sheet on phones like `sheet`.
// `headless` names the dialog without a title bar; the content draws its own heading.
// `workbench` fills most of the viewport for editors with their own layout, and all of it on phones.
const props = withDefaults(defineProps<{
  title: string
  wide?: boolean
  workbench?: boolean
  sheet?: boolean
  drawer?: boolean
  lateral?: boolean
  floating?: boolean
  mobileFullscreen?: boolean
  headless?: boolean
  initialFocus?: () => HTMLElement | null | undefined
  returnFocus?: DialogReturnFocus
  open?: boolean
}>(), { open: true })

const emit = defineEmits<{ close: [] }>()

const opened: HTMLDialogElement[] = []

const dialog = ref<HTMLDialogElement>()
const titleId = useId()
let previous = document.activeElement as HTMLElement | null

function forget(element: HTMLDialogElement) {
  const index = opened.indexOf(element)
  if (index >= 0)
    opened.splice(index, 1)
}

function show() {
  // Give the native dialog its focus target before opening it.
  const target = props.initialFocus?.()
  const setAutofocus = target && !target.hasAttribute('autofocus')
  if (setAutofocus)
    target.setAttribute('autofocus', '')
  if (!dialog.value)
    return
  dialog.value.showModal()
  opened.push(dialog.value)
  if (setAutofocus)
    target.removeAttribute('autofocus')
}

function close() {
  if (dialog.value)
    forget(dialog.value)
  if (!dialog.value?.open)
    return
  const target = typeof props.returnFocus === 'function' ? props.returnFocus() : props.returnFocus
  // The browser gives focus back to the opener by itself: hold it when the focus goes elsewhere.
  const held = target === false && previous && !previous.inert ? previous : undefined
  if (held)
    held.inert = true
  dialog.value.close()
  if (held)
    held.inert = false
  restoreDialogOpener(previous, () => target)
}

// Asked to close twice in a row, the browser closes the dialog even when its page keeps it open,
// as during an action: it comes back, with what the action has to say.
let left: Element | null = null

function stay() {
  if (!props.open || !dialog.value || dialog.value.open)
    return
  // What it asked meanwhile, such as to discard changes, stays above it.
  const above = opened.slice(opened.indexOf(dialog.value) + 1)
  forget(dialog.value)
  show()
  if (left instanceof HTMLElement && dialog.value.contains(left))
    left.focus()
  for (const element of above) {
    element.close()
    element.showModal()
    forget(element)
    opened.push(element)
  }
}

function cancel() {
  left = document.activeElement
  emit('close')
}

onMounted(async () => {
  await nextTick()
  if (props.open && !dialog.value?.open)
    show()
})
watch(() => props.open, (open) => {
  if (!open) {
    close()
  }
  else if (!dialog.value?.open) {
    previous = document.activeElement as HTMLElement | null
    show()
  }
}, { flush: 'post' })
useDrawerViewport(dialog, () => !!(props.mobileFullscreen || props.lateral))

onBeforeUnmount(close)
</script>

<template>
  <Teleport to="body">
    <dialog
      ref="dialog"
      class="modal m-auto border border-line rounded-[15px] max-w-[min(560px,_calc(100vw_-_28px))] w-full max-h-[calc(100dvh_-_32px_-_env(safe-area-inset-top)_-_env(safe-area-inset-bottom))] bg-raised text-ink [box-shadow:0_25px_90px_light-dark(#12112335,_#00000035)] p-0"
      :aria-labelledby="headless ? undefined : titleId"
      :aria-label="headless ? title : undefined"
      :class="{ wide, drawer, lateral, floating, workbench, 'mobile-fullscreen': mobileFullscreen, 'mobile-sheet': sheet || drawer }"
      @cancel.self.prevent="cancel"
      @close="stay"
      @click="
        (e) => {
          if (e.target === dialog) emit('close');
        }
      "
    >
      <!-- Without a header, the page inside keeps its own controls at the top. -->
      <div :class="{ '[scroll-padding-top:4rem]': headless }" class="modal-inner max-h-[calc(100dvh_-_34px_-_env(safe-area-inset-top)_-_env(safe-area-inset-bottom))] overflow-auto overscroll-contain">
        <div class="sticky top-0 z-2 shrink-0 bg-raised">
          <header v-if="!headless" class="modal-head flex items-center justify-between border-b border-line px-6.5 py-5.5 phone:p-[19px]">
            <h2 :id="titleId" class="min-w-0">
              <slot name="heading">
                {{ title }}
              </slot>
            </h2>
            <button
              :class="twMerge(iconButton, 'icon-button')"
              aria-label="Close dialog"
              @click="emit('close')"
            >
              <Icon :name="X" :size="20" />
            </button>
          </header>
          <p
            v-if="state.toast || state.connectionLost"
            role="status"
            aria-live="polite"
            class="m-0 border-b border-line px-6.5 py-2 text-xs text-muted phone:px-5"
          >
            {{ state.toast || 'Connection lost · reconnecting…' }}
          </p>
        </div>
        <slot />
      </div>
    </dialog>
  </Teleport>
</template>

<style scoped>
.drawer {
  margin: 12px 12px 12px auto;
  height: calc(100dvh - 24px);
  max-height: none;
  max-width: min(440px, calc(100vw - 24px));
  border-radius: 22px;
}
.drawer .modal-inner {
  height: 100%;
  max-height: none;
  display: flex;
  flex-direction: column;
}
.workbench {
  max-width: min(1320px, calc(100vw - 40px));
  height: min(900px, calc(100dvh - 40px));
  max-height: none;
  border-radius: 18px;
}
.workbench .modal-inner {
  display: flex;
  flex-direction: column;
  height: 100%;
  max-height: none;
  overflow: hidden;
}
@media (prefers-reduced-motion: no-preference) {
  .workbench[open] { animation: workbench-in 0.18s ease-out; }
}
@keyframes workbench-in {
  from { opacity: 0; }
}
@media (prefers-reduced-motion: no-preference) {
  .drawer[open] { animation: drawer-in 0.3s var(--ease-signal); }
}
@keyframes drawer-in {
  from { transform: translateX(28px); opacity: 0; }
}
@media (max-width: 640px) {
  .drawer { height: auto; }
  .drawer .modal-inner { height: auto; }
  .drawer[open] { animation-name: sheet-in; }
  @keyframes sheet-in {
    from { transform: translateY(40px); opacity: 0; }
  }
  .mobile-sheet {
    inset: auto 0 0;
    margin: 0;
    width: 100%;
    max-width: none;
    max-height: calc(100dvh - env(safe-area-inset-top) - 16px);
    border-radius: 22px 22px 0 0;
  }
  /* A wide sheet still spans the phone; `.modal.wide` would cap it and pin it to the left. */
  .mobile-sheet.wide { max-width: none; }
  .mobile-sheet .modal-inner {
    max-height: calc(100dvh - env(safe-area-inset-top) - 18px);
    padding-bottom: env(safe-area-inset-bottom);
  }
  .mobile-sheet .modal-head { padding: 16px 20px 8px; border-bottom: 0; }
  .workbench {
    inset: 0;
    margin: 0;
    width: 100%;
    max-width: none;
    height: 100dvh;
    border: 0;
    border-radius: 0;
    padding: env(safe-area-inset-top) 0 env(safe-area-inset-bottom);
  }
  .mobile-sheet::backdrop { background: #0a091080; backdrop-filter: blur(3px); }
}
.drawer.floating {
  inset: env(safe-area-inset-top) 12px env(safe-area-inset-bottom) auto;
  margin: auto 0;
  width: min(340px, calc(100vw - 24px));
  height: fit-content;
  border-radius: 22px;
}
.drawer.floating .modal-inner {
  height: auto;
  max-height: calc(100dvh - 26px - env(safe-area-inset-top) - env(safe-area-inset-bottom));
}
@media (prefers-reduced-motion: no-preference) {
  .drawer.floating[open] { animation-name: drawer-in; }
}
@media (max-width: 640px), (pointer: coarse) and (max-width: 1024px) {
  .drawer.mobile-fullscreen {
    inset: var(--visible-top, 0px) 0 auto;
    margin: 0;
    width: 100%;
    max-width: none;
    height: var(--visible-height, 100dvh);
    max-height: none;
    border: 0;
    border-radius: 0;
    padding: env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left);
  }
  .drawer.mobile-fullscreen .modal-inner {
    height: 100%;
    max-height: none;
    padding: 0;
    /* Even a keyboard taller than the remaining space must leave actions reachable. */
    overflow-y: auto;
  }
}

.drawer.lateral {
  inset: var(--visible-top, 0px) 0 auto auto;
  margin: 0;
  padding: env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) 0;
  width: min(410px, 87vw);
  max-width: none;
  height: var(--visible-height, 100dvh);
  max-height: none;
  border: none;
  border-radius: 28px 0 0 28px;
}
.drawer.lateral .modal-inner { height: 100%; max-height: none; padding: 0; }
.drawer.lateral::backdrop { background: #07091485; backdrop-filter: none; }
@media (prefers-reduced-motion: no-preference) {
  .drawer.lateral[open] { animation-name: tools-in; }
  @keyframes tools-in { from { transform: translateX(100%); } }
}
</style>
