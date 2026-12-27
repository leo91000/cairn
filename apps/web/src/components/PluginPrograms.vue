<script setup lang="ts">
import type { ProgramState } from '../plugins'
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { listPluginPrograms } from '../../../../packages/contracts/generated/listPluginPrograms'
import { preparePluginProgram } from '../../../../packages/contracts/generated/preparePluginProgram'
import { api } from '../api'
import { useBusyFocus } from '../navigation-focus'
import { pluginRequest } from '../plugin-operations'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ plugin: string }>()
const programs = ref<ProgramState[]>([])
const busy = ref(false)
const error = ref('')
const refreshError = ref('')
let timer: ReturnType<typeof setTimeout> | undefined
let stopped = false
const heading = ref<HTMLElement>()
useBusyFocus(() => busy.value, () => heading.value)
let requested = 0

async function load(failure = refreshError) {
  const request = ++requested
  try {
    const result = await listPluginPrograms(api, { pluginId: props.plugin })
    if (!stopped && request === requested) {
      programs.value = result.programs
      refreshError.value = ''
    }
  }
  catch (e) {
    if (!stopped && request === requested)
      failure.value = (e as Error).message
  }
}

async function refresh() {
  if (!busy.value)
    await load()

  if (!stopped)
    timer = setTimeout(refresh, 5000)
}

onMounted(refresh)
onBeforeUnmount(() => {
  stopped = true
  clearTimeout(timer)
})

async function act(program: ProgramState, action: 'check' | 'install' | 'rollback') {
  busy.value = true
  error.value = ''
  try {
    await preparePluginProgram(pluginRequest, action === 'install'
      ? {
          kind: action,
          pluginId: props.plugin,
          program: program.name,
          digest: program.digest!,
        }
      : { kind: action, pluginId: props.plugin, program: program.name })
    await load(error)
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <section class="grid gap-3 rounded-[20px] border border-line bg-surface p-4" aria-label="Installed programs">
    <h2 ref="heading" tabindex="-1" class="text-sm! font-semibold outline-none">
      Installed programs
    </h2>
    <p v-if="busy" role="status" class="text-xs text-muted">
      Preparing program…
    </p>
    <UiAlert v-if="error || refreshError">
      {{ error || refreshError }}
    </UiAlert>
    <div v-for="program in programs" :key="program.name" class="grid min-w-0 gap-2 text-xs">
      <p><b>{{ program.name }}</b> · {{ program.installed ? `Version ${program.installed.release.version}` : 'Not installed · prepared on first use' }}</p>
      <p v-if="program.candidate" class="break-all text-muted">
        Available: {{ program.candidate.version }} · {{ program.candidate.url }}
      </p>
      <p v-if="program.candidate" class="text-muted">
        {{ program.candidate.sha256 ? 'The publisher’s checksum will be verified.' : 'This release uses HTTPS provenance; its checksum will be recorded when downloaded.' }}
      </p>
      <div class="flex flex-wrap gap-2">
        <UiButton
          size="small"
          variant="default"
          :disabled="busy"
          @click="act(program, 'check')"
        >
          Check {{ program.name }} for updates
        </UiButton>
        <UiButton
          v-if="program.candidate"
          size="small"
          :disabled="busy"
          @click="act(program, 'install')"
        >
          Install {{ program.name }} {{ program.candidate.version }}
        </UiButton>
        <UiButton
          v-if="program.previous"
          size="small"
          variant="default"
          :disabled="busy"
          @click="act(program, 'rollback')"
        >
          Restore {{ program.name }} {{ program.previous.release.version }}
        </UiButton>
      </div>
    </div>
  </section>
</template>
