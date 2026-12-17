<script setup lang="ts">
import type { HookRuleDefinition } from '../../../../packages/contracts/generated/typescript/HookRuleDefinition'
import { displayRuleCode, savedDefinition } from '../rule-code'

defineProps<{ definition: HookRuleDefinition }>()
</script>

<template>
  <div class="grid min-w-0 gap-3">
    <pre class="overflow-auto">{{ displayRuleCode(definition) }}</pre>
    <details v-if="definition.code != null">
      <summary class="cursor-pointer text-sm font-semibold">
        Saved compiled rule
      </summary>
      <pre class="mt-3 overflow-auto text-xs">{{ savedDefinition(definition) }}</pre>
    </details>
  </div>
</template>
