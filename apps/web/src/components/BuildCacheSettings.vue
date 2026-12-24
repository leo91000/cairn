<script setup lang="ts">
import type { BuildCacheSettings } from '../../../../packages/contracts/generated/typescript/BuildCacheSettings'
import { computed, onMounted, ref } from 'vue'
import { getBuildCacheSettings } from '../../../../packages/contracts/generated/getBuildCacheSettings'
import { saveBuildCacheSettings } from '../../../../packages/contracts/generated/saveBuildCacheSettings'
import { analytics } from '../analytics'
import { api, notify } from '../api'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const current = ref<BuildCacheSettings>()
const draft = ref<BuildCacheSettings>()
const busy = ref(false)
const error = ref('')
const canSave = computed(() => {
  const value = draft.value
  return value && Number.isInteger(value.localGiB) && value.localGiB >= 1 && value.localGiB <= 4096
    && JSON.stringify(value) !== JSON.stringify(current.value)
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
  <section class="panel border-b border-line settings-section mb-5.5 px-0 py-7 phone:py-5">
    <h2>Cargo build cache</h2>
    <p class="text-sm text-muted my-3">
      For trusted projects only. On machines with the Cairn mbx shim, native administrator tasks with unrestricted shell access (YOLO) can reuse each other’s binaries. Applies to new turns.
    </p>
    <UiAlert v-if="error" class="my-3">
      {{ error }}
      <UiButton :disabled="busy" @click="request()">
        Reload build cache settings
      </UiButton>
    </UiAlert>
    <form v-if="draft" class="grid gap-4 max-w-xl" @submit.prevent="request(true)">
      <label><input v-model="draft.enabled" type="checkbox" :disabled="busy"> Share compiled Rust code</label>
      <label>Local target per machine (GiB)<input
        v-model.number="draft.localGiB"
        type="number"
        min="1"
        max="4096"
        required
        :disabled="busy"
      ></label>
      <p class="text-xs text-muted">
        Active files can temporarily exceed the target. Leave both destinations empty for local administrator caching only.
      </p>
      <label v-if="!draft.serverUrl">S3 bucket (optional)<input v-model.trim="draft.bucket" maxlength="63" :disabled="busy"></label>
      <template v-if="draft.bucket || draft.endpoint || draft.region">
        <p class="text-xs text-muted">
          Install dedicated credentials on each machine. For Cloudflare R2 paste the HTTPS S3 endpoint without a trailing slash. The region fills in automatically. Leave the endpoint blank for AWS.
        </p>
        <label>S3 endpoint<input
          v-model.trim="draft.endpoint"
          type="url"
          maxlength="512"
          :disabled="busy"
          @input="updateEndpoint"
        ></label>
        <label>S3 region<input
          v-model.trim="draft.region"
          maxlength="64"
          :required="!!draft.bucket"
          :disabled="busy"
        ></label>
      </template>
      <template v-else>
        <label>Private mbx-cache server (optional)<input
          v-model.trim="draft.serverUrl"
          type="url"
          maxlength="512"
          placeholder="https://cache.example.org"
          :disabled="busy"
          @change="!draft.serverUrl && resetRemote()"
        ></label>
        <template v-if="draft.serverUrl">
          <p class="text-sm text-muted">
            Use an HTTPS origin without a trailing slash. Provision a project token in each workload. Only writable turns can participate.
            Every reader, including administrators, may run binaries published by these tasks. Enable sharing only if you trust all writers.
          </p>
          <label><input v-model="draft.protectedNative" type="checkbox" :disabled="busy"> Include protected native tasks</label>
          <label><input v-model="draft.virtualMachines" type="checkbox" :disabled="busy"> Include virtual machines</label>
        </template>
      </template>
      <template v-if="draft.serverUrl || draft.bucket || draft.endpoint || draft.region || draft.publish">
        <label><input v-model="draft.publish" type="checkbox" :disabled="busy"> Allow participating tasks to publish binaries</label>
        <UiButton type="button" :disabled="busy" @click="resetRemote">
          Remove remote cache
        </UiButton>
      </template>
      <UiButton type="submit" :disabled="busy || !canSave">
        Save build cache settings
      </UiButton>
    </form>
  </section>
</template>
