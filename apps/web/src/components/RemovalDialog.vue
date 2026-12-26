<script setup lang="ts">
import { ref } from 'vue'
import Modal from './Modal.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

const props = defineProps<{
  name: string
  /** Removes it and tells the rest of the app, which must hear of it even once this page is left. */
  remove: () => Promise<unknown>
  // Takes the keyboard when the control the dialog was opened from is gone, as after a removal.
  returnFocus?: HTMLElement
}>()
const emit = defineEmits<{ close: [] }>()
const removing = ref(false)
const error = ref('')
let removed = false
const opener = document.activeElement

function close() {
  // The answer has nowhere else to be said.
  if (!removing.value)
    emit('close')
}

async function confirm() {
  if (removing.value)
    return
  removing.value = true
  error.value = ''
  try {
    await props.remove()
    removed = true
    emit('close')
  }
  catch (e) {
    error.value = (e as Error).message
  }
  finally {
    removing.value = false
  }
}
</script>

<template>
  <Modal title="Remove this item?" :return-focus="() => removed || !opener?.isConnected ? returnFocus : undefined" @close="close">
    <div class="modal-body px-6.5 py-6 phone:p-5">
      <p>
        Remove “{{ name }}” from your workspace? Referenced items must
        be removed from tasks first.
      </p>
      <UiAlert v-if="error">
        {{ error }}
      </UiAlert>
    </div>
    <footer class="modal-actions flex justify-end gap-2.5 bg-surface border-t border-line sticky bottom-0 phone:flex-wrap px-6.5 py-4.5 phone:px-5 phone:py-4">
      <UiButton :aria-disabled="removing" @click="close">
        Cancel
      </UiButton><UiButton variant="danger" :aria-disabled="removing" @click="confirm">
        {{ removing ? 'Removing…' : 'Remove' }}
      </UiButton>
    </footer>
  </Modal>
</template>
