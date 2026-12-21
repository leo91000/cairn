import type { ActivityArtifact } from '../../apps/web/src/activity'
import type { SendingMessage } from '../../apps/web/src/chat-delivery'
import type { Deliverable } from '../../packages/contracts/artifacts'
import type { ChatEvent } from '../../packages/contracts/contracts'
import type { TimelineEntry } from '../../packages/contracts/live'
import {
  createApp,
  h,
  nextTick,
  ref,
  shallowRef,
} from 'vue'
import { activityEntries, ActivityGroups } from '../../apps/web/src/activity'
import { activityPathKey } from '../../apps/web/src/activity-details'
import ActivityArtifactCard from '../../apps/web/src/components/ActivityArtifactCard.vue'
import ActivityFeed from '../../apps/web/src/components/ActivityFeed.vue'
import AgentActions from '../../apps/web/src/components/AgentActions.vue'
import Markdown from '../../apps/web/src/components/Markdown.vue'
import { launchMessage } from '../../apps/web/src/first-send'
import { provideLiveMoments } from '../../apps/web/src/live-moments'
import { LiveTimeline, unfoldEvents } from '../../apps/web/src/live-timeline'
import '@fontsource-variable/dm-sans/wght.css'
import '@fontsource-variable/manrope/wght.css'
import '../../apps/web/src/styles/index.css'

type Workload = 'prose' | 'code' | 'paragraph'

interface Scenario {
  history: number
  characters: number
  workload: Workload
  component: 'feed' | 'markdown'
  rawProps?: boolean
}

function stats(values: number[]) {
  const sorted = [...values].sort((a, b) => a - b)
  return {
    samples: sorted.length,
    p50Ms: sorted[Math.ceil(sorted.length * 0.5) - 1],
    p95Ms: sorted[Math.ceil(sorted.length * 0.95) - 1],
    maxMs: sorted.at(-1),
  }
}

function source(workload: Workload, characters: number) {
  const fragments = {
    prose: '## Étape\n\nUne **réponse détaillée** avec du texte, une liste et un lien.\n\n- Premier point\n- Deuxième point\n\n',
    code: '## Implémentation\n\n```typescript\nexport function total(values: number[]): number {\n  return values.reduce((sum, value) => sum + value, 0)\n}\n```\n\nLe calcul est **terminé**.\n\n',
    paragraph: 'Une très longue réponse avec du **texte en gras** et une phrase supplémentaire. ',
  }
  return fragments[workload].repeat(Math.ceil(characters / fragments[workload].length)).slice(0, characters)
}

/** A timeline card as the server sends it: a person's message or the agent's reply. */
function event(id: number, text: string, user = false): TimelineEntry {
  const createdAt = 1_700_000_000_000 + id
  return {
    id: user ? `user:${id}` : `message:1:answer-${id}`,
    chatId: 'measurement',
    position: id,
    revision: id,
    source: id,
    turn: 1,
    attempt: 0,
    createdAt,
    updatedAt: createdAt,
    content: user
      ? {
          kind: 'userMessage',
          text,
          sentAt: createdAt,
          attachments: [],
        }
      : {
          kind: 'agentMessage',
          itemId: `answer-${id}`,
          text,
          state: 'running',
        },
  }
}

const frame = () => new Promise<number>(resolve => requestAnimationFrame(resolve))

async function settle() {
  await nextTick()
  await frame()
  await new Promise(resolve => setTimeout(resolve, 0))
}

