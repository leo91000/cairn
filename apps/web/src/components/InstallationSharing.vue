<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { state } from '../api'
import { RefreshCw, UserPlus } from '../icons'
import { useSwappedFocus } from '../navigation-focus'
import { iconButton } from '../ui'
import AccountConfirmation from './AccountConfirmation.vue'
import Icon from './Icon.vue'
import PersonMark from './PersonMark.vue'
import SettingsRow from './SettingsRow.vue'
import SettingsSection from './SettingsSection.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'
import UiHelp from './UiHelp.vue'

const props = defineProps<{ installationId: string, ownerEmail: string }>()
const root = ref<HTMLElement>()
const loaded = ref(false)
const sharing = ref<{ members: Array<{ id: string, email: string }>, invitations: Array<{ id: string, email: string }> }>({ members: [], invitations: [] })
const email = ref('')
const busy = ref(false)
const error = ref('')
const confirmingIdentity = ref(false)
useSwappedFocus(() => confirmingIdentity.value, root)

async function request(path = '', method = 'GET', body?: unknown) {
  const response = await fetch(`/api/installations/${encodeURIComponent(props.installationId)}/sharing${path}`, {
    method,
    headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': state.csrf },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const value = response.status === 204 ? undefined : await response.json()
  if (!response.ok)
    throw new Error(value?.error || 'Unable to update sharing.')
  return value
}

async function update(path = '', method = 'GET', body?: unknown) {
  busy.value = true
  error.value = ''
  try {
    if (method !== 'GET')
      await request(path, method, body)
    sharing.value = await request()
    loaded.value = true
    if (method === 'POST')
      email.value = ''
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : 'Unable to update sharing.'
  }
  finally {
    busy.value = false
  }
}

onMounted(() => update())
</script>

<template>
  <div id="people" ref="root" class="min-w-0 scroll-mt-7">
    <div v-if="confirmingIdentity" class="settings-card rounded-[20px] border border-line bg-surface p-5 phone:p-4">
      <AccountConfirmation
        title="Confirm identity before inviting or removing members"
        return-label="Back to people"
        @close="confirmingIdentity = false"
        @confirmed="confirmingIdentity = false; error = ''"
      />
    </div>
    <SettingsSection
      v-show="!confirmingIdentity"
      title="People"
      label="People"
      description="Members use your coding-agent accounts and secrets."
    >
      <template #action>
        <button
          type="button"
          :class="iconButton"
          :disabled="busy"
          aria-label="Refresh people"
          title="Refresh people"
          @click="update()"
        >
          <Icon :name="RefreshCw" :size="16" />
        </button>
      </template>
      <ul>
        <SettingsRow tag="li" :label="ownerEmail" detail="You · Owner">
          <template #mark>
            <PersonMark :email="ownerEmail" />
          </template>
        </SettingsRow>
        <SettingsRow
          v-for="member in sharing.members"
          :key="member.id"
          tag="li"
          :label="member.email"
          detail="Member"
        >
          <template #mark>
            <PersonMark :email="member.email" />
          </template>
          <UiButton
            size="small"
            class="rounded-full"
            :disabled="busy"
            :aria-label="`Remove ${member.email}`"
            @click="update(`/members/${encodeURIComponent(member.id)}`, 'DELETE')"
          >
            Remove
          </UiButton>
        </SettingsRow>
        <SettingsRow
          v-for="invitation in sharing.invitations"
          :key="invitation.id"
          tag="li"
          :label="invitation.email"
          detail="Invited"
        >
          <template #mark>
            <PersonMark :email="invitation.email" class="bg-warning-surface! text-warning!" />
          </template>
          <span class="rounded-full bg-warning-surface px-2.5 py-1 text-xs font-semibold text-warning">Waiting</span>
          <UiButton
            size="small"
            class="rounded-full"
            :disabled="busy"
            :aria-label="`Cancel invitation to ${invitation.email}`"
            @click="update(`/invitations/${encodeURIComponent(invitation.id)}`, 'DELETE')"
          >
            Cancel invitation
          </UiButton>
        </SettingsRow>
      </ul>
      <p v-if="!loaded" role="status" class="border-t border-line py-3.5 text-[13px] text-muted">
        {{ busy ? 'Loading members and invitations…' : 'Members and invitations could not be read.' }}
      </p>
      <p v-else-if="!sharing.members.length" class="border-t border-line py-3.5 text-[13px] text-muted">
        No members yet.
      </p>
      <form class="flex min-w-0 flex-wrap items-end gap-2 border-t border-line py-4" @submit.prevent="update('/invitations', 'POST', { email })">
        <label class="flex-1 basis-56">Invite by email<input
          v-model="email"
          type="email"
          required
          maxlength="254"
          :disabled="busy"
        ></label>
        <UiButton
          type="submit"
          variant="primary"
          class="rounded-full"
          :disabled="busy"
        >
          <Icon :name="UserPlus" :size="16" />Send invitation
        </UiButton>
      </form>
      <UiAlert v-if="error" class="mt-0! mb-4!">
        {{ error }}
      </UiAlert>
      <div class="flex flex-wrap items-center gap-x-4 gap-y-2.5 border-t border-line py-4">
        <div class="flex min-w-0 flex-1 basis-56 items-center gap-1">
          <p class="text-[13px] leading-relaxed text-muted">
            Needs a recent identity confirmation.
          </p>
          <UiHelp about="inviting or removing someone" text="Inviting or removing someone requires an email code or passkey confirmed in the last five minutes." />
        </div>
        <UiButton
          size="small"
          class="rounded-full"
          :disabled="busy"
          @click="confirmingIdentity = true"
        >
          Confirm identity
        </UiButton>
      </div>
    </SettingsSection>
  </div>
</template>
