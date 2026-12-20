<script setup lang="ts">
import type { ActivityArtifact } from '../activity'
import type { AgentStep } from '../agent-steps'
import {
  computed,
  inject,
  ref,
  shallowRef,
  useId,
  watch,
} from 'vue'
import { expandFoldedKey } from '../activity-details'
import {
  actionSentence,
  agentSteps,
  eventAnchor,
  foldedStarts,
  pageMembers,
  pageRange,
  pendingCalls,
  readingOrder,
  sheetStep,
  STEP_PAGE_SIZE,
  stepCounts,
  stepIndex,
  updatePageEnd,
} from '../agent-steps'
import {
  Check,
  ChevronDown,
  ChevronRight,
  Clock,
  FileText,
  Folder,
  GitFork,
  Layers,
  LoaderCircle,
  Pencil,
  Plug,
  Search,
  Sparkles,
  Terminal,
} from '../icons'
import { exclusiveSuspensionLabel } from '../run-status'
import { iconBase } from '../ui'
import ActivityArtifactCard from './ActivityArtifactCard.vue'
import Icon from './Icon.vue'
import Modal from './Modal.vue'

// The agent's actions between two messages, as on Android: a one-sentence summary that expands
// into a timeline; each step opens its full detail. While the agent works, the step in progress
// is left to the working indicator below. A folded run of finished calls is one step until it
// opens: the calls it stands for are then read and take its place.
const props = defineProps<{ artifacts: ActivityArtifact[], active: boolean, suspended?: boolean }>()
const emit = defineEmits<{ anchor: [anchor: { event: string | null, sheet: boolean }] }>()
const pageAnchor = ref<string | null>(null)
const expanded = computed(() => pageAnchor.value !== null)
const opened = shallowRef<AgentStep | null>(null)
const openedAnchor = computed(() => opened.value ? eventAnchor(opened.value.items[0]!) : null)
watch([openedAnchor, pageAnchor], ([detail, page]) => emit('anchor', { event: detail ?? page, sheet: detail !== null }), { flush: 'sync' })
const timelineId = useId()
const running = (artifact: ActivityArtifact) => artifact.status === 'running' && props.active && !props.suspended
const order = shallowRef(new Map<string, number>())
const ordered = computed(() => readingOrder(props.artifacts, order.value))
const shown = computed(() => ordered.value.filter(artifact => !running(artifact)))
// A parallel call may finish on this page or an earlier one.
const pending = ref(new Set<string>())
const seenThrough = ref(0)
const listed = computed(() => pending.value.size
  ? shown.value.filter(item => !(item.sourceIds ?? [item.id]).some(id => pending.value.has(id)))
  : shown.value)
const updates = computed(() => shown.value.length - listed.value.length)
const folds = shallowRef(new Set<string>())
const members = ref(new Map<string, number | null>())
const steps = computed(() => agentSteps(listed.value, members.value))
const sentence = computed(() => props.active && props.suspended && shown.value.some(artifact => artifact.status === 'running') ? exclusiveSuspensionLabel : actionSentence(shown.value))
const counts = computed(() => stepCounts(shown.value))
// A folded run shows the kinds of the calls it stands for.
const foldedKinds: Record<string, ActivityArtifact['kind']> = {
  command_execution: 'command',
  file_change: 'files',
  mcp_tool_call: 'tool',
  collab_tool_call: 'tool',
  web_search: 'search',
  reasoning: 'thinking',
}
const kinds = computed(() => [...new Set(shown.value.flatMap(artifact => artifact.folded
  ? Object.keys(artifact.folded.kinds).map(kind => foldedKinds[kind] ?? 'folded')
  : [artifact.kind]))].filter(kind => kind !== 'notice').slice(0, 4))
