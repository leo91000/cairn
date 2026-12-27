import {
  beforeEach,
  describe,
  expect,
  it,
} from 'vitest'
import { effectScope, ref } from 'vue'
import { useConversationSide } from '../src/conversation-side'

const questions = ref(false)
let side: ReturnType<typeof useConversationSide>

function shown() {
  return {
    panel: side.panelOpen.value,
    subagent: side.openedSubagent.value,
    questions: side.sideOpen.value,
    file: side.fileBeside.value,
  }
}

const nothing = {
  panel: false,
  subagent: null,
  questions: false,
  file: false,
}

beforeEach(() => {
  questions.value = false
  const scope = effectScope(true)
  side = scope.run(() => useConversationSide({
    questionsOpen: () => questions.value,
    closeQuestions: () => questions.value = false,
    closeFiles: () => side.fileBeside.value = false,
  }))!

  return () => scope.stop()
})

describe('the space beside a conversation', () => {
  it('opens and closes the panel', () => {
    expect(side.toggle()).toBe(true)
    expect(shown()).toEqual({ ...nothing, panel: true })
    expect(side.toggle()).toBe(false)
    expect(shown()).toEqual(nothing)
  })

  it('leads back to the panel from a subagent opened there, and to the conversation otherwise', () => {
    side.openPanel()
    side.openSubagent('one')
    side.openSubagent('two')
    expect(shown()).toEqual({ ...nothing, panel: true, subagent: 'two' })
    side.closeSubagent()
    expect(shown()).toEqual({ ...nothing, panel: true })

    side.closePanel()
    side.openSubagent('one')
    expect(shown()).toEqual({ ...nothing, subagent: 'one' })
    side.closeSubagent()
    expect(shown()).toEqual(nothing)
  })

  it('closes the panel under a subagent without closing the subagent', () => {
    side.openPanel()
    side.openSubagent('one')
    side.closePanel()
    expect(shown()).toEqual({ ...nothing, subagent: 'one' })
  })

  it('toggles a subagent away with the panel under it, or for the panel', () => {
    side.openPanel()
    side.openSubagent('one')
    expect(side.toggle()).toBe(false)
    expect(shown()).toEqual(nothing)

    side.openSubagent('one')
    expect(side.toggle()).toBe(true)
    expect(shown()).toEqual({ ...nothing, panel: true })
  })

  it('gives the space to side questions, and takes it back', () => {
    side.openPanel()
    side.openSubagent('one')
    side.fileBeside.value = true
    questions.value = true
    expect(shown()).toEqual({ ...nothing, questions: true })

    side.openSubagent('two')
    expect(questions.value).toBe(false)
    expect(shown()).toEqual({ ...nothing, subagent: 'two' })

    questions.value = true
    expect(side.toggle()).toBe(false)
    expect(questions.value).toBe(false)
    expect(shown()).toEqual(nothing)
  })

  it('brings back what a file covered', () => {
    side.fileBeside.value = true
    expect(side.toggle()).toBe(true)
    expect(shown()).toEqual({ ...nothing, panel: true })

    side.fileBeside.value = true
    expect(side.toggle()).toBe(true)
    expect(shown()).toEqual({ ...nothing, panel: true })

    side.openSubagent('one')
    side.fileBeside.value = true
    expect(side.toggle()).toBe(false)
    expect(shown()).toEqual({ ...nothing, panel: true, subagent: 'one' })

    questions.value = true
    side.fileBeside.value = true
    expect(side.toggle()).toBe(false)
    expect(shown()).toEqual({ ...nothing, questions: true })
  })

  it('leaves a file alone when the window becomes too narrow', () => {
    questions.value = true
    side.fileBeside.value = true
    side.clear()
    expect(questions.value).toBe(false)
    expect(shown()).toEqual({ ...nothing, file: true })
  })
})
