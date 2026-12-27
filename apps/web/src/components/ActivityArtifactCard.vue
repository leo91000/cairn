<script setup lang="ts">
import type { ActivityArtifact } from '../activity'
import {
  computed,
  ref,
  useId,
  watch,
} from 'vue'
import { useArtifactDetail } from '../activity-details'
import { diffShare } from '../activity-motion'
import {
  BookOpen,
  Check,
  ChevronDown,
  CircleAlert,
  Clock,
  FileCode,
  FolderSearch,
  GitFork,
  Globe,
  Info,
  Layers,
  ListChecks,
  LoaderCircle,
  Search,
  Sparkles,
  Terminal,
  Wrench,
} from '../icons'
import { useLiveMoments } from '../live-moments'
import ActivityCode from './ActivityCode.vue'
import ActivityContent from './ActivityContent.vue'
import Icon from './Icon.vue'
import Markdown from './Markdown.vue'

// `bare` renders only the facts and detail, for a sheet that already shows the step's heading.
const props = defineProps<{
  artifact: ActivityArtifact
  active: boolean
  suspended?: boolean
  expanded: boolean
  bare?: boolean
}>()
defineEmits<{ toggle: [] }>()
// The row shows the call's summary; opening it reads the details the summary left out.
const details = useArtifactDetail(() => props.artifact, () => props.expanded)
const artifact = details.artifact
const id = useId()
const raw = ref(false)
const commandOpen = ref(false)
const preview = ref(true)

function markdownParts(content: string) {
  const match = content.match(/^---\r?\n([\s\S]*?)\r?\n---(?:\r?\n|$)/)
  return { metadata: match?.[1] ?? '', body: match ? content.slice(match[0].length) : content }
}