const glyphs = {
  command: Terminal,
  output: Terminal,
  read: FileText,
  files: Pencil,
  browse: Folder,
  search: Search,
  plan: Check,
  thinking: Sparkles,
  tool: Plug,
  notice: Clock,
  subagent: GitFork,
  folded: Layers,
}
const range = computed(() => pageRange(steps.value, members.value))
const start = computed(() => range.value.start)
const end = computed(() => range.value.end)
const visible = computed(() => steps.value.slice(start.value, end.value))
const newer = computed(() => steps.value.length - end.value)
const openedIndex = computed(() => stepIndex(steps.value, openedAnchor.value))
const openedStep = computed(() => {
  if (!opened.value)
    return undefined
  const current = steps.value[openedIndex.value]
  return current ? sheetStep(opened.value, current, listed.value) : undefined
})

function showThrough(limit: number, source = steps.value) {
  const end = Math.min(limit, source.length)
  if (!end) {
    pending.value.clear()
    pageAnchor.value = null
    return
  }

  const page = source.slice(Math.max(0, end - STEP_PAGE_SIZE), end)
  const last = page.at(-1)!.items.at(-1)!
  if (!expanded.value)
    seenThrough.value = props.artifacts.reduce((latest, item) => Math.max(latest, item.eventId ?? item.folded?.eventId ?? 0), 0)
  for (const step of page) {
    for (const item of step.items)
      seenThrough.value = Math.max(seenThrough.value, item.eventId ?? 0)
  }

  order.value = new Map(ordered.value.map((item, index) => [eventAnchor(item), index]))
  folds.value = foldedStarts(page)
  members.value = pageMembers(page)
  pageAnchor.value = eventAnchor(last)
}

// Observe order and membership together after a page change, before rendering.
watch([ordered, members, () => props.active, () => props.suspended], ([items, page, active, suspended]) => {
  for (const id of pendingCalls(items, page, folds.value, active && !suspended, seenThrough.value))
    pending.value.add(id)
})

function showUpdates() {
  const refreshed = agentSteps(shown.value, members.value)
  const limit = updatePageEnd(refreshed, members.value, pending.value)
  pending.value.clear()
  showThrough(limit, refreshed)
}

function toggle() {
  if (expanded.value) {
    pageAnchor.value = null
    pending.value.clear()
    members.value.clear()
    order.value = new Map()
  }
  else {
    showThrough(steps.value.length)
  }
}

const expandFolded = inject(expandFoldedKey, null)
// Folded runs being read, or the error that stopped them, by step.
const unfolding = ref(new Map<string, string>())

async function openStep(index: number) {
  const step = steps.value[index]!
  const folded = step.items[0]!.folded
  if (!folded) {
    folds.value = foldedStarts(visible.value)
    members.value = pageMembers(visible.value)
    opened.value = step
    return
  }

  if (!expandFolded || unfolding.value.get(step.id) === '')
    return
  unfolding.value = new Map(unfolding.value).set(step.id, '')
  try {
    await expandFolded(folded)
    const next = new Map(unfolding.value)
    next.delete(step.id)
    unfolding.value = next
  }
  catch (e) {
    unfolding.value = new Map(unfolding.value).set(step.id, e instanceof Error ? e.message : 'Unable to load these actions')
  }
}

function status(step: (typeof steps.value)[number]) {
  const unfold = unfolding.value.get(step.id)
  if (unfold !== undefined)
    return unfold ? 'Retry' : 'Loading…'
  if (step.failed) {
    const code = step.items.find(item => item.exitCode !== undefined && item.exitCode !== 0)?.exitCode
    return code === undefined ? 'Failed' : `Exit ${code}`
  }

  return step.running ? props.active && props.suspended ? 'suspended' : 'running' : ''
}

// The sheet names the step's state, including an expected outcome such as "No matches".
function stepState(step: (typeof steps.value)[number]) {
  if (step.failed)
    return 'Failed'
  if (step.running)
    return props.active && props.suspended ? 'Suspended' : 'Running'
  const [only] = step.items
  return step.items.length === 1 ? only!.statusLabel ?? 'Completed' : 'Completed'
}
</script>

