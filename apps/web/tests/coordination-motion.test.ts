import type { Component } from 'vue'
import type { ActivityArtifact } from '../src/activity'
import type { AgentPlan, PlanStep } from '../src/agent-plan'
import type { SubagentState } from '../src/subagents'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import vue from '@vitejs/plugin-vue'
import ts from 'typescript'
import { createServer } from 'vite'
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  it,
} from 'vitest'
import * as Vue from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'
import { renderToString } from 'vue/server-renderer'
import { keyedPlanSteps } from '../src/agent-plan'
import { useLiveChanges } from '../src/live-changes'
import { provideLiveMoments } from '../src/live-moments'
import { useSubagentSettling } from '../src/subagents'

// Server rendering shows what a conversation opened at rest looks like.
const server = await createServer({
  configFile: false,
  plugins: [vue()],
  optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, watch: null },
  appType: 'custom',
})
const components: Record<string, Component> = {}
beforeAll(async () => {
  for (const name of ['PlanBar', 'PlanCard', 'PlanProgress', 'PlanSteps'])
    components[name] = (await server.ssrLoadModule(`/apps/web/src/components/${name}.vue`)).default
}, 30_000)
afterAll(() => server.close())

function serverRender(name: string, props: Record<string, unknown>) {
  return renderToString(Vue.createSSRApp({ render: () => Vue.h(components[name]!, props) }))
}

const step = (text: string, state: PlanStep['state']): PlanStep => ({ text, activeText: '', state })

// A live transition needs a component that keeps running: a client build of PlanSteps on a
// renderer that records each element's props.
interface HostNode {
  tag: string
  props: Record<string, any>
  children: HostNode[]
  parent?: HostNode
}

function node(tag = ''): HostNode {
  return Vue.markRaw({ tag, props: {}, children: [] })
}

const renderer = Vue.createRenderer<HostNode, HostNode>({
  createElement: tag => node(tag),
  createText: () => node(),
  createComment: () => node(),
  setText: () => {},
  setElementText: () => {},
  patchProp: (element, key, _, next) => {
    element.props[key] = next
  },
  parentNode: child => child.parent ?? null,
  nextSibling: child => child.parent?.children[child.parent.children.indexOf(child) + 1] ?? null,
  insert: (child, parent, anchor) => {
    child.parent = parent
    const index = anchor ? parent.children.indexOf(anchor) : parent.children.length
    parent.children.splice(index, 0, child)
  },
  remove: (child) => {
    const parent = child.parent
    if (parent) {
      parent.children.splice(parent.children.indexOf(child), 1)
      delete child.parent
    }
  },
})

function transpile(source: string) {
  return ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText
}

function run(code: string, require: (dependency: string) => unknown) {
  const module: { exports: Record<string, any> } = { exports: {} }
  runInNewContext(code, { exports: module.exports, module, require })
  return module.exports
}

const liveChanges = { useLiveChanges }
const planStepsSource = readFileSync(new URL('../src/components/PlanSteps.vue', import.meta.url), 'utf8')
const clientPlanSteps = run(transpile(compileScript(parse(planStepsSource).descriptor, { id: 'plan-steps', inlineTemplate: true }).content), (dependency) => {
  if (dependency === 'vue')
    return Vue
  if (dependency === '../agent-plan')
    return { keyedPlanSteps }
  if (dependency === '../live-changes')
    return liveChanges
  if (dependency === '../icons')
    return { X: 'i-lucide-x' }
  return { __esModule: true, default: { render: () => null } }
}).default as Component

function find(root: HostNode, test: (node: HostNode) => boolean): HostNode[] {
  return [...(test(root) ? [root] : []), ...root.children.flatMap(child => find(child, test))]
}

const classes = (element: HostNode) => Vue.normalizeClass(element.props.class)

