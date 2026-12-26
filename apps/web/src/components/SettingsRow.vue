<script setup lang="ts">
import type { IconName } from '../icons'
import { useSectionRowFocus } from '../navigation-focus'
import Icon from './Icon.vue'
import UiHelp from './UiHelp.vue'

// One line of a settings card: what it is, what it is set to, and what can be done about it.
withDefaults(defineProps<{
  label?: string
  detail?: string
  /** The longer explanation, behind an "i" beside the label. */
  help?: string
  icon?: IconName
  tag?: 'div' | 'li'
}>(), { tag: 'div' })
useSectionRowFocus()
</script>

<template>
  <component :is="tag" class="flex min-h-16 min-w-0 flex-wrap items-center gap-x-3.5 gap-y-2.5 border-t border-line py-3 first:border-t-0">
    <slot name="mark">
      <span v-if="icon" class="grid size-9.5 shrink-0 place-items-center rounded-xl bg-variant text-ink" aria-hidden="true"><Icon :name="icon" :size="18" /></span>
    </slot>
    <div class="min-w-0 flex-1 basis-32">
      <div class="flex min-w-0 items-center gap-1">
        <slot name="label">
          <p class="text-sm font-semibold wrap-anywhere text-ink">
            {{ label }}
          </p>
        </slot>
        <UiHelp v-if="help || $slots.help" :about="label ?? ''">
          <slot name="help">
            {{ help }}
          </slot>
        </UiHelp>
      </div>
      <slot name="detail">
        <p v-if="detail" class="mt-0.5 text-[13px] leading-relaxed wrap-anywhere text-muted">
          {{ detail }}
        </p>
      </slot>
    </div>
    <slot />
  </component>
</template>
