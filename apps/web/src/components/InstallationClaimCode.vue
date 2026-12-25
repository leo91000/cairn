<script setup lang="ts">
import { computed, ref } from 'vue'
import { formatInstallationCommand, INSTALLATION_INSTRUCTIONS } from '../beacon-session'

/** The command that adds an installation. An empty code is still being generated. */
const props = defineProps<{ code: string }>()
const commandField = ref<HTMLTextAreaElement>()
const command = computed(() => props.code ? formatInstallationCommand(props.code) : '')
defineExpose({ commandField })
</script>

<template>
  <div class="grid gap-3">
    <label>Installation command<textarea
      ref="commandField"
      :value="command"
      placeholder="Generating installation command…"
      readonly
      autocomplete="off"
      rows="4"
      spellcheck="false"
      class="w-full font-mono text-xs"
    /></label>
    <template v-if="code">
      <label>Installation claim code<input :value="code" readonly autocomplete="off"></label>
      <p class="text-xs text-muted">
        {{ INSTALLATION_INSTRUCTIONS }}
      </p>
      <slot />
    </template>
  </div>
</template>
