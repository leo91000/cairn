<script setup lang="ts">
import type { ReplyActions } from '../interactive-reply'
import type { Inspection } from '../reply-inspection'
import {
  computed,
  defineAsyncComponent,
  inject,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import { MAX_FILE_SIZE, size } from '../attachments'
import { artifactUrl } from '../deliverables'
import { attachToDraft, inspectArtifact } from '../reply-inspection'

const props = defineProps<{ node: Inspection, actions: ReplyActions }>()
const ArtifactPdf = defineAsyncComponent(() => import('./ArtifactPdf.vue'))
const resolve = inject(inspectArtifact, undefined)
const composer = inject(attachToDraft, undefined)
const attach = computed(() => composer?.())
const view = computed(() => props.node.inspect)
const file = computed(() => resolve?.(view.value.artifact ?? '', 'reference'))
const before = computed(() => resolve?.(view.value.before ?? '', 'reference'))
const available = computed(() => {
  const valid = (item: typeof file.value) => item && item.size > 0 && item.size <= 64 * 1024 * 1024
  const image = (item: typeof file.value) => valid(item) && item?.kind === 'image' && /^image\/(?:png|jpeg|webp|gif)$/.test(item.mediaType)
  if (props.node.kind === 'visual')
    return image(file.value) && (!view.value.before || image(before.value))
  const item = file.value
  return valid(item) && item && (view.value.page ? item.kind === 'pdf' && item.mediaType === 'application/pdf' : ['video', 'audio'].includes(item.kind) && item.mediaType.startsWith(`${item.kind}/`))
})
const opened = ref(false)
const failed = ref(false)
const player = ref<HTMLMediaElement>()
const now = ref(0)
const caption = computed(() => view.value.cues?.findLast(cue => cue.at <= now.value)?.text)

function seek() {
  if (player.value)
    player.value.currentTime = view.value.start ?? 0
}

function restartClip(event: Event) {
  const media = event.target as HTMLMediaElement
  const { start, end } = view.value
  if (end && end > (start ?? 0) && media.currentTime >= end)
    seek()
}

function update(event: Event) {
  const media = event.target as HTMLMediaElement
  now.value = media.currentTime
  const { start, end } = view.value
  if (end && end > (start ?? 0) && media.currentTime >= end)
    media.pause()
}

watch(() => view.value.start, seek)
watch([() => file.value?.id, () => before.value?.id], () => {
  opened.value = false
})
const local = ref<File>()
const preview = ref('')
const notice = ref('')

function clear() {
  if (preview.value)
    URL.revokeObjectURL(preview.value)
  local.value = undefined
  preview.value = ''
  notice.value = ''
  failed.value = false
}

watch([() => props.node.kind, () => props.node.label, () => props.node.id], clear, { flush: 'sync' })
onBeforeUnmount(clear)

function pick(event: Event) {
  const input = event.target as HTMLInputElement
  const selected = input.files?.[0]
  if (!selected)
    return
  input.value = ''
  clear()
  if (selected.size > MAX_FILE_SIZE || !selected.size) {
    notice.value = 'Choose a non-empty file up to 10 MB.'
    return
  }

  local.value = selected
  if (/^image\/(?:png|jpeg|webp|gif)$/.test(selected.type))
    preview.value = URL.createObjectURL(selected)
}

function stage() {
  if (props.node.kind === 'upload' && local.value && attach.value?.(local.value)) {
    const name = local.value.name
    clear()
    notice.value = `${name} added to the message. Review or remove it in the composer before sending.`
  }
  else {
    notice.value = 'Could not add the file. Check the composer and retry.'
  }
}

const urls = computed(() => props.node.kind === 'upload' && preview.value
  ? [preview.value]
  : opened.value && available.value && file.value?.kind === 'image'
    ? [artifactUrl(file.value), ...(before.value ? [artifactUrl(before.value)] : [])]
    : [])
const transform = computed(() => ({
  transform: `scale(${(view.value.zoom ?? 100) / 100})`,
  transformOrigin: `${view.value.panX ?? 50}% ${view.value.panY ?? 50}%`,
}))
</script>

<template>
  <div class="space-y-2 text-sm">
    <template v-if="node.kind === 'upload'">
      <label v-if="attach" class="block">Choose a file or photo<input class="block max-w-full py-3" type="file" @change="pick"></label>
      <p v-else>
        Attachments require a writable conversation and an available message composer.
      </p>
      <p v-if="local">
        {{ local.name }} · {{ size(local.size) }} · {{ local.type }}
      </p>
      <p role="status">
        {{ notice }}
      </p>
    </template>
    <p v-else-if="!available">
      Unavailable file, unsupported format or over 64 MB.
    </p>
    <template v-else-if="file">
      <p>{{ file.name }} · v{{ file.version }} {{ before ? ` / ${before.name} · v${before.version}` : '' }}</p>
      <button class="reply-btn" type="button" @click="opened = !opened; failed = false">
        <span aria-hidden="true">{{ opened ? '✖' : '🖼' }}</span> {{ opened ? 'Close preview' : 'Load preview' }}
      </button>
      <template v-if="opened">
        <div v-if="view.page" class="max-h-96 overflow-auto">
          <ArtifactPdf
            :key="view.page"
            :url="artifactUrl(file)"
            :title="file.title"
            :initial-page="view.page"
          />
        </div>
        <template v-else-if="file.kind !== 'image'">
          <component
            :is="file.kind === 'audio' ? 'audio' : 'video'"
            ref="player"
            :aria-label="file.title"
            class="max-h-96 w-full"
            :src="artifactUrl(file)"
            controls
            playsinline
            @loadedmetadata="seek"
            @error="failed = true"
            @play="restartClip"
            @timeupdate="update"
          />
          <p>{{ caption }}</p>
        </template>
      </template>
    </template>
    <div v-if="urls.length && view.region" class="relative overflow-hidden rounded-card" :class="{ 'grid grid-cols-2 gap-1': view.mode === 'split' }">
      <div
        v-for="(url, i) of urls"
        :key="i"
        class="overflow-hidden"
        :class="{ 'absolute inset-0': i && view.mode !== 'split' }"
        :style="i && view.mode === 'wipe' ? { clipPath: `inset(0 ${100 - view.split!}% 0 0)` } : i && view.mode === 'overlay' ? { opacity: view.split! / 100 } : {}"
      >
        <div class="relative h-full" :style="transform">
          <img
            :src="url"
            :alt="i ? before?.title : file?.title ?? local?.name"
            class="block h-full w-full"
            @error="failed = true"
          >
          <div class="absolute border-2 border-amber-400 outline-1 outline-black" :style="{ left: `${view.region.x}%`, top: `${view.region.y}%`, width: `${view.region.width}%`, height: `${view.region.height}%` }" />
        </div>
      </div>
    </div>
    <p v-if="failed" role="alert" class="reply-callout reply-tone-danger">
      Preview unavailable. Choose a different file or retry.
    </p>
    <template v-if="node.kind === 'upload' && local">
      <template v-if="attach">
        <p>The agent will receive the entire original after you send the message. Add the region separately to include this note {{ view.selection }}</p>
        <button type="button" class="reply-btn reply-btn-primary me-1" @click="stage">
          <span aria-hidden="true">📎</span> Attach original to draft
        </button>
        <button type="button" class="reply-btn me-1" @click="actions.ask(`${node.label} · ${local.name} ${view.selection}`)">
          <span aria-hidden="true">📝</span> Add region note
        </button>
      </template>
      <button type="button" class="reply-btn reply-btn-danger" @click="clear">
        <span aria-hidden="true">🗑</span> Remove
      </button>
    </template>
  </div>
</template>