describe('live changes', () => {
  it('announces only the changes it sees after the first read', async () => {
    const states = Vue.ref<[string, string][]>([['a', 'done'], ['b', 'pending']])
    const scope = Vue.effectScope()
    const changes = scope.run(() => useLiveChanges(() => states.value, (_, after) => after === 'done'))!

    expect(changes.has('a')).toBe(false)

    states.value = [['a', 'done'], ['b', 'done'], ['c', 'done']]
    await Vue.nextTick()
    expect(changes.has('a')).toBe(false)
    expect(changes.has('b')).toBe(true)
    // A key that joins already finished was never seen otherwise.
    expect(changes.has('c')).toBe(false)

    changes.settle('b')
    expect(changes.has('b')).toBe(false)
    scope.stop()
  })

  it('lets changes made or left unsettled while hidden rest', async () => {
    const states = Vue.ref<[string, string][]>([['a', 'pending'], ['b', 'pending']])
    const shown = Vue.ref(true)
    const scope = Vue.effectScope()
    const changes = scope.run(() => useLiveChanges(() => states.value, (_, after) => after === 'done', () => shown.value))!

    states.value = [['a', 'done'], ['b', 'pending']]
    await Vue.nextTick()
    expect(changes.has('a')).toBe(true)

    // Hidden before its mark settles, then a change made while hidden.
    shown.value = false
    states.value = [['a', 'done'], ['b', 'done']]
    await Vue.nextTick()
    shown.value = true
    await Vue.nextTick()
    expect(changes.has('a')).toBe(false)
    expect(changes.has('b')).toBe(false)
    scope.stop()
  })

  it('forgets a mark removed before animationend, including when switching subagents', async () => {
    const item = (id: string) => ({ id }) as ActivityArtifact
    const selected = Vue.ref(item('a'))
    const status = Vue.ref<SubagentState>('running')
    const scope = Vue.effectScope()
    const marks = scope.run(() => useSubagentSettling(() => [selected.value], () => status.value))!
    status.value = 'done'
    await Vue.nextTick()
    expect(marks.has('a')).toBe(true)
    selected.value = item('b')
    await Vue.nextTick()
    expect(marks.has('b')).toBe(false)
    selected.value = item('a')
    await Vue.nextTick()
    expect(marks.has('a')).toBe(false)
    scope.stop()
  })

  it('pops a subagent only when it reports back while shown', async () => {
    const states = Vue.ref<Record<string, SubagentState>>({ one: 'running', two: 'done', three: 'loading' })
    const agents = Object.keys(states.value).map(id => ({ id }) as ActivityArtifact)
    const scope = Vue.effectScope()
    const settling = scope.run(() => useSubagentSettling(() => agents, agent => states.value[agent.id]!))!

    states.value = { one: 'failed', two: 'done', three: 'done' }
    await Vue.nextTick()
    expect(settling.has('one')).toBe(true)
    expect(settling.has('two')).toBe(false)
    // Loading is not a state the subagent was seen in.
    expect(settling.has('three')).toBe(false)
    scope.stop()
  })
})

describe('plan steps', () => {
  it('shows a finished step with its check drawn and still', async () => {
    const html = await serverRender('PlanSteps', { steps: [step('Read', 'done'), step('Write', 'active')] })

    expect(html).toContain('data-testid="plan-step-check"')
    expect(html).toContain('d="m4 12 5 5L20 6"')
    expect(html).not.toContain('plan-step-finishing')
  })

  it('pops the mark and draws the check of a step that finishes live, once', async () => {
    const steps = Vue.shallowRef([step('Read', 'done'), step('Write', 'active')])
    const root = node('root')
    const app = renderer.createApp({ render: () => Vue.h(clientPlanSteps, { steps: steps.value }) })
    app.mount(root)

    const checks = () => find(root, element => element.props['data-testid'] === 'plan-step-check')
    expect(checks()).toHaveLength(1)
    expect(classes(checks()[0]!)).not.toContain('plan-step-finishing')

    steps.value = [step('Read', 'done'), step('Write', 'done')]
    await Vue.nextTick()
    expect(checks()).toHaveLength(2)
    expect(classes(checks()[0]!)).not.toContain('plan-step-finishing')
    expect(classes(checks()[1]!)).toContain('plan-step-finishing')

    // Once drawn, the check rests.
    const path = find(checks()[1]!, element => element.tag === 'path')[0]!
    path.props.onAnimationend()
    await Vue.nextTick()
    expect(classes(checks()[1]!)).not.toContain('plan-step-finishing')
    app.unmount()
  })

  it('keeps a live check with its step when an earlier step disappears', async () => {
    const steps = Vue.shallowRef([step('Drop', 'pending'), step('Build', 'active'), step('Build', 'pending')])
    const root = node('root')
    const app = renderer.createApp({ render: () => Vue.h(clientPlanSteps, { steps: steps.value }) })
    app.mount(root)
    steps.value = [step('Build', 'done'), step('Build', 'active')]
    await Vue.nextTick()
    const checks = find(root, element => element.props['data-testid'] === 'plan-step-check')
    expect(checks).toHaveLength(1)
    expect(classes(checks[0]!)).toContain('plan-step-finishing')
    find(checks[0]!, element => element.tag === 'path')[0]!.props.onAnimationcancel()
    await Vue.nextTick()
    expect(classes(checks[0]!)).not.toContain('plan-step-finishing')
    app.unmount()
  })

  it('keeps completions from opening history at rest', async () => {
    const steps = Vue.shallowRef([step('Write', 'active')])
    const root = node('root')
    const app = renderer.createApp({
      setup() {
        provideLiveMoments(() => 'conversation')
        return () => Vue.h(clientPlanSteps, { steps: steps.value })
      },
    })
    app.mount(root)
    steps.value = [step('Write', 'done')]
    await Vue.nextTick()
    const [check] = find(root, element => element.props['data-testid'] === 'plan-step-check')
    expect(classes(check!)).not.toContain('plan-step-finishing')
    app.unmount()
  })

  it('keeps the check still where motion is reduced', () => {
    const style = parse(planStepsSource).descriptor.styles[0]!.content
    const reduced = style.slice(style.indexOf('prefers-reduced-motion: reduce'))

    expect(reduced).toContain('.plan-step-finishing path')
    expect(reduced).toContain('animation: none')
  })
})

