<script setup lang="ts">
import type { BuildCacheSettings } from '../../../../packages/contracts/generated/typescript/BuildCacheSettings'
import { computed, onMounted, ref } from 'vue'
import { getBuildCacheSettings } from '../../../../packages/contracts/generated/getBuildCacheSettings'
import { saveBuildCacheSettings } from '../../../../packages/contracts/generated/saveBuildCacheSettings'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import { useBusyFocus } from '../navigation-focus'
import SettingsSection from './SettingsSection.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

const serverHelp = 'Use an HTTPS origin without a trailing slash. Only writable turns can participate.\n\nEvery reader, including administrators, may run binaries published by these tasks. Enable sharing only if you trust all writers.'
const current = ref<BuildCacheSettings>()
const draft = ref<BuildCacheSettings>()
const busy = ref(false)
const section = ref<InstanceType<typeof SettingsSection>>()
// Nothing is left to save after a success: the title takes over from the button.
useBusyFocus(() => busy.value, () => section.value?.heading, () => section.value?.heading?.closest('section'))
const error = ref('')
const canSave = computed(() => {
  const value = draft.value
  return value && Number.isInteger(value.localGiB) && value.localGiB >= 1 && value.localGiB <= 4096
    && JSON.stringify(value) !== JSON.stringify(current.value)
})

const remote = computed(() => {
  const value = draft.value
  return Boolean(value && (value.serverUrl || value.bucket || value.endpoint || value.region || value.publish))
})

async function request(save = false) {
  if (busy.value || (save && !canSave.value))
    return
  busy.value = true
  error.value = ''
  try {
    current.value = save && draft.value
      ? await saveBuildCacheSettings(api, draft.value)
      : await getBuildCacheSettings(api, {})
    draft.value = { ...current.value }
    if (save) {
      analytics.track('installation_settings_saved', { section: 'build_cache' })
      notify('Build cache settings saved')
    }
  }
  catch (cause) {
    error.value = (cause as Error).message
  }
  finally {
    busy.value = false
  }
}

function resetRemote() {
  if (draft.value) {
    Object.assign(draft.value, {
      bucket: '',
      endpoint: '',
      region: '',
      serverUrl: '',
      protectedNative: false,
      virtualMachines: false,
      publish: false,
    })
  }
}

function updateEndpoint() {
  const value = draft.value
  if (value?.endpoint.endsWith('.r2.cloudflarestorage.com'))
    value.region = 'auto'
}

onMounted(() => request())
</script>

<template>
  <SettingsSection ref="section" title="Cargo build cache" description="For trusted projects only.">
    <template #help>
      For trusted projects only. On machines with the Cairn mbx shim, native administrator tasks with unrestricted shell access (YOLO) can reuse each other’s binaries. Applies to new turns.
    </template>
    <UiAlert v-if="error" class="my-4!">
      {{ error }}
      <UiButton
        size="small"
        class="mt-3 flex rounded-full"
        :disabled="busy"
        @click="request()"
      >
        Reload build cache settings
      </UiButton>
    </UiAlert>
    <form v-if="draft" class="grid min-w-0 grid-cols-1 gap-4 py-5" @submit.prevent="request(true)">
      <label class="check"><input v-model="draft.enabled" type="checkbox" :disabled="busy"> Share compiled Rust code</label>
      <div class="relative min-w-0">
        <label>Local target per machine (GiB)<input
          v-model.number="draft.localGiB"
          type="number"
          min="1"
          max="4096"
          required
          :disabled="busy"
        ></label>
        <UiHelp corner about="Local target per machine" text="Active files can temporarily exceed the target. Leave both destinations empty for local administrator caching only." />
      </div>
      <label v-if="!draft.serverUrl">S3 bucket (optional)<input v-model.trim="draft.bucket" maxlength="63" :disabled="busy"></label>
      <template v-if="draft.bucket || draft.endpoint || draft.region">
        <div class="relative min-w-0">
          <label>S3 endpoint<input
            v-model.trim="draft.endpoint"
            type="url"
            maxlength="512"
            :disabled="busy"
            @input="updateEndpoint"
          ></label>
          <UiHelp corner about="S3 endpoint" text="For Cloudflare R2 paste the HTTPS S3 endpoint without a trailing slash. The region fills in automatically. Leave the endpoint blank for AWS." />
          <p class="mt-1 text-[13px] leading-relaxed text-muted">
            Install dedicated credentials on each machine.
          </p>
        </div>
        <label>S3 region<input
          v-model.trim="draft.region"
          maxlength="64"
          :required="!!draft.bucket"
          :disabled="busy"
        ></label>
      </template>
      <template v-else>
        <div class="relative min-w-0">
          <label>Private mbx-cache server (optional)<input
            v-model.trim="draft.serverUrl"
            type="url"
            maxlength="512"
            placeholder="https://cache.example.org"
            :disabled="busy"
            @change="!draft.serverUrl && resetRemote()"
          ></label>
          <UiHelp corner about="Private mbx-cache server" :text="serverHelp" />
        </div>
        <template v-if="draft.serverUrl">
          <p class="text-[13px] leading-relaxed text-muted">
            Provision a project token in each workload. Share only if you trust all writers: every reader may run their binaries.
          </p>
          <label class="check"><input v-model="draft.protectedNative" type="checkbox" :disabled="busy"> Include protected native tasks</label>
          <label class="check"><input v-model="draft.virtualMachines" type="checkbox" :disabled="busy"> Include virtual machines</label>
        </template>
      </template>
      <label v-if="remote" class="check"><input v-model="draft.publish" type="checkbox" :disabled="busy"> Allow participating tasks to publish binaries</label>
      <div class="flex flex-wrap gap-2">
        <UiButton type="submit" class="rounded-full" :disabled="busy || !canSave">
          Save build cache settings
        </UiButton>
        <UiButton
          v-if="remote"
          type="button"
          class="rounded-full"
          :disabled="busy"
          @click="resetRemote"
        >
          Remove remote cache
        </UiButton>
      </div>
    </form>
    <p v-else-if="busy" role="status" class="py-4 text-[13px] text-muted">
      Loading build cache settings…
    </p>
  </SettingsSection>
</template>
