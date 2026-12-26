<script setup lang="ts">
import SettingsSection from './SettingsSection.vue'
import ThemeControl from './ThemeControl.vue'
</script>

<template>
  <SettingsSection title="Appearance" help="Saved in this browser. System follows your device’s appearance automatically." bare>
    <ThemeControl />
  </SettingsSection>
</template>
