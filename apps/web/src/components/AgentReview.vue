<script setup lang="ts">
import type { ChipTone, DelegationEffect, ReviewLine } from '../agent-access'
import { computed, ref } from 'vue'
import AccessChip from './AccessChip.vue'
import Modal from './Modal.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

// What saving grants, takes away or suspends, confirmed before the agent is saved.
const props = defineProps<{
  lines: ReviewLine[]
  delegations: DelegationEffect[]
  administration: boolean
  busy: boolean
  error: string
}>()
const emit = defineEmits<{ close: [], confirm: [reapprove: string[]] }>()
// Reapproval is the default only for what this edit suspends: a delegation already suspended by an
// earlier change must not be reapproved unchecked, and one that cannot be reapproved stops.
const reapprove = ref(props.delegations.filter(item => item.suspended && !item.blocked && !item.alreadySuspended).map(item => item.id))
const kinds: Record<ReviewLine['kind'], [ChipTone, string]> = {
  power: ['power', 'Power'],
  secret: ['granted', 'Access'],
  reduction: ['unavailable', 'Reduction'],
  audience: ['none', 'Recipients'],
}
// Who receives the new rights stays in view above the changes.
const audience = computed(() => props.lines.filter(line => line.kind === 'audience'))
const changes = computed(() => props.lines.filter(line => line.kind !== 'audience'))
</script>

<template>
  <Modal title="Review before saving" @close="!busy && emit('close')">
    <div class="grid gap-4 px-6.5 py-6 phone:p-5">
      <p v-if="administration" class="text-sm leading-relaxed text-muted">
        Check the rights other people can exercise through this agent. Only the owner can ask it to administer agents.
      </p>
      <p v-else class="text-sm leading-relaxed text-muted">
        Anyone who can use this agent can exercise its permissions through it. Check these changes for everyone who can use it.
      </p>
      <section
        v-for="line in audience"
        :key="line.text"
        class="grid gap-1.5 rounded-lg border border-line bg-inset px-3.5 py-3 text-sm leading-relaxed"
        aria-label="Who receives these rights"
      >
        <AccessChip :tone="kinds.audience[0]" class="justify-self-start">
          {{ kinds.audience[1] }}
        </AccessChip>
        <span class="min-w-0 [overflow-wrap:anywhere]">{{ line.text }}</span>
      </section>
      <ul class="grid gap-3">
        <li v-for="line in changes" :key="line.text" class="flex min-w-0 items-start gap-2.5 text-sm leading-relaxed">
          <AccessChip :tone="kinds[line.kind][0]" class="mt-0.5">
            {{ kinds[line.kind][1] }}
          </AccessChip>
          <div v-if="line.title" class="grid min-w-0 flex-1 gap-0.5">
            <strong class="font-semibold [overflow-wrap:anywhere]">{{ line.title }}</strong>
            <span class="[overflow-wrap:anywhere]">{{ line.change }}</span>
            <details v-if="line.details?.length" class="text-xs text-muted">
              <summary class="w-fit cursor-pointer py-1 font-medium text-ink">
                Details
              </summary>
              <ul class="grid list-disc gap-1 pl-4">
                <li v-for="detail in line.details" :key="detail" class="[overflow-wrap:anywhere]">
                  {{ detail }}
                </li>
              </ul>
            </details>
          </div>
          <span v-else class="min-w-0 flex-1 [overflow-wrap:anywhere]">{{ line.text }}</span>
        </li>
      </ul>
      <fieldset v-if="delegations.length" class="grid gap-2.5 border-t border-line pt-4">
        <legend class="mb-1 text-xs font-semibold">
          External effect
        </legend>
        <template v-for="delegation in delegations" :key="delegation.id">
          <p v-if="delegation.blocked" class="rounded-lg bg-warning-surface px-3.5 py-2.5 text-xs leading-relaxed text-warning">
            {{ delegation.name }} cannot answer as this agent with the new access: {{ delegation.blocked }} The bot will stop until you change it on its instance.
          </p>
          <label v-else class="flex flex-row! items-start gap-2.5! text-sm font-normal! text-ink!">
            <input
              v-model="reapprove"
              type="checkbox"
              class="mt-1 size-4 w-4!"
              :value="delegation.id"
            >
            <span>Reapprove the new access for {{ delegation.name }}<small v-if="delegation.alreadySuspended" class="block text-2xs">Already suspended by an earlier change. Reapprove only after checking its current access.</small><small v-else class="block text-2xs">Unchecked, the bot stops answering until it is reapproved on its instance.</small></span>
          </label>
        </template>
      </fieldset>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
    </div>
    <footer class="modal-actions sticky bottom-0 flex justify-end gap-2.5 border-t border-line bg-surface px-6.5 py-4.5 phone:flex-wrap phone:px-5 phone:py-4">
      <UiButton :disabled="busy" @click="emit('close')">
        Back to editing
      </UiButton>
      <UiButton variant="primary" :disabled="busy" @click="emit('confirm', reapprove)">
        {{ busy ? 'Saving…' : 'Save' }}
      </UiButton>
    </footer>
  </Modal>
</template>