async function measure(scenario: Scenario) {
  const root = document.getElementById('app')!
  const prior = Array.from({ length: scenario.history }, (_, index) => event(
    index + 1,
    index % 2 ? source('prose', 300) : `Question ${index + 1} : peux-tu vérifier cette étape ?`,
    index % 2 === 0,
  ))
  const messageId = prior.length + 1
  let text = source(scenario.workload, scenario.characters)
  // Raw props isolate component work; the default includes useLiveRun's deep refs.
  const events = scenario.rawProps
    ? shallowRef([...prior, event(messageId, text)])
    : ref([...prior, event(messageId, text)])
  const content = ref(text)
  const mountTimes: number[] = []
  const updateTimes: number[] = []
  const layoutTimes: number[] = []
  let app: ReturnType<typeof createApp> | undefined
  const mount = () => {
    root.style.cssText = 'height:100dvh;display:flex;flex-direction:column;max-width:1100px;margin:auto;overflow:auto'
    app = createApp({
      render: () => scenario.component === 'markdown'
        ? h(Markdown, { content: content.value })
        : h(ActivityFeed, {
            events: [],
            timeline: events.value,
            active: true,
            agent: 'Synthetic agent',
            task: 'Measurement',
            more: false,
            loading: false,
            trimmed: 0,
            chat: true,
            compactToolbar: true,
          }),
    })
    app.mount(root)
  }

  // Fresh component mounts, with the module graph and JS engine already warm.
  for (let index = 0; index < 6; index++) {
    const start = performance.now()
    mount()
    root.getBoundingClientRect()
    const duration = performance.now() - start
    await settle()
    if (index > 0)
      mountTimes.push(duration)
    app!.unmount()
  }

  mount()
  await settle()
  const stable = [...root.querySelectorAll('.markdown')].at(-1)?.querySelector('p')?.firstChild
  const originalStable = stable
  const longTasks: number[] = []
  const observer = new PerformanceObserver((list) => {
    for (const item of list.getEntries())
      longTasks.push(item.duration)
  })
  observer.observe({ type: 'longtask' })
  for (let index = 0; index < 40; index++) {
    text += ` suite ${index}`
    const start = performance.now()
    content.value = text
    events.value = [...prior, event(messageId, text)]
    await nextTick()
    const updated = performance.now()
    root.getBoundingClientRect()
    root.querySelector('.activity-scroll')?.getBoundingClientRect()
    const laidOut = performance.now()
    await settle()
    if (index >= 10) {
      updateTimes.push(updated - start)
      layoutTimes.push(laidOut - updated)
    }
  }

  observer.disconnect()
  const result = {
    ...scenario,
    mount: stats(mountTimes),
    update: stats(updateTimes),
    layout: stats(layoutTimes),
    longTasksIncludingWarmup: longTasks,
    nodes: root.querySelectorAll('*').length,
    messages: root.querySelectorAll('.activity-message').length,
    prefixNodeRetained: originalStable?.isConnected ?? false,
    finalTextPresent: root.textContent?.includes('suite 39') ?? false,
  }
  if (!result.finalTextPresent)
    throw new Error('Stream did not deliver final text')
  app!.unmount()
  return result
}

async function scroll(history: number) {
  const root = document.getElementById('app')!
  const events = Array.from({ length: history }, (_, index) => event(index + 1, source('prose', 300), index % 2 === 0))
  root.style.cssText = 'height:100dvh;display:flex;flex-direction:column'
  const app = createApp({
    render: () => h(ActivityFeed, {
      events: [],
      timeline: events,
      active: false,
      agent: 'Synthetic',
      task: 'Scroll',
      more: false,
      loading: false,
      trimmed: 0,
      chat: true,
    }),
  })
  app.mount(root)
  await settle()
  const scroller = root.querySelector<HTMLElement>('.activity-scroll')!
  const times = []
  let previous = await frame()
  for (let index = 0; index < 120; index++) {
    scroller.scrollTop = (scroller.scrollHeight - scroller.clientHeight) * (1 - index / 119)
    const now = await frame()
    times.push(now - previous)
    previous = now
  }

  const result = {
    history,
    frameIntervals: stats(times),
    over25Ms: times.filter(time => time > 25).length,
    totalFrames: times.length,
    nodes: root.querySelectorAll('*').length,
  }
  app.unmount()
  return result
}

function algorithms(count: number) {
  const events = Array.from({ length: count }, (_, index) => event(index + 1, `Question ${index + 1}`, index % 2 === 0))
  const groups = new ActivityGroups()
  const accumulator = new LiveTimeline()
  accumulator.restore([], count, events)
  const reply = event(count + 1, '')
  accumulator.apply([], [{ kind: 'upsert', entry: reply }])
  const times = []
  const reduction = []
  for (let index = 0; index < 120; index++) {
    const start = performance.now()
    // A streaming reply appends its new text to the card this stream delivered.
    accumulator.apply([], [{
      kind: 'append',
      id: reply.id,
      revision: count + index + 2,
      source: count + index + 2,
      updatedAt: reply.createdAt + index,
      text: ` Suite ${index}`,
    }])
    const cards = accumulator.entries()
    const reduced = performance.now()
    activityEntries([], true, groups, undefined, cards)
    const done = performance.now()
    if (index >= 20) {
      reduction.push(reduced - start)
      times.push(done - reduced)
    }
  }

  return { events: count, accumulator: stats(reduction), timeline: stats(times) }
}

let markdownApp: ReturnType<typeof createApp> | undefined
const markdownText = ref('')
const compactLinks = ref(false)

async function markdown(content: string, compact = false) {
  markdownText.value = content
  compactLinks.value = compact
  if (!markdownApp) {
    const root = document.getElementById('app')!
    root.style.cssText = 'padding:16px;max-width:900px'
    markdownApp = createApp({ render: () => h(Markdown, { content: markdownText.value, compactLinks: compactLinks.value }) })
    markdownApp.mount(root)
  }

  await settle()
}

async function freshMarkdownHtml(content: string, compact = false) {
  const root = document.createElement('div')
  document.body.append(root)
  const app = createApp({ render: () => h(Markdown, { content, compactLinks: compact }) })
  try {
    app.mount(root)
    await nextTick()
    return root.querySelector('.markdown')!.innerHTML
  }
  finally {
    app.unmount()
    root.remove()
  }
}

