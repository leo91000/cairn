<script setup lang="ts">
import {
  onMounted,
  onUnmounted,
  ref,
  watch,
} from 'vue'
import { analytics } from '../analytics'
import { deliverableFrameUrl, feedDeliverableFrame, usercontentOrigin } from '../deliverable-frame'
import { inertPage } from '../inert-page'

const props = defineProps<{ page?: { url: string, label: string } }>()
const frame = ref<HTMLIFrameElement>()
const source = ref('')
const preview = ref('')
const running = ref('')
const failed = ref(false)
const controller = new AbortController()

onMounted(async () => {
  if (!props.page || typeof props.page !== 'object')
    return
  try {
    const response = await fetch(props.page.url, { signal: controller.signal })
    if (!response.ok)
      throw new Error()
    source.value = await response.text()
    preview.value = inertPage(source.value)
  }
  catch {
    failed.value = true
  }
})
onUnmounted(() => controller.abort())

watch(frame, (element, _, cleanup) => {
  if (element && running.value) {
    analytics.track('artifact_opened', { kind: 'code', surface: 'inline' })
    cleanup(feedDeliverableFrame(element, source.value, {
      onUnavailable() {
        running.value = ''
        failed.value = true
      },
    }))
  }
})
</script>

<template>
  <span v-if="page" class="controls">
    <slot />
    <small v-if="failed">Preview unavailable</small>
    <button v-else-if="usercontentOrigin && preview" type="button" @click="running = running ? '' : deliverableFrameUrl(usercontentOrigin)">
      {{ running ? 'Stop' : 'Run HTML' }}
    </button>
  </span>
  <iframe
    v-if="running"
    ref="frame"
    :src="running"
    sandbox="allow-scripts allow-forms"
    referrerpolicy="no-referrer"
    :title="page?.label"
  />
  <iframe
    v-else-if="preview"
    loading="lazy"
    :srcdoc="preview"
    sandbox=""
    referrerpolicy="no-referrer"
    :title="page?.label"
  />
</template>

<style>
:host { display: block; min-width: 0; }
.controls { display: flex; align-items: center; justify-content: space-between; gap: .5rem; font-size: .875rem; overflow-wrap: anywhere; }
button { font: inherit; color: var(--color-accent); background: transparent; padding: .5rem 0; border: 0; cursor: pointer; white-space: nowrap; }
iframe { display: block; border: 0; background: white; width: 100%; height: min(60vh, 26rem); }
</style>
