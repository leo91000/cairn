<script setup lang="ts">
import Modal from './Modal.vue'
import UiAlert from './UiAlert.vue'
import UiButton from './UiButton.vue'

defineProps<{ name: string, error: string }>()
const emit = defineEmits<{ close: [], remove: [] }>()
</script>

<template>
  <Modal title="Remove this item?" @close="emit('close')">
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
      <UiButton @click="emit('close')">
        Cancel
      </UiButton><UiButton variant="danger" @click="emit('remove')">
        Remove
      </UiButton>
    </footer>
  </Modal>
</template>