const reply = shallowRef<TimelineEntry>()
const published = shallowRef<Deliverable[]>([])

async function publishReport(format: 'markdown' | 'html' | 'video' = 'markdown') {
  const file = {
    markdown: { name: 'report.md', kind: 'markdown', mediaType: 'text/markdown' },
    html: { name: 'report.html', kind: 'code', mediaType: 'text/plain' },
    video: { name: 'report.mp4', kind: 'video', mediaType: 'video/mp4' },
  } as const
  published.value = [{
    id: 'report',
    messageId: null,
    chatId: 'measurement',
    key: 'report',
    version: 1,
    title: 'Report',
    ...file[format],
    group: '',
    size: 120,
    createdAt: Date.now(),
    url: '/files/report',
    previewStatus: 'none',
  }]
  await nextTick()
}

const sending = shallowRef<SendingMessage[]>([])
const synced = ref(false)
const delivered = shallowRef<TimelineEntry[]>([])

function deliverMessage(receivedBy?: string) {
  const { message } = sending.value[0]!
  const card = event(3, message.text, true)
  if (card.content.kind === 'userMessage') {
    card.content.messageId = message.id
    card.content.sentAt = message.createdAt
    card.content.attachments = message.attachments
    if (receivedBy)
      card.content.receivedBy = receivedBy
    delivered.value = [card]
    sending.value = []
  }
}

async function resumeWithSteer(deliver: boolean) {
  await sendMessage('steer', 'Include the tests', 0)
  startConversation('Check the branch')
  await settle()
  if (deliver)
    deliverMessage()

  synced.value = true
  await streamReply('I checked the branch.', true)
  await nextTick()
}

function startConversation(question: string, reportOutcome = false) {
  const root = document.getElementById('app')!
  root.style.cssText = 'height:100dvh;display:flex;flex-direction:column'
  const prompt = event(1, question, true)
  prompt.createdAt = Date.now()
  if (prompt.content.kind === 'userMessage')
    prompt.content.sentAt = prompt.createdAt
  createApp({
    render: () => h(ActivityFeed, {
      events: [],
      timeline: reply.value ? [prompt, reply.value, ...delivered.value] : [prompt],
      synced: synced.value,
      active: !reply.value || (reply.value.content.kind === 'agentMessage' && reply.value.content.state === 'running'),
      agent: 'Cairn',
      task: question,
      more: false,
      loading: false,
      trimmed: 0,
      chat: true,
      chatId: 'measurement',
      compactToolbar: !reportOutcome,
      outcome: reportOutcome
        ? {
            messageId: 'reply',
            reportedAt: 1,
            status: 'blocked',
            reason: 'One test failed.',
            evidence: [],
          }
        : null,
      sending: sending.value,
      forkSources: new Map(delivered.value.map(card => [card.id, card.source])),
      deliverables: published.value,
    }),
  }).mount(root)
}

/** Sends a later message from a composer whose top is `composerTop`, as Chats.vue does. */
async function sendMessage(id: string, text: string, composerTop: number, label = '') {
  launchMessage(id, composerTop)
  sending.value = [...sending.value, {
    label,
    message: {
      id,
      chatId: 'measurement',
      revision: '',
      text,
      provider: '',
      model: '',
      reasoning: '',
      speed: '',
      mode: 'queue',
      status: 'queued',
      createdAt: Date.now(),
      attachments: text
        ? []
        : [{
            id: 'notes',
            chatId: 'measurement',
            name: 'notes.txt',
            kind: 'file',
            mediaType: 'text/plain',
            size: 12,
            digest: 'abc',
            createdAt: Date.now(),
          }],
    },
  }]
  await nextTick()
}

async function streamReply(text: string, done = false) {
  const card = event(2, text)
  card.createdAt = reply.value?.createdAt ?? Date.now()
  card.revision = (reply.value?.revision ?? 1) + 1
  if (done && card.content.kind === 'agentMessage')
    card.content.state = 'done'
  reply.value = card
  await nextTick()
}

/** A command the agent ran, or a change of [added] and [removed] lines. */
interface StepFixture {
  id: string
  status: ActivityArtifact['status']
  added?: number
  removed?: number
}

function artifact({
  id,
  status,
  added,
  removed,
}: StepFixture): ActivityArtifact {
  const change = added !== undefined || removed !== undefined
  return {
    kind: change ? 'files' : 'command',
    id,
    time: 0,
    title: change ? 'File changes' : `Run ${id}`,
    subtitle: '',
    status,
    blocks: [],
    files: change
      ? [{
          path: 'src/cart.ts',
          kind: 'update',
          added,
          removed,
        }]
      : [],
    tasks: [],
    raw: '{}',
    command: change ? undefined : `pnpm ${id}`,
  }
}

