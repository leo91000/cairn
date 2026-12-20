<script setup lang="ts">
import {
  collapseOut,
  expandIn,
  reducedMotion,
  stopCollapse,
  useLiveMoments,
} from '../live-moments'

// A moment of the conversation opens its height as it appears and closes it as it leaves, so the
// content around it glides instead of jumping. Content toggled by the reader moves even while the
// conversation opens; reduced motion always shows and hides it at once.
const props = defineProps<{ toggled?: boolean }>()
const live = useLiveMoments()

// Vue cancels entry immediately before leave. Keep the animation until collapseOut
// samples its current height, then let that hook cancel it.
function moving() {
  return props.toggled ? !reducedMotion() : live()
}
</script>

<template>
  <Transition
    :css="false"
    @before-enter="element => (element as HTMLElement).inert = false"
    @enter="(element, done) => expandIn(element as HTMLElement, done, moving())"
    @leave="(element, done) => collapseOut(element as HTMLElement, done, moving())"
    @before-leave="element => (element as HTMLElement).inert = true"
    @leave-cancelled="stopCollapse"
  >
    <slot />
  </Transition>
</template>
