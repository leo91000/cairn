<script setup lang="ts">
import { inject } from 'vue'
import { workspaceActionsKey } from '../workspace-actions'

// A link to another page of the workspace: opened from the keyboard, its title takes the focus this link leaves.
defineOptions({ inheritAttrs: false })
defineProps<{ to: string }>()
const actions = inject(workspaceActionsKey, undefined)
</script>

<template>
  <RouterLink v-slot="{ href, navigate }" :to="to" custom>
    <a v-bind="$attrs" :href="href" @click="event => actions ? actions.followWorkspacePage(event, navigate, to) : navigate(event)">
      <slot />
    </a>
  </RouterLink>
</template>
