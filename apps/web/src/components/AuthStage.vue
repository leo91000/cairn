<script setup lang="ts">
import BrandWordmark from './BrandWordmark.vue'
import CairnStones from './CairnStones.vue'
import ThemeControl from './ThemeControl.vue'

// The pages outside the workspace. `split` keeps the stones and what Cairn is for beside a sheet that
// asks one thing at a time; the others hold one centred answer. `embedded` ones already have the shell.
withDefaults(defineProps<{
  split?: boolean
  embedded?: boolean
  label?: string
  busy?: boolean
  headline?: string
  tagline?: string
  /** The stones laid so far: an account, then a machine. */
  lit?: 1 | 2 | 3
}>(), {
  headline: 'Give the task. Keep the day.',
  tagline: 'Agents that work on your own machines, and tell you when they need you.',
  lit: 3,
})
</script>

<template>
  <main v-if="split" class="auth-stage grid min-h-dvh grid-cols-[minmax(0,1fr)_minmax(0,1.08fr)] bg-table p-2.5 text-ink tablet:grid-cols-1 tablet:grid-rows-[auto_1fr] tablet:p-0">
    <div class="sticky top-2.5 flex h-[calc(100dvh-20px)] min-w-0 flex-col justify-between gap-6 px-11 py-8 tablet:static tablet:h-auto tablet:flex-row tablet:items-center tablet:justify-start tablet:gap-4 tablet:px-8 tablet:pt-6 tablet:pb-5 phone:px-5! phone:pr-16!">
      <BrandWordmark class="w-fit tablet:hidden" />
      <div class="min-w-0 tablet:flex tablet:items-center tablet:gap-4">
        <CairnStones :lit="lit" class="-ml-1.5 w-62 max-w-[60%] drop-shadow-[0_26px_26px_#16151d26] tablet:ml-0 tablet:w-16 tablet:shrink-0 short:not-tablet:w-32" />
        <div class="mt-8 min-w-0 tablet:mt-0 short:not-tablet:mt-4">
          <p class="hidden font-heading text-[15px]! font-extrabold tracking-tight tablet:block">
            Cairn
          </p>
          <p class="max-w-105 font-heading text-[46px]! leading-[1.06]! font-extrabold tracking-[-0.045em] text-balance tablet:text-[21px]! tablet:leading-tight! tablet:tracking-tight short:not-tablet:text-[32px]!">
            {{ headline }}
          </p>
          <p class="mt-3.5 max-w-100 text-[17px] leading-relaxed text-muted tablet:mt-1 tablet:text-[13px] tablet:leading-snug">
            {{ tagline }}
          </p>
        </div>
      </div>
      <p class="text-[13px] text-muted tablet:hidden">
        Cairn runs on your own machines.
      </p>
    </div>
    <div class="relative flex min-w-0 flex-col items-center rounded-[22px] bg-canvas px-10 pt-18 pb-8 tablet:rounded-t-[26px] tablet:rounded-b-none tablet:px-8 tablet:pt-9 phone:px-5 phone:pt-8 phone:pb-[max(24px,env(safe-area-inset-bottom))]">
      <div class="absolute top-4 right-4 tablet:-top-16 phone:right-3">
        <ThemeControl compact />
      </div>
      <section class="my-auto w-full max-w-115 min-w-0 tablet:my-0" :aria-label="label" :aria-busy="busy || undefined">
        <slot />
      </section>
      <footer v-if="$slots.footer" class="mt-8 text-center text-[13px] text-muted tablet:mt-auto tablet:pt-8">
        <slot name="footer" />
      </footer>
    </div>
  </main>
  <component
    :is="embedded ? 'div' : 'main'"
    v-else
    class="grid place-items-center-safe px-5 py-10 text-ink phone:px-4"
    :class="embedded ? 'min-h-[60dvh]' : 'auth-stage relative min-h-dvh bg-table py-14'"
  >
    <div v-if="!embedded" class="absolute top-4 right-4 phone:top-3 phone:right-3">
      <ThemeControl compact />
    </div>
    <section class="w-full max-w-125 min-w-0" :aria-label="label" :aria-busy="busy || undefined">
      <slot />
      <footer v-if="$slots.footer" class="mt-5 text-center text-[13px] text-muted">
        <slot name="footer" />
      </footer>
    </section>
  </component>
</template>
