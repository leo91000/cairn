<script setup lang="ts">
import { ref, watch } from 'vue'
import { focusIsUnclaimed } from '../navigation-focus'

// A native checkbox drawn as a switch. The label names what it turns on, including the
// resource (e.g. "Can run its conversations on gpu-box"); the wrapper keeps a 44px target.
// The slot shows a word beside the switch, which toggles it too.
const props = defineProps<{
  label: string
  /** Lets a `<label for>` elsewhere in the row toggle it too. */
  inputId?: string
  disabled?: boolean
  // Elevated rights such as exclusive reservations show in the power colour.
  power?: boolean
}>()
const model = defineModel<boolean>({ required: true })
const input = ref<HTMLInputElement>()
let focused = false
// Read before the page updates: disabling the switch while its change is sent drops the focus.
watch(() => props.disabled, (disabled) => {
  if (disabled)
    focused = document.activeElement === input.value
})
watch(() => props.disabled, (disabled) => {
  if (disabled || !input.value)
    return

  // The checkbox moves at once, before the change is accepted: a refused one brings it back.
  input.value.checked = model.value
  if (focused && focusIsUnclaimed(document))
    input.value.focus({ preventScroll: true })
}, { flush: 'post' })
</script>

<template>
  <label class="inline-flex shrink-0 cursor-pointer flex-row items-center gap-1" :class="disabled ? 'cursor-not-allowed' : ''">
    <span class="inline-grid min-h-8 min-w-11 shrink-0 place-items-center phone:min-h-11">
      <input
        :id="inputId"
        ref="input"
        v-model="model"
        type="checkbox"
        role="switch"
        class="ui-switch"
        :class="{ power }"
        :aria-label="label"
        :disabled="disabled"
      >
    </span>
    <span v-if="$slots.default" aria-hidden="true"><slot /></span>
  </label>
</template>

<style scoped>
.ui-switch {
  appearance: none;
  position: relative;
  width: 38px;
  height: 22px;
  padding: 0;
  border: 0;
  border-radius: 999px;
  background: var(--color-control);
  transition: background-color 0.18s;
  cursor: inherit;
}
.ui-switch::after {
  content: '';
  position: absolute;
  top: 3px;
  left: 3px;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: #fff;
  box-shadow: 0 1px 2px #0003;
  transition: transform 0.2s var(--ease-signal);
}
.ui-switch:checked { background: var(--color-success); }
.ui-switch.power:checked { background: var(--color-power); }
.ui-switch:checked::after { transform: translateX(16px); }
.ui-switch:focus-visible { outline: 2px solid var(--color-accent); outline-offset: 3px; box-shadow: none; }
.ui-switch:disabled { opacity: 0.45; }
@media (prefers-reduced-motion: reduce) {
  .ui-switch, .ui-switch::after { transition: none; }
}
</style>