<template>
  <section
    v-if="shown.length"
    class="agent-actions my-3 overflow-hidden rounded-[18px]"
    :class="expanded ? 'border border-line bg-surface' : 'bg-variant'"
    data-testid="agent-actions"
  >
    <button
      class="flex min-h-12 w-full items-center gap-2.5 px-3 py-2.5 text-left"
      :aria-expanded="expanded"
      :aria-controls="timelineId"
      @click="toggle"
    >
      <span v-if="!expanded" class="flex shrink-0 -space-x-2" aria-hidden="true">
        <span v-for="kind in kinds" :key="kind" class="grid size-6.5 place-items-center rounded-full border-2 border-variant bg-surface text-muted"><i aria-hidden="true" class="size-[13px]" :class="[iconBase, glyphs[kind]]" /></span>
      </span>
      <span class="min-w-0 flex-1">
        <span class="block" :class="expanded ? 'truncate text-xs text-muted' : 'line-clamp-2 text-base text-ink'">{{ sentence }}</span>
        <!-- A single step is the sentence itself: only several steps or a failure need a count. -->
        <span v-if="!expanded && (counts.count > 1 || counts.failures)" class="flex items-center gap-1.5 text-2xs text-muted">
          <template v-if="counts.count > 1">{{ `${counts.count} steps` }}</template>
          <template v-if="counts.failures">
            <span v-if="counts.count > 1" aria-hidden="true">·</span><span class="inline-flex items-center gap-1 text-coral"><span class="size-1.5 rounded-full bg-coral" />{{ counts.failures === 1 ? '1 failure' : `${counts.failures} failures` }}</span>
          </template>
        </span>
      </span>
      <i
        aria-hidden="true"
        class="size-[18px] text-muted transition-transform"
        :class="[iconBase, ChevronDown, { 'rotate-180': expanded }]"
      />
    </button>
    <!-- Keep one line for paging so incoming controls never shift the steps below. -->
    <div v-if="expanded" class="flex min-h-11 items-center justify-between gap-1 px-3 text-xs">
      <button v-if="start" class="min-h-11 truncate text-accent" @click="showThrough(start)">
        Previous steps
      </button>
      <button v-if="updates" class="min-h-11 shrink-0 text-accent" @click="showUpdates">
        Show updates ({{ updates }})
      </button>
      <span v-else class="shrink-0 text-muted">{{ steps.length === 1 ? '1 step' : `${start + 1}–${end} of ${steps.length}` }}</span>
      <button v-if="newer" class="min-h-11 truncate text-accent" @click="showThrough(end + STEP_PAGE_SIZE)">
        Newer steps ({{ newer }})
      </button>
    </div>
    <ol v-if="expanded" :id="timelineId" class="m-0! list-none pr-2.5 pb-3 pl-3.5">
      <li v-for="(step, index) in visible" :key="step.id">
        <button
          class="flex w-full rounded-xl text-left hover:bg-hover/60"
          data-testid="agent-step"
          :aria-label="[step.title, status(step), step.detail].filter(Boolean).join(', ')"
          :aria-expanded="step.items[0]!.folded ? false : undefined"
          :aria-busy="unfolding.get(step.id) === '' ? true : undefined"
          @click="openStep(start + index)"
        >
          <span class="flex shrink-0 flex-col items-center self-stretch">
            <span class="grid size-6.5 shrink-0 place-items-center rounded-full" :class="step.failed ? 'bg-coral-soft text-coral' : step.running ? 'bg-accent text-surface' : 'bg-variant text-muted'"><Icon :name="glyphs[step.items[0]!.kind]" :size="13" /></span>
            <span v-if="index < visible.length - 1" class="w-0.5 flex-1 bg-line" />
          </span>
          <span class="ml-3 min-w-0 flex-1 pt-0.75" :class="index < visible.length - 1 ? 'pb-3' : 'pb-0.5'">
            <span class="flex items-center gap-2">
              <span class="min-w-0 flex-1 truncate text-base font-semibold text-ink">{{ step.title }}</span>
              <Icon
                v-if="unfolding.get(step.id) === ''"
                :name="LoaderCircle"
                :size="13"
                class="shrink-0 text-accent [animation:activity-spin_1.5s_linear_infinite] [@media(prefers-reduced-motion:_reduce)]:[animation:none]"
              />
              <span v-if="status(step)" class="shrink-0 text-2xs font-bold" :class="step.failed || unfolding.get(step.id) ? 'text-coral' : 'text-accent'">{{ status(step) }}</span>
              <Icon
                v-else-if="step.items[0]!.folded"
                :name="ChevronDown"
                :size="14"
                class="shrink-0 text-muted/60"
              />
              <Icon
                v-else
                :name="ChevronRight"
                :size="14"
                class="shrink-0 text-muted/60"
              />
            </span>
            <span v-if="step.detail" class="block truncate text-2xs text-muted" :class="['thinking', 'notice', 'folded'].includes(step.items[0]!.kind) ? '' : 'font-mono'">{{ step.detail }}</span>
            <span v-if="unfolding.get(step.id)" class="block text-2xs text-coral" role="alert">{{ unfolding.get(step.id) }}</span>
          </span>
        </button>
      </li>
    </ol>
    <!-- The header scrolls out of view when following the last steps. -->
    <div v-if="expanded && visible.length > 1" class="flex min-h-11 items-center justify-center gap-3 border-t border-line px-3 text-xs">
      <button v-if="updates" class="min-h-11 truncate text-accent" @click="showUpdates">
        Refresh steps ({{ updates }})
      </button>
      <button v-if="newer" class="min-h-11 truncate text-accent" @click="showThrough(steps.length)">
        Jump to latest ({{ newer }})
      </button>
      <button v-if="!updates && !newer" class="min-h-11 text-muted" @click="toggle">
        Collapse steps
      </button>
    </div>
  </section>
  <Modal
    v-if="openedStep"
    :title="openedStep.title"
    sheet
    wide
    @close="opened = null"
  >
    <div class="grid gap-3 px-5 pt-4 pb-6 phone:px-4" data-testid="agent-step-sheet">
      <div class="flex items-center gap-3">
        <span class="grid size-10 shrink-0 place-items-center rounded-xl" :class="openedStep.failed ? 'bg-coral-soft text-coral' : openedStep.running ? 'bg-soft text-accent' : 'bg-variant text-muted'"><Icon :name="glyphs[openedStep.items[0]!.kind]" :size="20" /></span>
        <p class="m-0! text-xs" :class="openedStep.failed ? 'text-coral' : openedStep.running ? 'text-accent' : 'text-muted'">
          {{ [stepState(openedStep), openedStep.failed ? status(openedStep).replace('Failed', '') : '', `step ${openedIndex + 1} of ${steps.length}`].filter(Boolean).join(' · ') }}
        </p>
      </div>
      <section
        v-for="(artifact, index) in openedStep.items"
        :key="eventAnchor(opened?.items[index] ?? artifact)"
        class="grid gap-3"
        :class="index ? 'border-t border-line pt-3' : ''"
        :aria-label="artifact.title"
      >
        <h3 v-if="openedStep.items.length > 1" class="m-0! text-base font-semibold">
          {{ artifact.title }}
        </h3>
        <p v-if="artifact.kind === 'notice' && artifact.subtitle" class="m-0! text-sm text-muted">
          {{ artifact.subtitle }}
        </p>
        <ActivityArtifactCard
          :artifact="artifact"
          :active="active"
          :suspended="active && suspended"
          expanded
          bare
        />
      </section>
    </div>
  </Modal>
</template>
