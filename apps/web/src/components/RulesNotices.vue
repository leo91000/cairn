<script setup lang="ts">
// What limits the list of rules: a catalog that did not load, or one agent or plugin chosen elsewhere.
defineProps<{
  catalogError: string
  catalogLoading: boolean
  agent?: string
  plugin?: string
}>()
const emit = defineEmits<{ retry: [], clear: [] }>()
</script>

<template>
  <div v-if="catalogError" class="mb-2 rounded-[14px] bg-danger-surface p-3 text-[13px]" role="alert">
    <p>The rule catalog could not be loaded. {{ catalogError }}</p>
    <button
      type="button"
      class="mt-1.5 font-semibold text-accent hover:underline phone:min-h-11"
      :disabled="catalogLoading"
      @click="emit('retry')"
    >
      Retry loading the catalog
    </button>
  </div>
  <div v-if="agent || plugin" class="mb-2 flex flex-wrap items-center gap-x-2 gap-y-1 rounded-[14px] bg-soft px-3 py-2 text-[13px]" role="status">
    <span v-if="agent" class="min-w-0 wrap-anywhere">Agent: {{ agent }}</span>
    <span v-if="plugin" class="min-w-0 wrap-anywhere">Plugin: {{ plugin }}</span>
    <button type="button" class="ml-auto font-semibold text-accent hover:underline phone:min-h-11" @click="emit('clear')">
      Show all rules
    </button>
  </div>
</template>
