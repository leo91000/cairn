<script setup lang="ts">
import type { IconName } from '../icons'
import Icon from './Icon.vue'

// One line of a side panel: a marked icon, a label with an optional second line, and where it
// leads. It is a button unless `href` makes it a link, or `plain` a line that only informs.
withDefaults(defineProps<{
  icon: IconName
  label: string
  hint?: string
  href?: string
  plain?: boolean
  danger?: boolean
  /** The colors of the icon's tile, when it says a kind. */
  mark?: string
  trailing?: IconName
  disabled?: boolean
}>(), { mark: 'bg-variant text-ink' })
</script>

<template>
  <component
    :is="href ? 'a' : plain ? 'div' : 'button'"
    :type="href || plain ? undefined : 'button'"
    :href="href"
    :target="href ? '_blank' : undefined"
    :rel="href ? 'noopener noreferrer' : undefined"
    :disabled="href || plain ? undefined : disabled"
    class="-mx-1.5 flex min-h-13 w-[calc(100%+12px)] items-center gap-3 rounded-xl px-1.5 py-1.5 text-left text-sm font-medium disabled:opacity-50"
    :class="[danger ? 'text-danger' : 'text-ink', { 'hover:bg-hover disabled:hover:bg-transparent': !plain }]"
  >
    <span class="grid size-8.5 shrink-0 place-items-center rounded-[10px]" :class="danger ? 'bg-danger-surface text-danger' : mark" aria-hidden="true">
      <Icon :name="icon" :size="16" />
    </span>
    <span class="min-w-0 flex-1">
      <slot>
        <span class="block wrap-anywhere">{{ label }}</span>
      </slot>
      <span v-if="hint" class="block text-xs font-normal wrap-anywhere text-muted">{{ hint }}</span>
    </span>
    <Icon
      v-if="trailing"
      :name="trailing"
      class="shrink-0 text-muted"
      :size="15"
    />
  </component>
</template>
