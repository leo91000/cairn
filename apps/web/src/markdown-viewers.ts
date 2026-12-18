import { defineAsyncComponent } from 'vue'

// Share the async component definitions across the entire transcript.
export const ArtifactViewer = defineAsyncComponent(() => import('./components/ArtifactViewer.vue'))
export const DiagramViewer = defineAsyncComponent(() => import('./components/DiagramViewer.vue'))
