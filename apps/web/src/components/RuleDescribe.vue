<script setup lang="ts">
import { inject, ref } from 'vue'
import { MAIN_AGENT_ID } from '../../../../packages/contracts/constants'
import { canStartChatAs, state } from '../api'
import { Send } from '../icons'
import { workspaceActionsKey } from '../workspace-actions'
import AgentAvatar from './AgentAvatar.vue'
import Icon from './Icon.vue'

// Words for the main agent, which writes rules: they open a conversation, ready to be sent.
const props = defineProps<{ label: string, placeholder: string, prompt: (words: string) => string }>()
const actions = inject(workspaceActionsKey, undefined)
const words = ref('')
const field = ref<HTMLInputElement>()
const agent = () => state.agents.find(entry => entry.id === MAIN_AGENT_ID)

function submit() {
  const text = words.value.trim()
  if (text)
    actions?.startConversationWith(props.prompt(text), field.value ?? null, { agent: MAIN_AGENT_ID })
}
</script>

<template>
  <form
    v-if="actions && agent() && canStartChatAs(MAIN_AGENT_ID)"
    class="mx-auto flex h-13 w-full max-w-140 items-center gap-3 rounded-full border border-line bg-surface p-1.5 pl-2 shadow-lift focus-within:border-focus-ring"
    @submit.prevent="submit"
  >
    <AgentAvatar :name="agent()!.name" :identity="MAIN_AGENT_ID" :size="34" />
    <input
      ref="field"
      v-model="words"
      class="min-w-0 flex-1 border-0! bg-transparent! p-0! text-[15px]! shadow-none! outline-none! phone:text-[16px]!"
      :aria-label="label"
      :placeholder="placeholder"
      autocomplete="off"
    >
    <button
      type="submit"
      class="press grid size-10 shrink-0 place-items-center rounded-full bg-primary text-on-primary hover:bg-primary-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent disabled:opacity-45"
      :aria-label="`Give this to ${agent()!.name}`"
      :disabled="!words.trim()"
    >
      <Icon :name="Send" :size="18" />
    </button>
  </form>
</template>
