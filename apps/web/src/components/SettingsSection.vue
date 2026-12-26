<script setup lang="ts">
import { ref, useId } from 'vue'
import { useSectionFocus } from '../navigation-focus'
import UiHelp from './UiHelp.vue'

// One subject of the settings: its title and its action over a card that holds it.
withDefaults(defineProps<{
  title: string
  /** What must be known before acting. The rest goes to `help`. */
  description?: string
  /** The longer explanation, behind an "i" beside the title. */
  help?: string
  /** Its place in the address, for the list of sections. A section that a confirmation can replace leaves it to what holds both. */
  anchor?: string
  /** Names the region when its title does not. */
  label?: string
  level?: 'h1' | 'h2' | 'h3'
  danger?: boolean
  /** Its content brings its own surfaces. */
  bare?: boolean
}>(), { level: 'h2' })
const id = useId()
const root = ref<HTMLElement>()
const heading = ref<HTMLElement>()
useSectionFocus(root, () => heading.value)
defineExpose({ heading })
</script>

<template>
  <section
    :id="anchor"
    ref="root"
    class="settings-section @container min-w-0 scroll-mt-7"
    :aria-label="label"
    :aria-labelledby="label ? undefined : id"
  >
    <header class="mb-3 flex min-w-0 flex-wrap items-end justify-between gap-x-4 gap-y-2.5">
      <div class="min-w-0 flex-1 basis-56">
        <div class="flex min-w-0 items-center gap-1">
          <component
            :is="level"
            :id="id"
            ref="heading"
            class="text-[17px]! leading-snug! font-bold! tracking-tight! wrap-anywhere outline-none focus-visible:underline focus-visible:decoration-2 focus-visible:underline-offset-4"
            :class="{ 'text-danger': danger }"
            tabindex="-1"
            data-section-title
          >
            {{ title }}
          </component>
          <UiHelp v-if="help || $slots.help" :about="title">
            <slot name="help">
              {{ help }}
            </slot>
          </UiHelp>
        </div>
        <p v-if="description || $slots.description" class="mt-1 text-[13px] leading-relaxed wrap-anywhere text-muted">
          <slot name="description">
            {{ description }}
          </slot>
        </p>
      </div>
      <slot name="action" />
    </header>
    <slot v-if="bare" />
    <div v-else class="settings-card min-w-0 rounded-[20px] border bg-surface px-5 phone:px-4" :class="danger ? 'border-danger/30' : 'border-line'">
      <slot />
    </div>
  </section>
</template>