const shownSteps = shallowRef<ActivityArtifact[]>()
const shownCard = shallowRef<ActivityArtifact>()
const cardExpanded = ref(false)

/** The agent's steps between two messages; later calls change the steps shown. */
async function showSteps(steps: StepFixture[], active = false) {
  const first = !shownSteps.value
  shownSteps.value = steps.map(artifact)
  if (first) {
    const root = document.querySelector<HTMLElement>('#app')!
    root.replaceChildren()
    createApp({ render: () => h(AgentActions, { artifacts: shownSteps.value!, active }) }).mount(root)
  }

  await nextTick()
}

/** An activity card of a subagent's steps; later calls change the call shown. */
async function showCard(step: StepFixture, detail?: ActivityArtifact['detail']) {
  const first = !shownCard.value
  shownCard.value = { ...artifact(step), detail }
  if (first) {
    const root = document.querySelector<HTMLElement>('#app')!
    root.replaceChildren()
    createApp({
      render: () => h(ActivityArtifactCard, {
        artifact: shownCard.value!,
        active: false,
        expanded: cardExpanded.value,
        onToggle: () => { cardExpanded.value = !cardExpanded.value },
      }),
    }).provide(activityPathKey, () => '/chats/measurement/stream').mount(root)
  }

  await nextTick()
}

const nextTurn = ref(false)

async function interruptedCall(resume = false) {
  if (resume) {
    nextTurn.value = true
    await nextTick()
    return
  }

  const root = document.getElementById('app')!
  const groups = new ActivityGroups()
  const events: ChatEvent[] = [
    {
      id: 1,
      chatId: 'test',
      createdAt: 1,
      type: 'item.completed',
      text: '',
      payload: {
        item: {
          id: 'a',
          type: 'command_execution',
          command: 'echo done',
          exit_code: 0,
        },
      },
    },
    {
      id: 2,
      chatId: 'test',
      createdAt: 2,
      type: 'item.started',
      text: '',
      payload: {
        item: {
          id: 'b',
          type: 'command_execution',
          command: 'pnpm test',
          status: 'in_progress',
        },
      },
    },
    {
      id: 3,
      chatId: 'test',
      createdAt: 3,
      type: 'status',
      text: 'cancelled',
      timeline: true,
    },
    {
      id: 4,
      chatId: 'test',
      createdAt: 4,
      type: 'turn.started',
      text: '',
      timeline: true,
    },
  ]
  createApp({
    render() {
      const entries = activityEntries(nextTurn.value ? events : events.slice(0, 3), true, groups)
      const group = entries.find(entry => entry.kind === 'group')!
      return h(AgentActions, { key: group.id, artifacts: group.artifacts, active: nextTurn.value })
    },
  }).mount(root)
  await nextTick()
}

async function foldedTail(mixed = false) {
  function command(id: number, failed = false): ChatEvent {
    return {
      id,
      type: 'item.completed',
      chatId: 'measurement',
      createdAt: id,
      text: '',
      payload: {
        item: {
          id: String(id),
          type: 'command_execution',
          command: 'pnpm test',
          exit_code: failed ? 1 : 0,
          status: failed ? 'failed' : 'completed',
        },
      },
    }
  }

  const folded: ChatEvent = {
    id: 4,
    type: 'activity.folded',
    text: '',
    createdAt: 4,
    chatId: 'measurement',
    payload: {
      from: 2,
      first: 2,
      to: 4,
      count: 3,
      startedAt: 2,
      kinds: { command_execution: 3 },
    },
  }
  const calls = shallowRef(mixed ? [command(1, true), folded] : [folded])
  const replay = ref(0)
  const root = document.getElementById('app')!
  createApp({
    setup() {
      if (mixed)
        provideLiveMoments(() => 'measurement', () => false, () => replay.value)
      return () => h(ActivityFeed, {
        events: calls.value,
        timeline: [],
        active: false,
        agent: 'Cairn',
        task: 'Report',
        more: false,
        loading: false,
        trimmed: 0,
        chat: true,
        compactToolbar: true,
      })
    },
  }).mount(root)
  await new Promise(resolve => setTimeout(resolve, 800))
  replay.value++
  calls.value = unfoldEvents(calls.value, 4, [2, 3, 4].map(id => command(id)))
  await nextTick()
}

const harness = {
  interruptedCall,
  foldedTail,
  showSteps,
  showCard,
  startConversation,
  resumeWithSteer,
  publishReport,
  streamReply,
  sendMessage,
  deliverMessage,
  measure,
  scroll,
  algorithms,
  markdown,
  freshMarkdownHtml,
}

declare global {
  interface Window {
    chatRendering: typeof harness
  }
}

Object.assign(window, { chatRendering: harness })
