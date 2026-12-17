<script setup lang="ts">
import type { HookRuleDefinition } from '../../../../packages/contracts/generated/typescript/HookRuleDefinition'
import { computed } from 'vue'
import { displayRuleCode, generatedSourceNotice, savedDefinition } from '../rule-code'

const props = defineProps<{ definition: HookRuleDefinition }>()
const saved = computed(() => savedDefinition(props.definition))
</script>

<template>
  <div class="grid min-w-0 gap-3">
    <p v-if="definition.code == null" class="text-sm text-muted">
      {{ generatedSourceNotice }}
    </p>
    <pre class="overflow-auto">{{ displayRuleCode(definition) }}</pre>
    <details v-if="definition.code != null">
      <summary class="cursor-pointer text-sm font-semibold">
        {{ definition.handler ? 'Saved settings' : 'Saved compiled rule' }}
      </summary>
      <p v-if="saved.unsafe" class="mt-3 text-sm text-muted">
        Large integers may be rounded in this view. For exact values, read the version through the structured API with a lossless JSON parser.
      </p>
      <pre class="mt-3 overflow-auto text-xs">{{ saved.json }}</pre>
    </details>
  </div>
</template>
