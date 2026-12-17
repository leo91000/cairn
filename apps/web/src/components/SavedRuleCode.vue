<script setup lang="ts">
import type { HookRuleDefinition } from '../../../../packages/contracts/generated/typescript/HookRuleDefinition'
import { computed } from 'vue'
import { highlight } from '../highlight-core'
import { displayRuleCode, generatedSourceNotice, savedDefinition } from '../rule-code'

const props = defineProps<{ definition: HookRuleDefinition }>()
const sourceHtml = computed(() => highlight(displayRuleCode(props.definition), 'javascript'))
const saved = computed(() => savedDefinition(props.definition))
const compiledHtml = computed(() => highlight(saved.value.json, 'json'))
</script>

<template>
  <div class="grid min-w-0 gap-3">
    <p v-if="definition.code == null" class="text-sm text-muted">
      {{ generatedSourceNotice }}
    </p>
    <pre class="overflow-auto [tab-size:2]" v-html="sourceHtml" />
    <details v-if="definition.code != null">
      <summary class="cursor-pointer text-sm font-semibold">
        Saved compiled rule
      </summary>
      <p v-if="saved.unsafe" class="mt-3 text-sm text-muted">
        Large integers may be rounded in this view. For exact values, read the version through the structured API with a lossless JSON parser.
      </p>
      <pre class="mt-3 overflow-auto text-xs" v-html="compiledHtml" />
    </details>
  </div>
</template>
