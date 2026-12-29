<script setup lang="ts">
import type { ClassValue } from 'vue'
import {
  Camera,
  Images,
  Mic,
  Monitor,
  Paperclip,
  Plus,
  Shield,
} from '../icons'
import Icon from './Icon.vue'
import MenuButton from './MenuButton.vue'

defineProps<{
  disabled?: boolean
  live?: boolean
  dictation?: boolean
  hiding?: boolean
  full?: boolean
  triggerClass?: ClassValue
}>()
const emit = defineEmits<{
  files: [files: File[]]
  dictate: []
  live: []
  hidePaste: []
}>()
const pickers = [
  {
    name: 'Photos',
    label: 'Attach photos',
    icon: Images,
    accept: 'image/*',
    multiple: true,
  },
  {
    name: 'Camera',
    label: 'Take a photo',
    icon: Camera,
    accept: 'image/*',
    capture: 'environment' as const,
  },
  {
    name: 'Files',
    label: 'Attach files',
    icon: Paperclip,
    multiple: true,
  },
]
const inputs: Record<string, HTMLInputElement | null> = {}

function picked(event: Event) {
  const input = event.target as HTMLInputElement
  const selected = Array.from(input.files ?? [])
  input.value = ''
  if (selected.length)
    emit('files', selected)
}
</script>

<template>
  <input
    v-for="picker in pickers"
    :key="picker.name"
    :ref="element => inputs[picker.name] = (element as HTMLInputElement | null)"
    type="file"
    :accept="picker.accept"
    :capture="picker.capture"
    :multiple="picker.multiple"
    class="hidden"
    :aria-label="picker.label"
    :disabled="disabled || full"
    @change="picked"
  >
  <MenuButton
    label="Add images or files"
    title="Dictate, hide the next paste or attach up to 8 files, 10 MB each"
    menu-label="Attach"
    :disabled="disabled"
    :trigger-class="triggerClass"
    placement="above"
    align="start"
    :width="200"
  >
    <template #trigger>
      <Icon :name="Plus" :size="18" />
    </template>
    <template #default="{ select }">
      <button
        v-for="picker in pickers"
        :key="picker.name"
        type="button"
        role="menuitem"
        tabindex="-1"
        class="menu-item"
        :disabled="full"
        @click="select(() => inputs[picker.name]?.click())"
      >
        <Icon :name="picker.icon" :size="16" />{{ picker.name }}
      </button>
      <button
        v-if="live"
        type="button"
        role="menuitem"
        tabindex="-1"
        class="menu-item"
        :disabled="full"
        @click="select(() => emit('live'))"
      >
        <Icon :name="Monitor" :size="16" />Live capture
      </button>
      <button
        v-if="dictation"
        type="button"
        role="menuitem"
        tabindex="-1"
        class="menu-item"
        @click="select(() => emit('dictate'))"
      >
        <Icon :name="Mic" :size="16" />French dictation
      </button>
      <button
        type="button"
        role="menuitem"
        tabindex="-1"
        class="menu-item"
        @click="select(() => emit('hidePaste'))"
      >
        <Icon :name="Shield" :size="16" />{{ hiding ? 'Cancel hidden paste' : 'Hide next paste' }}
      </button>
    </template>
  </MenuButton>
</template>
