<script setup lang="ts">
import {
  computed,
  onBeforeUnmount,
  ref,
  watch,
} from 'vue'
import AgentAnswer from '../../apps/web/src/components/AgentAnswer.vue'
import { evaluateReply, replyEventCounts } from '../../apps/web/src/interactive-reply'
import examples from '../../packages/interactive/examples.json'

const choice = ref(0)
const phone = ref(false)
const dark = ref(false)
const large = ref(false)
const draft = ref('')
const source = ref('')
const changes = ref('{}')
const cursor = ref(0)
let timer: ReturnType<typeof setInterval> | undefined
const text = computed(() => ['```cairn-ui', source.value, '```'].join('\n'))
watch(choice, i => source.value = JSON.stringify(examples[i], null, 2), { immediate: true })
watch(source, () => {
  clearInterval(timer)
  cursor.value = text.value.length
  draft.value = ''
  changes.value = '{}'
}, { immediate: true })
watch([dark, large], () => {
  document.documentElement.dataset.theme = dark.value ? 'dark' : 'light'
  document.documentElement.style.fontSize = large.value ? '21px' : '16px'
})
onBeforeUnmount(() => clearInterval(timer))
const evaluation = computed(() => {
  try {
    const result = evaluateReply(source.value, JSON.parse(changes.value))
    return 'error' in result
      ? result
      : {
          values: result.values,
          errors: result.errors,
          review: result.review,
          explanation: result.explanation,
          counts: replyEventCounts(),
        }
  }
  catch { return { error: 'Use JSON for simulated edits.' } }
})

function replay() {
  clearInterval(timer)
  cursor.value = 0
  timer = setInterval(() => {
    cursor.value = Math.min(text.value.length, cursor.value + 64)
    if (cursor.value === text.value.length)
      clearInterval(timer)
  }, 35)
}

function download() {
  const result = evaluateReply(source.value, JSON.parse(changes.value))
  if ('error' in result)
    return
  const item = {
    name: examples[choice.value]!.summary,
    source: source.value,
    values: JSON.parse(changes.value),
    expect: { draft: result.draft, valid: result.valid },
  }
  const link = document.createElement('a')
  link.download = 'interactive-case.json'
  link.href = URL.createObjectURL(new Blob([JSON.stringify(item, null, 2)], { type: 'application/json' }))
  link.click()
  setTimeout(() => URL.revokeObjectURL(link.href), 10000)
}
</script>

<template>
  <main class="workshop">
    <header>
      <h1>Interactive replies</h1>
      <select v-model="choice" aria-label="Example">
        <option v-for="(sample, i) in examples" :key="sample.id" :value="i">
          {{ sample.summary }}
        </option>
      </select>
      <label><input v-model="phone" type="checkbox"> Phone</label>
      <label><input v-model="dark" type="checkbox"> Dark</label>
      <label><input v-model="large" type="checkbox"> Large text</label>
      <button @click="replay">
        Replay stream
      </button>
      <button :disabled="'error' in evaluation" @click="download">
        Export fixture
      </button>
    </header>
    <section>
      <div>
        <h2>Document</h2>
        <textarea
          v-model="source"
          aria-label="Document"
          spellcheck="false"
          rows="16"
          maxlength="16384"
        />
        <h2>Simulated edits</h2>
        <textarea
          v-model="changes"
          aria-label="Simulated edits"
          spellcheck="false"
          rows="3"
          maxlength="16384"
        />
        <h2>Bindings and validation</h2>
        <pre>{{ JSON.stringify(evaluation, null, 2) }}</pre>
      </div>
      <div>
        <h2>Live preview</h2>
        <div class="preview" :style="{ maxWidth: phone ? '390px' : '100%' }">
          <AgentAnswer
            :content="text.slice(0, cursor)"
            :streaming="cursor < text.length"
            can-draft
            @draft="draft = $event"
          />
          <output v-if="draft">{{ draft }}</output>
        </div>
      </div>
    </section>
  </main>
</template>

<style scoped>
.workshop {background:var(--color-canvas);color:var(--color-ink);padding:24px;min-height:100vh}
header {display:flex;align-items:center;gap:14px;flex-wrap:wrap;border-bottom:1px solid var(--color-line);padding-bottom:18px}
header h1 {font-size:1.35rem;font-weight:700;margin-inline-end:auto}
header button,header select {width:auto;min-height:44px;background:var(--color-surface);border:1px solid var(--color-line);border-radius:10px;padding:8px 12px}
header label {display:flex;align-items:center;gap:6px}
section {display:grid;grid-template-columns:minmax(0,2fr) minmax(0,3fr);gap:30px}
h2 {font-size:1rem;font-weight:650;margin:18px 0 8px}
textarea,pre,output {font:13px/1.6 monospace;width:100%;display:block;white-space:pre-wrap;overflow-wrap:anywhere;padding:14px;background:var(--color-surface);border-radius:10px;border:1px solid var(--color-line)}
.preview {margin:auto}
@media (max-width:760px){section {display:block}.workshop {padding:12px}}
</style>
