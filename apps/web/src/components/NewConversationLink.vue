<script setup lang="ts">
import type { LocationQueryRaw } from 'vue-router'
import { inject } from 'vue'
import { workspaceActionsKey } from '../workspace-actions'

defineOptions({ inheritAttrs: false })
defineProps<{ query?: LocationQueryRaw }>()
const actions = inject(workspaceActionsKey, undefined)
</script>

<template>
  <RouterLink v-slot="{ href, navigate }" :to="{ path: '/chats', query }" custom>
    <a v-bind="$attrs" :href="href" @click="event => actions ? actions.followNewConversation(event, query) : navigate(event)">
      <slot />
    </a>
  </RouterLink>
</template>