const icons = {
  command: Terminal,
  read: BookOpen,
  browse: FolderSearch,
  output: Terminal,
  files: FileCode,
  search: Search,
  tool: Wrench,
  plan: ListChecks,
  thinking: Sparkles,
  notice: Info,
  subagent: GitFork,
  folded: Layers,
}
const labels = {
  command: 'Terminal',
  read: 'File read',
  browse: 'Workspace',
  output: 'Output',
  files: 'File edit',
  search: 'Search',
  tool: 'Tool call',
  plan: 'Plan',
  thinking: 'Thinking',
  notice: 'Session',
  subagent: 'Subagent',
  folded: 'Actions',
}
const running = computed(() => artifact.value.status === 'running' && props.active)
const suspended = computed(() => running.value && props.suspended)
const status = computed(() => suspended.value ? 'Suspended' : artifact.value.statusLabel ?? (running.value ? 'Running' : artifact.value.status === 'running' ? 'Stopped' : artifact.value.status === 'error' ? 'Failed' : artifact.value.status === 'info' ? 'Info' : 'Completed'))
const blocks = computed(() => artifact.value.command ? artifact.value.blocks.filter(block => block.label !== 'Command') : artifact.value.blocks)
const outputLines = computed(() => blocks.value.reduce((total, block) => total + (block.code ? block.code.trimEnd().split('\n').length : 0), 0))
const diff = computed(() => {
  const diffs = artifact.value.blocks.filter(block => block.language === 'diff')
  // A collapsed change counts its lines from the summary until its diff is read.
  if (!diffs.length) {
    return artifact.value.files.reduce((total, file) => ({
      added: total.added + (file.added ?? 0),
      removed: total.removed + (file.removed ?? 0),
    }), { added: 0, removed: 0 })
  }

  let added = 0
  let removed = 0
  for (const block of diffs) {
    let remaining = 0
    for (const line of block.code.split('\n')) {
      if (line.startsWith('@@')) {
        const hunk = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/.exec(line)
        remaining = hunk ? Number(hunk[1] ?? 1) + Number(hunk[2] ?? 1) : 0
      }
      else if (line.startsWith(' ')) {
        remaining -= 2
      }
      else if (remaining <= 0 && /^(?:\+\+\+|---)[ \t]/.test(line)) {
        continue
      }
      else if (line.startsWith('+')) {
        added++
        remaining--
      }
      else if (line.startsWith('-')) {
        removed++
        remaining--
      }
    }
  }

  return { added, removed }
})
// The added share of the change, drawn beside its counts. Counts already there when the card
// renders show at rest; counts that appear while it is shown grow in once.
const share = computed(() => diffShare(diff.value.added, diff.value.removed))
const live = useLiveMoments()
const grow = ref(false)
watch(() => share.value !== null, (visible) => {
  grow.value = visible && live()
})
const elapsed = computed(() => {
  const ms = artifact.value.durationMs
  if (ms === undefined)
    return ''
  if (ms < 1000)
    return `${ms} ms`
  return ms < 60000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.floor(ms / 60000)}m ${Math.floor(ms % 60000 / 1000)}s`
})
// Output the summary measured but did not carry, until the details are read.
const outputSize = computed(() => {
  const bytes = artifact.value.outputBytes
  if (!bytes || blocks.value.some(block => block.code))
    return ''
  return bytes < 1024 ? `${bytes} B output` : bytes < 1024 * 1024 ? `${(bytes / 1024).toFixed(1)} KB output` : `${(bytes / 1024 / 1024).toFixed(1)} MB output`
})
</script>

<template>
  <article class="activity-artifact operation-card" :data-kind="artifact.kind" :data-status="artifact.status">
    <button
      v-if="!bare"
      class="artifact-toggle flex items-center gap-3 w-full border-0 bg-transparent text-left text-muted cursor-pointer phone:gap-2 px-0 py-4"
      :aria-expanded="expanded"
      :aria-controls="id"
      @click="$emit('toggle')"
    >
      <span class="operation-icon grid place-items-center w-10 h-10 border border-line rounded-xl bg-surface text-muted phone:w-8 phone:h-8 phone:rounded-lg"><Icon v-if="artifact.kind === 'search' && !artifact.command" :name="Globe" :size="19" /><Icon v-else :name="icons[artifact.kind]" :size="19" /></span>
      <span class="artifact-heading flex-1 min-w-0"><span class="operation-label">{{ labels[artifact.kind] }}</span><strong>{{ artifact.title }}</strong><span v-if="artifact.subtitle" class="operation-description" :class="{ 'artifact-command': artifact.command || artifact.kind === 'read' }">{{ artifact.subtitle }}</span></span>
      <span class="operation-state inline-flex items-center gap-[5px] mt-0.5 rounded-sm text-micro whitespace-nowrap text-muted bg-surface phone:[grid-column:2] phone:[grid-row:2] phone:[justify-self:start] px-[7px] py-1 phone:m-0" :data-state="status"><Icon
        v-if="running && !suspended"
        :name="LoaderCircle"
        class="activity-spinning [animation:activity-spin_1.5s_linear_infinite] [@media(prefers-reduced-motion:_reduce)]:[animation:none]"
        :size="13"
      /><Icon v-else-if="artifact.status === 'error'" :name="CircleAlert" :size="13" /><Icon v-else-if="status === 'Completed'" :name="Check" :size="13" /><span>{{ status }}</span></span>
      <Icon
        :name="ChevronDown"
        class="artifact-chevron [transition:transform_var(--duration-base)_var(--ease-settle)] motion-reduce:transition-none shrink-0"
        :class="{ rotated: expanded }"
        :size="15"
      />
    </button>
    <div class="operation-facts flex items-center flex-wrap gap-[8px_14px] text-3xs text-muted phone:gap-[6px_10px]" :class="bare ? 'mb-2' : '-mt-0.5 mr-4 mb-3.5 ml-17 phone:mt-0 phone:mr-3 phone:mb-3 phone:ml-[53px]'">
      <span v-if="elapsed"><Icon :name="Clock" :size="12" />{{ elapsed }}</span>
      <span v-if="artifact.exitCode !== undefined" :class="{ 'operation-error': artifact.status === 'error' }">Exit {{ artifact.exitCode }}</span>
      <span v-if="artifact.files.length">{{ artifact.files.length }} {{ artifact.files.length === 1 ? 'file' : 'files' }}</span>
      <span v-if="share !== null" class="operation-diff"><b>+{{ diff.added }}</b><b>−{{ diff.removed }}</b><span
        class="diff-bar"
        :class="{ 'diff-bar-grow': grow }"
        aria-hidden="true"
        data-testid="diff-bar"
        @animationend.self="grow = false"
        @animationcancel.self="grow = false"
      ><span class="diff-bar-added" :style="{ width: `${share * 100}%` }" /></span></span>
      <span v-if="outputLines">{{ outputLines.toLocaleString() }} {{ outputLines === 1 ? 'line' : 'lines' }}</span>
      <span v-else-if="outputSize">{{ outputSize }}</span>
      <span v-if="artifact.cwd" class="operation-cwd">{{ artifact.cwd }}</span>
    </div>
    <!-- A collapsed call shows the last line it wrote; its output is read when it opens. -->
    <p v-if="!expanded && artifact.outputTail" class="artifact-tail m-0! -mt-2 mr-4 mb-3.5 ml-17 truncate font-mono text-3xs text-muted phone:mr-3 phone:mb-3 phone:ml-[53px]" data-testid="artifact-tail">
      {{ artifact.outputTail }}
    </p>
    <!-- The details open and close their height in place. -->
    <Transition name="artifact-reveal" @before-leave="element => (element as HTMLElement).inert = true">
      <div v-if="expanded" class="artifact-reveal">
        <div
          :id="id"
          class="artifact-body pt-0 pr-0 pb-4 min-w-0"
          :class="bare ? 'pl-0' : 'pl-[29px] phone:pl-0'"
        >
          <ul v-if="artifact.files.length" class="artifact-files [list-style:none] mt-2 mb-[15px] p-0 mx-0">
            <li v-for="(file, index) in artifact.files" :key="`${file.path}:${index}`">
              <Icon :name="FileCode" :size="16" /><code>{{ file.path }}</code><span :data-change="file.kind">{{ file.kind }}</span>
            </li>
          </ul>
          <ul v-if="artifact.tasks.length" class="artifact-plan [list-style:none] mt-2 mb-[15px] p-0 mx-0">
            <li v-for="(task, index) in artifact.tasks" :key="index" :class="{ completed: task.completed }">
              <span><Icon v-if="task.completed" :name="Check" :size="13" /></span>{{ task.text }}
            </li>
          </ul>
          <template v-if="artifact.command">
            <ActivityCode
              v-if="artifact.kind === 'command' || commandOpen"
              label="Command"
              :code="artifact.command"
              language="bash"
            />
            <button
              v-if="artifact.kind !== 'command'"
              class="operation-command-toggle flex items-center gap-1.5 border-0 bg-transparent pt-2.5 pb-[3px] text-3xs text-muted cursor-pointer phone:min-h-11 px-0"
              :aria-expanded="commandOpen"
              @click="commandOpen = !commandOpen"
            >
              <Icon :name="Terminal" :size="13" />{{ commandOpen ? 'Hide' : 'Show' }} command
            </button>
          </template>
          <p
            v-if="details.loading.value"
            class="artifact-loading m-0! flex items-center gap-2 py-2 text-2xs text-muted"
            role="status"
            data-testid="artifact-loading"
          >
            <Icon :name="LoaderCircle" class="[animation:activity-spin_1.5s_linear_infinite] [@media(prefers-reduced-motion:_reduce)]:[animation:none]" :size="13" />Loading details…
          </p>
          <p
            v-else-if="details.error.value"
            class="artifact-error m-0! flex flex-wrap items-center gap-2 py-2 text-2xs"
            role="alert"
            data-testid="artifact-error"
          >
            <span class="text-coral">{{ details.error.value }}</span>
            <button class="border-0 bg-transparent px-0 font-semibold text-accent cursor-pointer phone:min-h-11" @click="details.retry()">
              Retry
            </button>
          </p>
          <template v-for="(block, index) in blocks" :key="index">
            <div v-if="artifact.kind === 'read' && block.language === 'markdown'" class="read-preview border border-line rounded-lg mt-3 overflow-hidden">
              <div class="read-preview-tabs flex gap-[5px] bg-surface [border-bottom:1px_solid_light-dark(#dad9e7,_var(--dark-border))] px-2 py-1.5">
                <button :aria-pressed="preview" @click="preview = true">
                  Preview file
                </button><button :aria-pressed="!preview" @click="preview = false">
                  View source
                </button>
              </div>
              <div v-if="preview" class="read-preview-content overflow-visible text-xs leading-[1.8] [scrollbar-width:thin] wrap-anywhere p-[15px]">
                <details v-if="markdownParts(block.code).metadata" class="read-metadata">
                  <summary>File metadata</summary><ActivityCode label="Metadata" :code="markdownParts(block.code).metadata" language="yaml" />
                </details>
                <Markdown :content="markdownParts(block.code).body" />
              </div>
              <ActivityCode
                v-else
                :label="block.label"
                :code="block.code"
                language="markdown"
              />
            </div>
            <ActivityCode
              v-else-if="artifact.verbatim"
              :label="block.label"
              :code="block.code"
              :language="block.language"
            />
            <ActivityContent
              v-else
              :label="block.label"
              :content="block.code"
              :language="block.language"
            />
          </template>
          <p v-if="!blocks.length && !artifact.files.length && !artifact.tasks.length && !details.loading.value && !details.error.value" class="artifact-no-output text-2xs text-muted leading-[1.8]">
            {{ running ? 'Waiting for output…' : 'No output for this step.' }}
          </p>
          <button class="artifact-raw-toggle text-3xs text-muted border-0 bg-transparent cursor-pointer [text-decoration:underline] [text-underline-offset:3px] phone:min-h-11 px-0 py-2" :aria-expanded="raw" @click="raw = !raw">
            {{ raw ? 'Hide' : 'View' }} event details
          </button>
          <ActivityCode
            v-if="raw"
            label="Event details"
            :code="artifact.raw"
            language="json"
          />
        </div>
      </div>
    </Transition>
  </article>
</template>

<style scoped>
.artifact-reveal {
  display: grid;
  grid-template-rows: 1fr;
}
.artifact-reveal > * {
  min-height: 0;
}
.artifact-reveal-enter-active,
.artifact-reveal-leave-active {
  transition: grid-template-rows var(--duration-base) var(--ease-settle), opacity var(--duration-base) var(--ease-settle);
}
.artifact-reveal-enter-active > *,
.artifact-reveal-leave-active > * {
  overflow: hidden;
}
.artifact-reveal-enter-from,
.artifact-reveal-leave-to {
  grid-template-rows: 0fr;
  opacity: 0;
}

/* Added lines in green over removed lines in coral; the counts beside it stay the text. */
.diff-bar {
  display: inline-flex;
  overflow: hidden;
  width: 32px;
  height: 4px;
  border-radius: 999px;
  background: var(--color-coral);
}
.diff-bar-added {
  height: 100%;
  background: var(--color-success);
  transition: width var(--duration-slow) var(--ease-settle);
}
.diff-bar-grow {
  transform-origin: left;
  animation: diff-bar-grow var(--duration-slow) var(--ease-settle) both;
}
@keyframes diff-bar-grow {
  from {
    transform: scaleX(0);
  }
}

@media (prefers-reduced-motion: reduce) {
  .artifact-reveal-enter-active,
  .artifact-reveal-leave-active,
  .diff-bar-added {
    transition: none;
  }
  .diff-bar-grow {
    animation: none;
  }
}
</style>
