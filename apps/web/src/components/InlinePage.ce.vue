<script setup lang="ts">
import {
  computed,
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
const ready = ref(false)
const playable = computed(() => Boolean(props.page && usercontentOrigin && preview.value && !failed.value))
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

function toggle() {
  ready.value = false
  running.value = running.value ? '' : deliverableFrameUrl(usercontentOrigin)
}

watch(frame, (element, _, cleanup) => {
  if (element && running.value) {
    analytics.track('artifact_opened', { kind: 'code', surface: 'inline' })
    cleanup(feedDeliverableFrame(element, source.value, {
      onReady() {
        ready.value = true
      },
      onUnavailable() {
        running.value = ''
        failed.value = true
      },
    }))
  }
})
</script>

<template>
  <span class="embed" :class="{ playable, ready, running: !!running }">
    <span class="controls">
      <span class="file">
        <slot />
        <svg
          v-if="playable"
          aria-hidden="true"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <path d="M4 10V4h6m4 0h6v6M4 14v6h6m4 0h6v-6" />
        </svg>
      </span>
      <small v-if="failed">Preview unavailable</small>
      <button
        v-if="playable"
        type="button"
        :aria-label="running ? 'Stop' : 'Play HTML preview'"
        :title="running ? 'Stop' : 'Play HTML preview'"
        @click="toggle"
      >
        <svg
          v-if="!running"
          aria-hidden="true"
          viewBox="0 0 32 32"
          fill="currentColor"
        >
          <path d="M5 6C5 3 8 1.4 10.8 2.9L28 13Q31.6 16 28 19L10.8 29.1C8 30.6 5 29 5 26Z" />
        </svg>
        <svg
          v-else
          aria-hidden="true"
          viewBox="0 0 24 24"
          fill="currentColor"
        >
          <rect
            x="5"
            y="5"
            width="14"
            height="14"
            rx="3"
          />
        </svg>
      </button>
    </span>
    <Transition name="fade">
      <iframe
        v-if="preview && !ready"
        class="still"
        loading="lazy"
        :srcdoc="preview"
        sandbox=""
        referrerpolicy="no-referrer"
        :inert="playable"
        :title="page?.label"
      />
    </Transition>
    <iframe
      v-if="running"
      ref="frame"
      class="live"
      :src="running"
      sandbox="allow-scripts allow-forms"
      referrerpolicy="no-referrer"
      :inert="!ready"
      :title="page?.label"
    />
    <span v-if="running" class="wave" aria-hidden="true" />
  </span>
</template>

<style>
:host { display: block; min-width: 0; }
.embed { display: flex; flex-direction: column; position: relative; isolation: isolate; overflow: hidden; border-radius: 16px; }
.playable { height: min(60vh, 26rem); background: var(--color-surface); }
iframe { display: block; border: 0; background: white; width: 100%; height: min(60vh, 26rem); }
.playable iframe { position: absolute; inset: 0; }
.playable .still { filter: blur(8px) brightness(.86); transform: scale(1.06); }
.live { visibility: hidden; }
.ready .live { visibility: visible; height: calc(100% - 44px); top: 44px; animation: reveal .68s cubic-bezier(.2,.7,.25,1); }
.fade-leave-active { transition: opacity .68s; }
.fade-leave-to { opacity: 0; }
.controls { display: flex; align-items: center; justify-content: space-between; gap: .5rem; font-size: .875rem; overflow-wrap: anywhere; }
.playable .controls { z-index: 1; position: absolute; inset: 0 0 auto; justify-content: flex-end; height: 44px; gap: 0; }
.playable .file, button { position: relative; width: 44px; height: 44px; display: grid; place-items: center; color: white; }
.playable .file { opacity: 0; transition: opacity .16s; }
.embed:hover .file, .embed:focus-within .file, .running .file { opacity: 1; }
@media (hover: none) { .playable .file { opacity: 1; } }
.playable .file::before, button::before { content: ''; position: absolute; inset: 5px; background: #10111bb3; border-radius: 50%; }
.playable .file ::slotted(a) { position: absolute; inset: 0; overflow: hidden; text-indent: 110%; white-space: nowrap; border-radius: 50%; }
button { border: 0; padding: 0; background: transparent; border-radius: 50%; cursor: pointer; }
svg { position: relative; width: 18px; height: 18px; pointer-events: none; }
.playable .file:focus-within, button:focus-visible { outline: 2px solid var(--color-accent, #8db8e8); outline-offset: -3px; border-radius: 50%; }
.playable:not(.running) .controls { height: 100%; align-items: flex-start; }
.playable:not(.running) button, .wave {
  position: absolute; left: 50%; top: 50%; translate: -50% -50%;
  width: 76px; height: 76px; border-radius: 50%;
}
.playable:not(.running) button {
  background: linear-gradient(148deg, #fff5, #ffffff18 50%, #ffffff36), #1c243359;
  backdrop-filter: saturate(135%) blur(16px);
  box-shadow: 0 10px 24px #0615302e, inset 0 2px 3px #ffffff52, inset 0 -2px 5px #fff3;
  transition: transform .2s, filter .2s;
}
.playable:not(.running) button::before {
  inset: 0; padding: 1.2px; background: linear-gradient(132deg, #fffffff0, #ffffff78 28%, #ffffff1c 57%, #ffffffa1);
  mask: linear-gradient(black 0 0) content-box, linear-gradient(black 0 0); mask-composite: exclude;
}
.playable:not(.running) button svg { width: 30px; height: 30px; translate: 2px; filter: drop-shadow(0 2px 4px #071c4438); }
.playable:not(.running) button:hover { transform: scale(1.095); filter: brightness(1.2); }
.playable:not(.running) button:active { transform: scale(.91); }
.playable:not(.running) button:focus-visible { outline-color: white; outline-offset: 6px; }
.wave { pointer-events: none; border: 2px solid #fff9; box-sizing: border-box; animation: loading 1s ease-in-out infinite alternate; }
.ready .wave { animation: pulse .52s ease-out both; }
@keyframes loading { to { opacity: .35; transform: scale(.8); } }
@keyframes reveal { from { clip-path: circle(0% at 50% 45%); } to { clip-path: circle(80% at 50% 45%); } }
@keyframes pulse { from { opacity: .8; transform: scale(.95); } to { opacity: 0; transform: scale(3.2); } }
@media (max-width: 600px) {
  .playable:not(.running) button, .wave { width: 64px; height: 64px; }
}
@media (prefers-reduced-motion: reduce) {
  .embed * { transition: none !important; animation: none !important; transform: none !important; }
  .ready .wave { display: none; }
}
</style>
