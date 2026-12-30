<script setup lang="ts">
import type { Chat } from '../../../../packages/contracts/chats'
import type { GithubLink } from '../../../../packages/contracts/generated/typescript/GithubLink'
import { computed, ref, watch } from 'vue'
import { analytics } from '../analytics'
import {
  githubChoices,
  githubEventNames,
  githubKey,
  githubTarget,
} from '../github-follow'
import {
  Bell,
  Bot,
  Link,
  RefreshCw,
} from '../icons'
import { useGithubLinks } from '../use-github-links'
import GithubItem from './GithubItem.vue'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{ chat: Chat, canWait: boolean }>()
const emit = defineEmits<{ close: [] }>()
const chatId = props.chat.id
const followsPlan = computed(() => {
  const turn = props.chat.execution?.chatExecution
  return turn?.plan || (turn?.operation === 'compact' && turn.afterPlan)
})
const {
  result,
  error,
  busy,
  refreshing,
  load,
  change,
} = useGithubLinks({ chatId })
const projectId = ref(props.chat.projectId ?? '')
const selectedProject = computed(() => result.value?.projects.find(project => project.projectId === projectId.value))
const kind = ref('pull')
const number = ref<number>()
const editor = ref<{
  key: string
  revision: string
  action: 'remind' | 'wait' | 'unlink'
  headSha?: string
}>()
const events = ref<string[]>([])
const timeoutSeconds = ref(3600)

analytics.track('github_links_opened', { surface: 'conversation' })
watch(result, (next) => {
  if (!next)
    return
  if (!next.projects.some(project => project.projectId === projectId.value))
    projectId.value = next.projects[0]?.projectId ?? ''
  if (editor.value && !next.links.some(item => githubKey(item) === editor.value?.key))
    editor.value = undefined
})

watch([projectId, () => selectedProject.value?.repository.toLowerCase()], () => {
  number.value = undefined
})

function projectSuffix(project: { repository: string, projectId: string }) {
  const others = [...(result.value?.projects ?? []), ...(result.value?.links ?? [])]
  return others.some(other => other.repository.toLowerCase() === project.repository.toLowerCase() && other.projectId !== project.projectId)
    ? ` · ${project.projectId.slice(0, 8)}`
    : ''
}

const duplicate = computed(() => result.value?.links.some(item => item.number === number.value
  && item.projectId === projectId.value
  && item.repository.toLowerCase() === selectedProject.value?.repository.toLowerCase()))

async function add() {
  const project = selectedProject.value
  if (!project || !number.value || duplicate.value)
    return
  if (await change({
    action: 'link',
    chatId,
    projectId: project.projectId,
    repository: project.repository,
    kind: kind.value,
    number: number.value,
  })) {
    number.value = undefined
  }
}

function edit(item: GithubLink, action: 'remind' | 'wait' | 'unlink') {
  editor.value = {
    key: githubKey(item),
    revision: props.chat.revision,
    action,
    headSha: item.headSha,
  }
  events.value = [...item.events]
  error.value = ''
}

function available(item: GithubLink) {
  return !!item.observedAt && !item.unavailable && !refreshing.value.has(githubKey(item))
    && (item.kind === 'issue' || item.status === 'open')
}

function waitAllowed(item: GithubLink) {
  return props.canWait && !followsPlan.value && available(item) && (item.kind === 'issue' || /^[a-f0-9]{40}$/i.test(item.headSha ?? ''))
}

function canSave(item: GithubLink) {
  const draft = editor.value
  if (busy.value || !draft || draft.key !== githubKey(item))
    return false
  if (draft.action === 'wait')
    return waitAllowed(item) && draft.revision === props.chat.revision && draft.headSha === item.headSha && events.value.length > 0
  if (draft.action === 'remind')
    return events.value.length > 0 ? available(item) : item.events.length > 0
  return true
}

async function save(item: GithubLink) {
  const draft = editor.value
  if (!draft || !canSave(item))
    return
  const { action, headSha } = draft

  const saved = await change({
    ...githubTarget(item),
    action,
    ...(action === 'unlink' ? {} : { events: events.value }),
    ...(action === 'wait' ? { headSha, expectedRevision: draft.revision, timeoutSeconds: timeoutSeconds.value } : {}),
  })
  if (saved) {
    editor.value = undefined
    if (action === 'wait')
      emit('close')
  }
}
</script>

