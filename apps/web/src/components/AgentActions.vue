<script setup lang="ts">
import type { ActivityArtifact } from '../activity'
import type { StepSnapshot } from '../activity-motion'
import type { AgentStep } from '../agent-steps'
import {
  computed,
  inject,
  onBeforeUnmount,
  ref,
  shallowRef,
  useId,
  watch,
} from 'vue'
import { expandFoldedKey } from '../activity-details'
import { stepChanges, stepPhase } from '../activity-motion'
import {
  actionSentence,
  agentSteps,
  captureOrder,
  eventAnchor,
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
  ArrowDown,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  CircleCheck,
  Clock,
  FileText,
  Folder,
  GitFork,
  Layers,
  LoaderCircle,
  Pencil,
  Plug,
  RotateCw,
  Search,
  Sparkles,
  Terminal,
} from '../icons'
import { useLiveMoments, useRestoringMotion } from '../live-moments'
import { DURATION } from '../motion'
import { exclusiveSuspensionLabel } from '../run-status'
import { liveElapsed } from '../time'
import { iconBase } from '../ui'
import ActivityArtifactCard from './ActivityArtifactCard.vue'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import StepAction from './StepAction.vue'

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
const order = shallowRef(captureOrder([]))
const ordered = computed(() => readingOrder(props.artifacts, order.value))
const shown = computed(() => ordered.value.filter(artifact => !running(artifact)))
// A parallel call may finish on this page or an earlier one.
const pending = ref(new Set<string>())
const seenThrough = ref(0)
const listed = computed(() => pending.value.size
  ? shown.value.filter(item => !(item.sourceIds ?? [item.id]).some(id => pending.value.has(id)))
  : shown.value)
const updates = computed(() => shown.value.length - listed.value.length)
const members = ref(new Map<string, number | null>())
const steps = computed(() => agentSteps(listed.value, members.value))
const sentence = computed(() => props.active && props.suspended && shown.value.some(artifact => artifact.status === 'running') ? exclusiveSuspensionLabel : actionSentence(shown.value))
const counts = computed(() => stepCounts(shown.value))
// The collapsed summary crossfades in place when a step changes what it says.
const summaryKey = computed(() => `${sentence.value}\n${counts.value.count}\n${counts.value.failures}`)

// While the summaries crossfade, only the new one is read aloud.
function hideLeaving(element: Element) {
  element.setAttribute('aria-hidden', 'true')
}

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

  order.value = captureOrder(ordered.value)
  members.value = pageMembers(page)
  pageAnchor.value = eventAnchor(last)
}

// Observe order and membership together after a page change, before rendering.
watch([ordered, members, () => props.active, () => props.suspended], ([items, page, active, suspended]) => {
  for (const id of pendingCalls(items, page, active && !suspended, seenThrough.value))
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
    order.value = captureOrder([])
  }
  else {
    showThrough(steps.value.length)
  }
}

const expandFolded = inject(expandFoldedKey, null)
// Folded runs being read, or the error that stopped them, by step.
const unfolding = ref(new Map<string, string>())

// Steps observed changing while the timeline is open: a step joining the end arrives and draws its
// connector, a failure shakes its mark once and a finished step's mark pops. A timeline opened on
// finished work, or one that changed while folded, stays at rest.
const arriving = ref(new Set<string>())
const shaking = ref(new Set<string>())
const popping = ref(new Set<string>())
const timers = new Set<ReturnType<typeof setTimeout>>()
// Do not build individual previews for a collapsed summary or animate a hidden page.
const snapshot = computed<StepSnapshot[]>(() => expanded.value
  ? visible.value.map(step => ({ id: step.id, phase: stepPhase(step) }))
  : [])
const live = useLiveMoments()
const restoringMotion = useRestoringMotion()
const hiddenRunning = () => new Set(props.artifacts.filter(running).map(item => item.id))
let hidden = hiddenRunning()

