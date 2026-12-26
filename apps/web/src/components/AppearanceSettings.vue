<script setup lang="ts">
import SettingsSection from './SettingsSection.vue'
import ThemeControl from './ThemeControl.vue'
</script>

<template>
  <SettingsSection title="Appearance" bare>
    <ThemeControl />
    <p class="mt-3 text-[13px] leading-relaxed text-muted">
      Saved in this browser. System follows your device’s appearance automatically.
    </p>
  </SettingsSection>
</template>
