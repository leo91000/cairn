<script setup lang="ts">
import { computed, ref } from 'vue'
import { notify } from '../api'
import { formatInstallationCommand, INSTALLATION_INSTRUCTIONS, INSTALLATION_SUMMARY } from '../beacon-session'
import { Check, Copy } from '../icons'
import Icon from './Icon.vue'
import UiAlert from './UiAlert.vue'
import UiHelp from './UiHelp.vue'

/** The command that adds an installation. An empty code is still being generated. */
const props = defineProps<{ code: string }>()
const commandField = ref<HTMLTextAreaElement>()
const command = computed(() => props.code ? formatInstallationCommand(props.code) : '')
const copied = ref('')
const refused = ref('')
defineExpose({ commandField })

async function copy() {
  refused.value = ''
  try {
    await navigator.clipboard.writeText(command.value)
    copied.value = command.value
    notify('Copied to clipboard')
  }
  catch {
    refused.value = command.value
    // The whole command is ready to be copied by hand.
    commandField.value?.focus()
    commandField.value?.select()
  }
}
</script>

<template>
  <div class="settings-card grid min-w-0 grid-cols-1 gap-3">
    <!-- A terminal stays dark in both appearances. -->
    <div class="terminal relative rounded-[20px] border border-line bg-[#16151d] p-4 pr-26 phone:pr-4 text-[#f3f2f7]">
      <label class="contents"><span class="sr-only">Installation command</span><textarea
        ref="commandField"
        :value="command"
        placeholder="Generating installation command…"
        readonly
        autocomplete="off"
        rows="5"
        spellcheck="false"
        class="block w-full resize-y font-mono text-[13px]! leading-relaxed"
      /></label>
      <button
        v-if="code"
        type="button"
        class="absolute top-3 right-3 phone:static phone:mt-3 inline-flex min-h-9 items-center gap-1.5 rounded-full bg-white/12 px-3 text-xs font-semibold hover:bg-white/20 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[#8db8e8] phone:min-h-11"
        :aria-label="copied === command ? 'Installation command copied' : 'Copy the installation command'"
        @click="copy"
      >
        <Icon :name="copied === command ? Check : Copy" :size="14" />{{ copied === command ? 'Copied' : 'Copy' }}
      </button>
    </div>
    <UiAlert v-if="refused && refused === command" class="my-0!">
      Clipboard unavailable. The command is selected: copy it yourself.
    </UiAlert>
    <template v-if="code">
      <label>Installation claim code<input
        :value="code"
        readonly
        autocomplete="off"
        class="font-mono"
      ></label>
      <div class="flex min-w-0 items-center gap-1 text-[13px] leading-relaxed text-muted">
        <p>{{ INSTALLATION_SUMMARY }}</p>
        <UiHelp about="running this command" :text="INSTALLATION_INSTRUCTIONS" />
      </div>
      <div v-if="$slots.default" class="flex flex-wrap gap-2">
        <slot />
      </div>
    </template>
  </div>
</template>
