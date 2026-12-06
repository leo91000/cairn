import type { Component } from 'vue'
import type { SideQuestionIndicator } from '../src/side-questions'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import {
  afterEach,
  expect,
  it,
  vi,
} from 'vitest'
import * as vue from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'

const source = readFileSync(new URL('../src/components/SideQuestionButton.vue', import.meta.url), 'utf8')
const script = compileScript(parse(source).descriptor, { id: 'side-question-button', inlineTemplate: true }).content
const code = ts.transpileModule(script, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText
const componentModule: { default?: Component } = {}
runInNewContext(code, {
  exports: componentModule,
  document: { get activeElement() { return document.activeElement } },
  require: (dependency: string) => {
    if (dependency === 'vue')
      return vue
    if (dependency === '../icons')
      return { MessageSquareQuote: 'message-square-quote' }
    return { __esModule: true, default: { render: () => null } }
  },
})

interface HostNode {
  children: HostNode[]
  parent?: HostNode
}

function node(): HostNode {
  return vue.markRaw({ children: [] })
}

const renderer = vue.createRenderer<HostNode, HostNode>({
  createElement: node,
  createText: node,
  createComment: node,
  setText: () => {},
  setElementText: () => {},
  patchProp: () => {},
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

afterEach(() => vi.unstubAllGlobals())

it.each([true, false])('identifies the departing trigger during the leave transition only if it owns focus (focused=%s)', async (focused) => {
  const root = node()
  const working = vue.ref(true)
  const moveFocus = vi.fn()
  const indicator: SideQuestionIndicator = {
    kind: 'idle',
    label: 'Ask a side question',
    badge: null,
    badgeTone: null,
  }
  let finishLeave: (() => void) | undefined
  const app = renderer.createApp({
    setup: () => () => vue.h(vue.Transition, {
      css: false,
      onLeave: (_element: Element, done: () => void) => { finishLeave = done },
    }, () => working.value ? vue.h('div', [vue.h(componentModule.default!, { indicator, onMoveFocus: moveFocus })]) : null),
  })

  app.mount(root)
  try {
    const row = root.children[0]!
    const button = row.children[0]!
    vi.stubGlobal('document', { body: root, activeElement: focused ? button : root })

    working.value = false
    await vue.nextTick()

    // Vue has unmounted the component, but leaves its focused DOM in the working row until done().
    expect(row.parent).toBe(root)
    expect(button.parent).toBe(row)
    expect(finishLeave).toBeTypeOf('function')
    if (focused) {
      expect(moveFocus).toHaveBeenCalledTimes(1)
      expect(moveFocus.mock.calls[0]![0]).toBe(button)
    }
    else {
      expect(moveFocus).not.toHaveBeenCalled()
    }

    finishLeave?.()
    expect(row.parent).toBeUndefined()
  }
  finally {
    app.unmount()
  }
})
