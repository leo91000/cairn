<script setup lang="ts">
import type { HookRuleOverlap } from '../../../../packages/contracts/generated/typescript/HookRuleOverlap'

import { analytics } from '../analytics'

defineProps<{ overlap: HookRuleOverlap, repeated?: boolean, checkOnly?: boolean }>()
</script>

<template>
  <p class="m-0! rounded-xl bg-soft px-3 py-2 text-sm" role="note">
    <span v-if="repeated">The same conversation is still working after three consecutive overlaps.</span>
    <span v-else-if="checkOnly">No launch. A conversation started by this rule was still working.</span>
    <span v-else>Launch skipped because a conversation started by this rule was still working.</span>
    <RouterLink
      v-if="overlap.conversationId"
      :to="`/chats/${encodeURIComponent(overlap.conversationId)}`"
      class="ms-1 font-semibold text-accent underline"
      @click="analytics.track('rule_overlap_opened', { repeated: !!repeated })"
    >
      View working conversation
    </RouterLink>
  </p>
</template>
