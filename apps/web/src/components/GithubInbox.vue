<script setup lang="ts">
import type { GithubLink } from '../../../../packages/contracts/generated/typescript/GithubLink'
import { computed, ref, shallowRef } from 'vue'
import { listGithubLinks } from '../../../../packages/contracts/generated/listGithubLinks'
import { analytics } from '../analytics'
import { api } from '../api'
import { chatList } from '../chat-list'
import { githubKey, githubLookup } from '../github-follow'
import { BellRing, GitBranch, Search } from '../icons'
import { useGithubLinks } from '../use-github-links'
import { chatPath } from '../workspace-links'
import GithubItem from './GithubItem.vue'
import Icon from './Icon.vue'
import Modal from './Modal.vue'
import UiButton from './UiButton.vue'

const open = ref(false)
const {
  result,
  error,
  busy,
  change,
  load,
} = useGithubLinks({ alertsOnly: true })
const alerts = computed(() => result.value?.links ?? [])
const chats = computed(() => new Map(chatList.value.map(chat => [chat.id, chat])))
const query = ref('')
const matches = shallowRef<GithubLink[]>()
const searchError = ref('')
const searching = ref(false)
let request = 0

function show() {
  open.value = true
  analytics.track('github_links_opened', { surface: 'fil' })
  void load()
}

function reset() {
  request++
  matches.value = undefined
  searchError.value = ''
  searching.value = false
}

function close() {
  query.value = ''
  reset()
  open.value = false
}

async function search() {
  reset()
  const lookup = githubLookup(query.value)
  if (!lookup) {
    searchError.value = 'Enter owner/repository#number or a GitHub pull request or issue URL.'
    return
  }

  const id = request
  searching.value = true
  try {
    const next = await listGithubLinks(api, lookup)
    if (request === id)
      matches.value = next.links
  }
  catch (e) {
    if (request === id)
      searchError.value = (e as Error).message
  }
  finally {
    if (request === id)
      searching.value = false
  }
}

function dismiss({
  chatId,
  kind,
  number,
  projectId,
}: GithubLink) {
  void change({
    action: 'ack',
    chatId,
    kind,
    number,
    projectId,
  })
}
</script>

<template>
  <button
    type="button"
    aria-haspopup="dialog"
    aria-label="GitHub reminders and search"
    :aria-description="alerts.length ? `${alerts.length} links need attention` : undefined"
    data-responsive-nav="fil-github"
    class="ml-auto flex h-7 shrink-0 items-center gap-1 rounded-full px-2 text-xs font-medium hover:bg-table-hover phone:h-9"
    :class="alerts.length ? 'bg-soft text-accent' : 'text-muted'"
    @click="show"
  >
    <Icon :name="alerts.length ? BellRing : GitBranch" :size="14" />GitHub
    <span v-if="alerts.length" class="tabular-nums">{{ alerts.length }}</span>
  </button>
  <Modal
    v-if="open"
    title="GitHub reminders and search"
    sheet
    @close="close"
  >
    <div class="grid min-w-0 gap-4 p-6 text-sm phone:p-4">
      <form class="flex items-end gap-2" @submit.prevent="search">
        <label class="flex-1">Find linked conversations
          <input
            v-model="query"
            type="search"
            placeholder="owner/repo#42 or GitHub URL"
            required
            @input="reset"
          >
        </label>
        <UiButton variant="primary" type="submit" :disabled="!query.trim() || searching">
          <Icon :name="Search" :size="15" />Find
        </UiButton>
      </form>
      <p v-if="searchError" role="alert" class="wrap-anywhere text-danger">
        {{ searchError }}
      </p>
      <div class="flex flex-wrap items-center justify-between gap-2">
        <h3 class="font-semibold">
          {{ matches ? 'Linked conversations' : 'Your reminders' }}
        </h3>
        <UiButton v-if="matches" size="small" @click="reset(); query = ''">
          Show reminders
        </UiButton>
      </div>
      <p v-if="!matches && error" role="alert" class="wrap-anywhere text-danger">
        {{ error }}
      </p>
      <p v-else-if="matches ? !matches.length : result && !alerts.length" class="text-muted">
        {{ matches ? 'No conversations found for this item.' : 'No reminders. Open GitHub links in a conversation panel to follow a PR or issue.' }}
      </p>
      <article v-for="item in matches ?? alerts" :key="githubKey(item)" class="grid min-w-0 gap-2 border-t border-line pt-4">
        <GithubItem :item="item" />
        <div class="flex flex-wrap items-center gap-3">
          <RouterLink
            :to="chatPath(chats.get(item.chatId) ?? { id: item.chatId })"
            class="min-w-0 flex-1 wrap-anywhere font-semibold text-accent hover:underline"
            @click="close"
          >
            {{ chats.get(item.chatId)?.title || 'Open conversation' }}
          </RouterLink>
          <UiButton
            v-if="!matches"
            size="small"
            :disabled="busy"
            @click="dismiss(item)"
          >
            Dismiss
          </UiButton>
        </div>
      </article>
    </div>
  </Modal>
</template>
