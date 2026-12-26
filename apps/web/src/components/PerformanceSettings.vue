<script setup lang="ts">
import type { ClientPerformanceRuntime } from '../client-performance-runtime'
import { computed, ref } from 'vue'
import { analytics } from '../analytics'
import SettingsRow from './SettingsRow.vue'
import SettingsSection from './SettingsSection.vue'
import UiButton from './UiButton.vue'
import UiSwitch from './UiSwitch.vue'

const props = defineProps<{ performance: ClientPerformanceRuntime, embedded?: boolean }>()
const report = ref(props.performance.snapshot())
const status = ref('')
const enabled = computed({ get: () => props.performance.enabled.value, set: value => props.performance.setEnabled(value) })
const analyticsEnabled = computed({ get: () => analytics.enabled.value, set: value => analytics.setEnabled(value) })
const serialized = computed(() => JSON.stringify(report.value, null, 2))
const canShare = typeof navigator.share === 'function'

function refresh() {
  report.value = props.performance.snapshot()
  status.value = ''
}

function reset() {
  props.performance.clear()
  refresh()
}

async function copy() {
  try {
    await navigator.clipboard.writeText(serialized.value)
    status.value = 'Report copied.'
  }
  catch { status.value = 'Copy unavailable. You can select the report below.' }
}

async function share() {
  try {
    await navigator.share({ title: 'Cairn performance report', text: serialized.value })
  }
  catch { /* Cancellation leaves the report available. */ }
}
</script>

<template>
  <div class="grid min-w-0 grid-cols-1 gap-8">
    <SettingsSection title="Performance diagnostics" label="Performance diagnostics" :bare="!embedded">
      <SettingsRow>
        <template #label>
          <p class="cursor-pointer text-sm font-semibold text-ink" @click="enabled = !enabled">
            Send performance diagnostics
          </p>
        </template>
        <template #detail>
          <p class="mt-0.5 text-[13px] leading-relaxed text-muted">
            Help identify slow screens and requests. Reports contain durations, fixed screen categories,
            connection type and this web build. They exclude messages, URLs, account details and device identifiers.
            Reports are private to your Cairn account and expire after 14 days.
          </p>
        </template>
        <UiSwitch v-model="enabled" label="Send performance diagnostics" class="self-start" />
      </SettingsRow>
      <div class="border-t border-line py-4">
        <p class="text-[13px] leading-relaxed text-muted">
          Local measurements continue when sending is off. API times include connection recovery;
          browser responsiveness measures event-loop delays and long tasks where supported, rather than display frames.
          Measurements pause in the background. Reset starts a new local report; it does not delete reports already sent.
        </p>
        <div class="mt-3.5 flex flex-wrap gap-2">
          <UiButton size="small" class="rounded-full" @click="refresh">
            Refresh report
          </UiButton>
          <UiButton size="small" class="rounded-full" @click="reset">
            Reset local report
          </UiButton>
          <UiButton
            size="small"
            class="rounded-full"
            :disabled="!report"
            @click="copy"
          >
            Copy report
          </UiButton>
          <UiButton
            v-if="canShare"
            size="small"
            class="rounded-full"
            :disabled="!report"
            @click="share"
          >
            Share report
          </UiButton>
        </div>
        <p v-if="status" role="status" class="mt-3 text-[13px] text-muted">
          {{ status }}
        </p>
        <details v-if="report" class="mt-3.5">
          <summary class="cursor-pointer rounded-lg py-1 text-[13px] font-medium text-muted">
            Inspect local report
          </summary>
          <pre aria-label="Local performance report" class="mt-3 rounded-xl border border-line bg-inset p-3.5 text-xs break-all whitespace-pre-wrap">{{ serialized }}</pre>
        </details>
        <p v-else class="mt-3.5 text-[13px] text-muted">
          Performance reporting is unavailable in this browser context.
        </p>
      </div>
    </SettingsSection>

    <SettingsSection title="Product analytics" label="Product analytics" :bare="!embedded">
      <SettingsRow>
        <template #label>
          <p class="cursor-pointer text-sm font-semibold text-ink" @click="analyticsEnabled = !analyticsEnabled">
            Share product analytics
          </p>
        </template>
        <template #detail>
          <p class="mt-0.5 text-[13px] leading-relaxed text-muted">
            Help improve Cairn by sharing product usage events through PostHog via Beacon’s first-party endpoint.
            Events are linked to your Cairn account and email address and record actions such as opening screens or creating conversations.
            They never include conversation content, prompts, titles, repository names or secrets.
          </p>
        </template>
        <UiSwitch v-model="analyticsEnabled" label="Share product analytics" class="self-start" />
      </SettingsRow>
    </SettingsSection>
  </div>
</template>