function flash(marks: typeof arriving, ids: string[], duration: number) {
  if (!ids.length)
    return
  marks.value = new Set([...marks.value, ...ids])
  const timer = setTimeout(() => {
    timers.delete(timer)
    const rest = new Set(marks.value)
    ids.forEach(id => rest.delete(id))
    marks.value = rest
  }, duration)
  timers.add(timer)
}

watch(snapshot, (next, seen) => {
  const changes = stepChanges(seen, next, hidden)
  hidden = hiddenRunning()
  if (!seen.length || !expanded.value || !live())
    return

  flash(arriving, changes.joined, DURATION.slow)
  flash(shaking, changes.failed, DURATION.base)
  flash(popping, changes.finished, DURATION.slow)
})

watch(pageAnchor, () => {
  timers.forEach(clearTimeout)
  timers.clear()
  arriving.value = new Set()
  shaking.value = new Set()
  popping.value = new Set()
}, { flush: 'sync' })

onBeforeUnmount(() => timers.forEach(clearTimeout))

async function openStep(index: number) {
  const step = steps.value[index]!
  const folded = step.items[0]!.folded
  if (!folded) {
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

function duration(step: (typeof steps.value)[number]) {
  const item = step.items[0]
  if (step.items.length !== 1 || !item?.durationMs || step.running)
    return ''
  return item.durationMs < 1000 ? '<1s' : liveElapsed(1, item.durationMs + 1)
}

// The final subagent poll may still contain a start without a completion.
const unfinishedState = computed(() => !props.active ? 'Stopped' : props.suspended ? 'Suspended' : 'Running')

function status(step: (typeof steps.value)[number]) {
  const unfold = unfolding.value.get(step.id)
  if (unfold !== undefined)
    return unfold ? 'Retry' : 'Loading…'
  if (step.failed) {
    const code = step.items.find(item => item.exitCode !== undefined && item.exitCode !== 0)?.exitCode
    return code === undefined ? 'Failed' : `Exit ${code}`
  }

  if (step.stopped)
    return 'stopped'
  return step.running ? unfinishedState.value.toLowerCase() : ''
}

// The sheet names the step's state, including an expected outcome such as "No matches".
function stepState(step: (typeof steps.value)[number]) {
  if (step.failed)
    return 'Failed'
  if (step.running)
    return unfinishedState.value
  const [only] = step.items
  return step.items.length === 1 ? only!.statusLabel ?? 'Completed' : 'Completed'
}
</script>

<template>
  <section
    v-if="shown.length"
    class="agent-actions my-3 overflow-hidden rounded-card"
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
      <Icon
        v-if="expanded && !counts.failures && shown.every(item => item.status !== 'running' && item.statusLabel !== 'Stopped')"
        data-testid="agent-actions-success"
        :name="CircleCheck"
        :size="17"
        class="text-accent"
      />
      <span class="grid min-w-0 flex-1">
        <Transition name="step-summary" :css="live()" @before-leave="hideLeaving">
          <span :key="summaryKey" class="step-summary-text min-w-0" data-testid="agent-actions-summary">
            <span class="block" :class="expanded ? 'truncate text-xs text-muted' : 'line-clamp-2 text-base text-ink'">{{ sentence }}</span>
            <!-- A single step is the sentence itself: only several steps or a failure need a count. -->
            <span v-if="!expanded && (counts.count > 1 || counts.failures)" class="flex items-center gap-1.5 text-2xs text-muted">
              <template v-if="counts.count > 1">{{ `${counts.count} steps` }}</template>
              <template v-if="counts.failures">
                <span v-if="counts.count > 1" aria-hidden="true">·</span><span class="inline-flex items-center gap-1 text-coral"><span class="size-1.5 rounded-full bg-coral" />{{ counts.failures === 1 ? '1 failure' : `${counts.failures} failures` }}</span>
              </template>
            </span>
          </span>
        </Transition>
      </span>
      <i
        aria-hidden="true"
        class="steps-chevron size-[18px] text-muted"
        :class="[iconBase, ChevronDown, { 'rotate-180': expanded }]"
      />
    </button>
    <!-- The timeline opens and closes its height in place. -->
    <Transition name="steps-reveal" @before-leave="element => (element as HTMLElement).inert = true">
      <div v-if="expanded" class="steps-reveal">
        <div>
          <!-- Keep one line for paging so incoming controls never shift the steps below. -->
          <div class="flex min-h-11 items-center pr-2 pl-3.5 text-xs">
            <span class="min-w-0 flex-1 truncate text-muted tabular-nums">{{ steps.length === 1 ? '1 step' : `${start + 1}–${end} of ${steps.length}` }}</span>
            <StepAction
              v-if="updates"
              :icon="RotateCw"
              :label="`Show updates (${updates})`"
              :count="updates"
              @click="showUpdates"
            />
            <StepAction
              v-if="start"
              :icon="ChevronLeft"
              label="Previous steps"
              @click="showThrough(start)"
            />
            <StepAction
              v-if="newer"
              :icon="ChevronRight"
              :label="`Newer steps (${newer})`"
              @click="showThrough(end + STEP_PAGE_SIZE)"
            />
          </div>
          <ol :id="timelineId" class="m-0! list-none pr-2.5 pb-3 pl-3.5">
            <li v-for="(step, index) in visible" :key="step.id" :class="{ 'step-arrive': arriving.has(step.id) }">
              <button
                class="flex w-full rounded-lg text-left hover:bg-hover/60"
                data-testid="agent-step"
                :aria-label="[step.title, status(step), step.detail, duration(step)].filter(Boolean).join(', ')"
                :aria-expanded="step.items[0]!.folded ? false : undefined"
                :aria-busy="unfolding.get(step.id) === '' ? true : undefined"
                @click="openStep(start + index)"
              >
                <span class="flex shrink-0 flex-col items-center self-stretch">
                  <span
                    class="grid size-6.5 shrink-0 place-items-center rounded-full"
                    :class="[step.failed ? 'bg-coral-soft text-coral' : step.running && active ? 'bg-accent text-surface' : 'bg-soft text-accent', { 'step-shake': shaking.has(step.id), 'step-pop': popping.has(step.id) }]"
                    data-testid="agent-step-mark"
                  ><Icon :name="glyphs[step.items[0]!.kind]" :size="13" /></span>
                  <span v-if="index < visible.length - 1" class="w-0.5 flex-1 bg-line" :class="{ 'step-connector-draw': arriving.has(visible[index + 1]!.id) }" />
                </span>
                <span class="ml-3 min-w-0 flex-1 pt-0.75" :class="index < visible.length - 1 ? 'pb-3' : 'pb-0.5'">
                  <span class="flex items-center gap-2">
                    <span class="min-w-0 flex-1 truncate text-base font-semibold text-ink">{{ step.title }}</span>
                    <span v-if="duration(step)" class="text-xs tabular-nums text-muted">{{ duration(step) }}</span>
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
                      :name="step.items.every(item => item.status === 'done') ? Check : ChevronRight"
                      :size="15"
                      class="shrink-0 text-accent"
                    />
                  </span>
                  <span v-if="step.detail" class="block truncate text-2xs text-muted" :class="['thinking', 'notice', 'folded'].includes(step.items[0]!.kind) ? '' : 'font-mono'">{{ step.detail }}</span>
                  <span v-if="unfolding.get(step.id)" class="block text-2xs text-coral" role="alert">{{ unfolding.get(step.id) }}</span>
                </span>
              </button>
            </li>
          </ol>
          <!-- Repeat controls when the header may be off screen or a jump skips pages. -->
          <div v-if="visible.length > 5 || newer > STEP_PAGE_SIZE" class="flex min-h-11 items-center justify-center gap-3 border-t border-line px-3">
            <StepAction
              v-if="updates"
              :icon="RotateCw"
              :label="`Refresh steps (${updates})`"
              :count="updates"
              @click="showUpdates"
            />
            <StepAction
              v-if="newer"
              :icon="ArrowDown"
              :label="`Jump to latest (${newer})`"
              :count="newer"
              @click="showThrough(steps.length)"
            />
            <StepAction
              v-if="!updates && !newer"
              :icon="ChevronUp"
              label="Collapse steps"
              @click="toggle"
            />
          </div>
        </div>
      </div>
    </Transition>
  </section>
  <Modal
    v-if="openedStep"
    :title="openedStep.title"
    sheet
    wide
    @close="opened = null"
  >
    <div class="grid gap-3 px-5 pt-4 pb-6 phone:px-4" :class="{ 'restoring-motion': restoringMotion }" data-testid="agent-step-sheet">
      <div class="flex items-center gap-3">
        <span class="grid size-10 shrink-0 place-items-center rounded-lg" :class="openedStep.failed ? 'bg-coral-soft text-coral' : openedStep.running && active ? 'bg-soft text-accent' : 'bg-variant text-muted'"><Icon :name="glyphs[openedStep.items[0]!.kind]" :size="20" /></span>
        <p class="m-0! text-xs" :class="openedStep.failed ? 'text-coral' : openedStep.running && active ? 'text-accent' : 'text-muted'">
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

<style scoped>
/* Long, smooth ease-out for content; a spring for the small marks. Reduced motion keeps every
   state readable and moves nothing. */
.steps-chevron {
  transition: rotate var(--duration-base) var(--ease-settle);
}

.steps-reveal {
  display: grid;
  grid-template-rows: 1fr;
}
.steps-reveal > * {
  min-width: 0;
  min-height: 0;
}
.steps-reveal-enter-active,
.steps-reveal-leave-active {
  transition: grid-template-rows var(--duration-base) var(--ease-settle), opacity var(--duration-base) var(--ease-settle);
}
.steps-reveal-enter-active > *,
.steps-reveal-leave-active > * {
  overflow: hidden;
}
.steps-reveal-enter-from,
.steps-reveal-leave-to {
  grid-template-rows: 0fr;
  opacity: 0;
}

/* The old and new summaries share one cell, so the crossfade never moves the row. */
.step-summary-text {
  grid-area: 1 / 1;
}
.step-summary-enter-active,
.step-summary-leave-active {
  transition: opacity var(--duration-quick) ease-out;
}
.step-summary-enter-from,
.step-summary-leave-to {
  opacity: 0;
}

.step-arrive {
  animation: step-arrive var(--duration-slow) var(--ease-settle) both;
}
@keyframes step-arrive {
  from {
    opacity: 0;
    transform: translateY(6px);
  }
}

.step-connector-draw {
  transform-origin: top;
  animation: step-connector-draw var(--duration-slow) var(--ease-settle) both;
}
@keyframes step-connector-draw {
  from {
    transform: scaleY(0);
  }
}

/* Two short oscillations, once. */
.step-shake {
  animation: step-shake var(--duration-base) ease-in-out;
}
@keyframes step-shake {
  20% { transform: translateX(-3px); }
  40% { transform: translateX(3px); }
  60% { transform: translateX(-2px); }
  80% { transform: translateX(2px); }
}

.step-pop {
  animation: step-pop var(--duration-slow) var(--ease-spring) both;
}
@keyframes step-pop {
  from {
    transform: scale(0.6);
  }
}

@media (prefers-reduced-motion: reduce) {
  .steps-chevron,
  .steps-reveal-enter-active,
  .steps-reveal-leave-active,
  .step-summary-enter-active,
  .step-summary-leave-active {
    transition: none;
  }
  .step-arrive,
  .step-connector-draw,
  .step-shake,
  .step-pop {
    animation: none;
  }
}
</style>