<template>
  <Modal title="GitHub links" sheet @close="!busy && emit('close')">
    <div class="grid min-w-0 gap-4 p-6 text-sm phone:p-4">
      <div v-if="error" role="alert" class="flex flex-wrap items-center gap-2 text-danger">
        <span class="min-w-0 flex-1 wrap-anywhere">{{ error }}</span>
        <UiButton size="small" :disabled="busy" @click="load">
          Reload links
        </UiButton>
      </div>
      <p v-else-if="!result" role="status" class="text-muted">
        Loading GitHub links…
      </p>
      <form v-if="result?.projects.length" class="grid min-w-0 gap-3" @submit.prevent="add">
        <label>Repository
          <select v-model="projectId" required :disabled="busy">
            <option v-for="project in result.projects" :key="project.projectId" :value="project.projectId">
              {{ project.repository }}{{ projectSuffix(project) }}
            </option>
          </select>
        </label>
        <div class="flex flex-wrap items-end gap-2">
          <label class="min-w-32 flex-1">Type
            <select v-model="kind" :disabled="busy">
              <option value="pull">Pull request</option>
              <option value="issue">Issue</option>
            </select>
          </label>
          <label class="min-w-20 flex-1">Number
            <input
              v-model.number="number"
              type="number"
              min="1"
              max="2147483647"
              required
              :disabled="busy"
            >
          </label>
          <UiButton variant="primary" type="submit" :disabled="busy || duplicate || !number">
            <Icon :name="Link" :size="16" />Link
          </UiButton>
        </div>
        <p v-if="duplicate" class="text-muted">
          Already linked to this conversation.
        </p>
      </form>
      <p v-else-if="result" class="text-muted">
        No GitHub project is available. The agent needs access to a GitHub account and project.
      </p>
      <article
        v-for="item in result?.links"
        :key="githubKey(item)"
        class="grid min-w-0 gap-3 border-t border-line pt-4"
        :aria-label="`${item.repository} #${item.number}`"
      >
        <GithubItem :item="item" :refreshing="refreshing.has(githubKey(item))" />
        <p v-if="projectSuffix(item)" class="text-xs text-muted">
          Project{{ projectSuffix(item) }}
        </p>
        <p v-if="item.events.length" class="text-xs text-muted">
          Your reminders · {{ githubEventNames(item.events) }}
        </p>
        <form v-if="editor?.key === githubKey(item)" class="grid min-w-0 gap-3 rounded-xl bg-soft p-3" @submit.prevent="save(item)">
          <p v-if="editor.action === 'unlink'">
            Remove this link for everyone? This clears all its reminders and cancels any agent wait scheduled here for this item.
          </p>
          <template v-else>
            <fieldset :disabled="busy">
              <legend class="font-semibold text-ink">
                {{ editor.action === 'wait' ? 'Resume the agent once' : 'Remind me in the Fil' }}
              </legend>
              <div class="grid grid-cols-2 gap-x-3 phone:grid-cols-1">
                <label v-for="[key, label] in githubChoices(item.kind)" :key="key" class="min-h-9 flex-row items-center text-ink">
                  <input
                    v-model="events"
                    type="checkbox"
                    class="size-4 shrink-0 accent-accent"
                    :value="key"
                  >
                  {{ label }}
                </label>
              </div>
            </fieldset>
            <template v-if="editor.action === 'wait'">
              <label>Deadline in seconds (1–86,400)
                <input
                  v-model.number="timeoutSeconds"
                  type="number"
                  min="1"
                  max="86400"
                  required
                  :disabled="busy"
                >
              </label>
              <p v-if="editor.revision !== chat.revision" role="alert" class="text-danger">
                The conversation changed. Cancel and review the current turn before scheduling.
              </p>
              <p v-else-if="editor.headSha !== item.headSha" role="alert" class="text-danger">
                The PR changed. Cancel and review the new commit first.
              </p>
              <p v-else-if="!waitAllowed(item)" class="text-muted">
                Waits need a current result and a successful, idle conversation with no scheduled wait.
              </p>
              <p v-else class="text-xs text-muted">
                The agent resumes on a match or at the deadline, within the existing task.
                <template v-if="item.kind === 'pull'">
                  A push, closure or merge ends the wait on {{ editor.headSha?.slice(0, 8) }}.
                </template>
                A new message or Stop cancels it.
              </p>
            </template>
            <p v-else class="text-xs text-muted">
              Only you see reminders. They follow new commits and leave the agent idle. Clear all options to turn them off.
            </p>
          </template>
          <div class="flex flex-wrap gap-2">
            <UiButton
              type="submit"
              size="small"
              :variant="editor.action === 'unlink' ? 'danger' : 'primary'"
              :disabled="!canSave(item)"
            >
              {{ editor.action === 'unlink' ? 'Remove link' : editor.action === 'wait' ? 'Schedule agent' : events.length || !item.events.length ? 'Save reminders' : 'Turn off reminders' }}
            </UiButton>
            <UiButton size="small" :disabled="busy" @click="editor = undefined">
              Cancel
            </UiButton>
          </div>
        </form>
        <div v-else class="flex flex-wrap items-center gap-2">
          <UiButton
            v-if="item.alerts.length"
            size="small"
            :disabled="busy"
            @click="change({ ...githubTarget(item), action: 'ack' })"
          >
            Dismiss reminders
          </UiButton>
          <UiButton size="small" :disabled="busy || (!available(item) && !item.events.length)" @click="edit(item, 'remind')">
            <Icon :name="Bell" :size="15" />{{ item.events.length ? 'Edit reminders' : 'Remind me' }}
          </UiButton>
          <UiButton size="small" :disabled="busy || !waitAllowed(item)" @click="edit(item, 'wait')">
            <Icon :name="Bot" :size="15" />Resume agent
          </UiButton>
          <UiButton size="small" :disabled="busy || refreshing.has(githubKey(item))" @click="change({ ...githubTarget(item), action: 'refresh' })">
            <Icon :name="RefreshCw" :size="14" />Refresh
          </UiButton>
          <button
            type="button"
            class="min-h-9 px-1 text-xs text-muted hover:text-danger"
            :disabled="busy"
            @click="edit(item, 'unlink')"
          >
            Unlink
          </button>
        </div>
      </article>
      <p v-if="result?.links.length && followsPlan" class="text-xs text-muted">
        After a Plan turn, complete a turn outside Plan mode before scheduling the agent. Personal reminders are still available.
      </p>
      <p v-else-if="result?.links.length && !canWait" class="text-xs text-muted">
        The agent can wait after a successful turn, when the queue is empty, the conversation is active and no wait is scheduled.
      </p>
    </div>
  </Modal>
</template>