describe('plan progress', () => {
  it('fills the segments of finished steps from the left, at rest when shown', async () => {
    const html = await serverRender('PlanProgress', { steps: [step('Read', 'done'), step('Write', 'active'), step('Ship', 'pending')] })
    const fills = [...html.matchAll(/<span class="([^"]*)" data-testid="plan-segment-fill"/g)].map(match => match[1]!)

    expect(fills).toHaveLength(3)
    expect(fills[0]).toContain('scale-x-100')
    expect(fills[1]).toContain('scale-x-0')
    expect(fills[2]).toContain('scale-x-0')
    for (const fill of fills) {
      expect(fill).toContain('origin-left')
      expect(fill).toContain('transition-transform duration-(--duration-slow) ease-(--ease-settle)')
      expect(fill).toContain('motion-reduce:transition-none')
    }
  })
})

describe('plan header and ring', () => {
  const plan = (states: PlanStep['state'][]): AgentPlan => ({
    steps: states.map((state, index) => step(`Step ${index}`, state)),
    explanation: '',
    time: 1,
    updatedAt: 1,
  })

  it('crossfades the list into the check of a completed plan', async () => {
    const live = await serverRender('PlanCard', { plan: plan(['done', 'active']), live: true })
    const complete = await serverRender('PlanCard', { plan: plan(['done', 'done']), live: false })
    const icons = (html: string) => [...html.slice(html.indexOf('data-testid="plan-mark"')).matchAll(/<i [^>]*class="([^"]*)"/g)].slice(0, 2).map(match => match[1]!)

    const [listing, check] = icons(live)
    expect(listing).toContain('i-lucide-list-todo')
    expect(listing).not.toContain('opacity-0')
    expect(check).toContain('i-lucide-check')
    expect(check).toContain('scale-60 opacity-0')
    expect(check).toContain('ease-(--ease-spring)')

    const [done, shown] = icons(complete)
    expect(done).toContain('opacity-0')
    expect(shown).not.toContain('opacity-0')
    expect(complete).toContain('Plan complete')
  })

  it('sweeps the bar\'s ring through a registered percentage', async () => {
    const html = await serverRender('PlanBar', { plan: plan(['done', 'active', 'pending', 'pending']) })
    const style = parse(readFileSync(new URL('../src/components/PlanBar.vue', import.meta.url), 'utf8')).descriptor.styles[0]!.content

    expect(html).toMatch(/class="plan-ring[^"]*" style="--plan-ring:25%;"/)
    expect(style).toContain('@property --plan-ring')
    expect(style).toContain('transition: --plan-ring var(--duration-slow) var(--ease-settle)')
    expect(style.slice(style.indexOf('prefers-reduced-motion: reduce'))).toContain('transition: none')
  })
  it('sweeps a waiting group\'s ring the same way', () => {
    const style = parse(readFileSync(new URL('../src/components/ChatWaitCard.vue', import.meta.url), 'utf8')).descriptor.styles[0]!.content

    expect(style).toContain('@property --wait-ring')
    expect(style).toContain('transition: --wait-ring var(--duration-slow) var(--ease-settle)')
    expect(style.slice(style.indexOf('prefers-reduced-motion: reduce'))).toContain('transition: none')
  })
})
