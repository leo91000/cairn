<script setup lang="ts">
import type { HookRuleDefinition } from '../../../../packages/contracts/generated/typescript/HookRuleDefinition'
import { computed } from 'vue'
import { highlight } from '../highlight-core'
import { displayRuleCode, generatedSourceNotice, savedDefinition } from '../rule-code'
import UiHelp from './UiHelp.vue'

const props = defineProps<{ definition: HookRuleDefinition }>()
const source = computed(() => displayRuleCode(props.definition))
// HTML parsing drops nulls and normalizes carriage returns. Keep these sources
// in a plain text node so copying a saved version preserves every character.
const sourceHtml = computed(() => source.value.includes('\0') || source.value.includes('\r')
  ? null
  : highlight(source.value, 'javascript'))
const saved = computed(() => savedDefinition(props.definition))
const compiledHtml = computed(() => highlight(saved.value.json, 'json'))
</script>

<template>
  <div class="grid min-w-0 gap-3">
    <p v-if="definition.code == null" class="text-sm text-muted">
      {{ generatedSourceNotice }}
    </p>
    <pre v-if="sourceHtml == null" class="overflow-auto [tab-size:2]">{{ source }}</pre>
    <pre v-else class="overflow-auto [tab-size:2]" v-html="sourceHtml" />
    <details v-if="definition.code != null">
      <summary class="cursor-pointer text-sm font-semibold">
        {{ definition.handler ? 'Saved settings' : 'Saved compiled rule' }}
      </summary>
      <div v-if="saved.unsafe" class="mt-3 flex items-center gap-1">
        <p class="text-sm text-muted">
          Large integers may be rounded here.
        </p>
        <UiHelp about="Large integers" text="Large integers may be rounded in this view. For exact values, read the version through the structured API with a lossless JSON parser." />
      </div>
      <pre class="mt-3 overflow-auto text-xs" v-html="compiledHtml" />
    </details>
  </div>
</template>
