<script setup lang="ts">
import type { ConversationExecution } from '../../../../packages/contracts/contracts'
import { computed, ref, watchEffect } from 'vue'
import Modal from './Modal.vue'

const props = defineProps<{
  execution: ConversationExecution
  returnFocus?: HTMLElement | (() => HTMLElement | undefined)
}>()
const emit = defineEmits<{ close: [] }>()

function formatTimestamp(ms: number | null | undefined) {
  return ms ? new Date(ms).toLocaleString() : '—'
}

const now = ref(Date.now())
watchEffect((onCleanup) => {
  if (!props.execution.startedAt || props.execution.finishedAt != null)
    return

  now.value = Date.now()
  const timer = setInterval(() => now.value = Date.now(), 1000)
  onCleanup(() => clearInterval(timer))
})

const duration = computed(() => {
  const { startedAt, finishedAt } = props.execution
  if (!startedAt)
    return '—'
  const totalSeconds = Math.max(0, Math.round(((finishedAt ?? now.value) - startedAt) / 1000))
  const hours = Math.floor(totalSeconds / 3600)
  const minutes = Math.floor((totalSeconds % 3600) / 60)
  const seconds = totalSeconds % 60
  if (hours)
    return `${hours}h ${minutes}m ${seconds}s`
  if (minutes)
    return `${minutes}m ${seconds}s`
  return `${seconds}s`
})

const revisions = computed(() =>
  props.execution.workspaces
    .filter(workspace => workspace.revision)
    .map(workspace => ({
      id: workspace.projectId,
      name: props.execution.snapshot?.projects.find(project => project.id === workspace.projectId)?.name ?? workspace.projectId,
      revision: workspace.revision!.slice(0, 12),
      fullRevision: workspace.revision!,
    })),
)

const skills = computed(() =>
  (props.execution.snapshot?.skills ?? []).map(skill => skill.name).filter(Boolean),
)

const accessSummary = computed(() => {
  const agent = props.execution.snapshot?.agent
  if (!agent)
    return props.execution.isolated ? 'Isolated workspace' : ''
  const parts: string[] = [agent.access.sandbox]
  if (props.execution.isolated)
    parts.push('isolated')
  if (agent.timeoutMinutes)
    parts.push(`${agent.timeoutMinutes} min timeout`)
  return parts.filter(Boolean).join(' · ')
})

const usageEntries = computed(() =>
  Object.entries(props.execution.usage ?? {})
    .filter(([, value]) => typeof value === 'number' && value > 0)
    .map(([key, value]) => ({
      label: key.replaceAll(/[_-]/g, ' '),
      value: value.toLocaleString('en-US'),
    })),
)
</script>

<template>
  <Modal
    title="Technical details"
    sheet
    :return-focus="returnFocus"
    @close="emit('close')"
  >
    <div class="px-5 pb-5">
      <dl class="tech-rows m-0 text-sm">
        <div v-if="execution.accountName">
          <dt>Account</dt>
          <dd class="truncate">
            {{ execution.accountName }}
          </dd>
        </div>
        <div>
          <dt>Duration</dt>
          <dd class="tabular-nums">
            {{ duration }}
          </dd>
        </div>
        <div>
          <dt>Created</dt>
          <dd class="tabular-nums">
            {{ formatTimestamp(execution.createdAt) }}
          </dd>
        </div>
        <div v-if="execution.startedAt">
          <dt>Started</dt>
          <dd class="tabular-nums">
            {{ formatTimestamp(execution.startedAt) }}
          </dd>
        </div>
        <div v-if="execution.finishedAt">
          <dt>Finished</dt>
          <dd class="tabular-nums">
            {{ formatTimestamp(execution.finishedAt) }}
          </dd>
        </div>
        <div v-if="accessSummary">
          <dt>Execution</dt>
          <dd>{{ accessSummary }}</dd>
        </div>
        <div v-if="revisions.length">
          <dt>{{ revisions.length === 1 ? 'Starting commit' : 'Starting commits' }}</dt>
          <dd class="flex flex-col items-end gap-1">
            <span
              v-for="item in revisions"
              :key="item.id"
              class="font-mono text-xs"
              :title="item.fullRevision"
            >
              <template v-if="revisions.length > 1">{{ item.name }} · </template>{{ item.revision }}
            </span>
          </dd>
        </div>
        <div v-if="skills.length">
          <dt>Frozen skills</dt>
          <dd class="flex flex-wrap justify-end gap-1.5">
            <span
              v-for="name in skills"
              :key="name"
              class="rounded-full bg-hover px-2 py-0.5 text-xs text-ink"
            >{{ name }}</span>
          </dd>
        </div>
        <div v-if="usageEntries.length">
          <dt>Usage</dt>
          <dd class="flex flex-col items-end gap-0.5 text-xs tabular-nums">
            <span v-for="entry in usageEntries" :key="entry.label">
              {{ entry.label }}: {{ entry.value }}
            </span>
          </dd>
        </div>
        <div v-if="execution.workspace">
          <dt>Workspace</dt>
          <dd class="break-all font-mono text-xs">
            {{ execution.workspace }}
          </dd>
        </div>
        <div>
          <dt>Conversation ID</dt>
          <dd class="break-all font-mono text-xs">
            {{ execution.chatId }}
          </dd>
        </div>
        <div v-if="execution.sessionId">
          <dt>Session ID</dt>
          <dd class="break-all font-mono text-xs">
            {{ execution.sessionId }}
          </dd>
        </div>
      </dl>
    </div>
  </Modal>
</template>

<style scoped>
.tech-rows > div {
  display: flex;
  min-height: 44px;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  border-bottom: 1px solid var(--color-line);
  padding-block: 8px;
}
.tech-rows > div:last-child {
  border-bottom: 0;
}
.tech-rows dt {
  flex-shrink: 0;
  color: var(--color-muted);
}
.tech-rows dd {
  margin: 0;
  min-width: 0;
  text-align: right;
  color: var(--color-ink);
}
</style>
