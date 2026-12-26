<script setup lang="ts">
import { Check, CircleAlert } from '../icons'
import AuthStage from './AuthStage.vue'
import CairnStones from './CairnStones.vue'
import Icon from './Icon.vue'
import UiAlert from './UiAlert.vue'

withDefaults(defineProps<{
  state: 'loading' | 'success' | 'error'
  title: string
  message?: string
  error?: string
  embedded?: boolean
}>(), {
  message: '',
  error: '',
  embedded: false,
})
</script>

<template>
  <AuthStage :embedded="embedded" :busy="state === 'loading'">
    <div class="flex flex-col items-center text-center">
      <div
        v-if="state === 'loading'"
        class="souffle-halo mb-5 size-16"
        aria-hidden="true"
      >
        <span class="souffle-core grid size-10 place-items-center rounded-xl border border-line bg-surface">
          <CairnStones class="w-7" />
        </span>
      </div>
      <span
        v-else-if="state === 'success'"
        class="mb-5 grid size-15 place-items-center rounded-[19px] bg-success-surface text-success"
        aria-hidden="true"
      >
        <Icon :name="Check" :size="24" />
      </span>
      <span
        v-else
        class="mb-5 grid size-15 place-items-center rounded-[19px] bg-danger-surface text-danger"
        aria-hidden="true"
      >
        <Icon :name="CircleAlert" :size="24" />
      </span>

      <h1 class="text-[25px]! leading-tight! font-bold!">
        {{ title }}
      </h1>

      <UiAlert v-if="error" class="mt-4 w-full text-left">
        {{ error }}
      </UiAlert>
      <p v-else-if="message" role="status" class="mt-2.5 text-[15px] leading-relaxed text-muted">
        {{ message }}
      </p>

      <div v-if="$slots.actions" class="mt-6 flex w-full flex-col gap-2.5">
        <slot name="actions" />
      </div>
    </div>
  </AuthStage>
</template>
