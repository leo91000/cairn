import { readFileSync } from 'node:fs'
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import {
  CASCADE,
  cascade,
  collapseOut,
  deliverableIdentity,
  EASE_SPRING,
  expandIn,
  firstMark,
  joined,
  liveMoments,
  OPENING_GRACE,
} from '../src/live-moments'
import { DURATION, EASE_SETTLE } from '../src/motion'

const signal = readFileSync(new URL('../src/styles/signal.css', import.meta.url), 'utf8')

let reduced = false

interface Recorded { keyframes: Keyframe[], options: KeyframeAnimationOptions, animation: { onfinish: (() => void) | null, cancel: () => void, cancelled: boolean } }

function element(style: Record<string, string> = {}) {
  const animations: Recorded[] = []
  return {
    animations,
    offsetHeight: 64,
    style: { overflow: '' },
    computed: {
      paddingTop: '12px',
      paddingBottom: '12px',
      marginTop: '0px',
      marginBottom: '12px',
      borderTopWidth: '1px',
      borderBottomWidth: '1px',
      opacity: '1',
      ...style,
    },
    animate(keyframes: Keyframe[], options: KeyframeAnimationOptions) {
      const animation = {
        onfinish: null,
        cancelled: false,
        cancel() {
          this.cancelled = true
        },
      }
      animations.push({ keyframes, options, animation })
      return animation
    },
  }
}

type Fake = ReturnType<typeof element>

beforeEach(() => {
  reduced = false
  vi.stubGlobal('matchMedia', (query: string) => ({ matches: reduced && query.includes('reduce') }))
  vi.stubGlobal('getComputedStyle', (target: Fake) => target.computed)
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('live moments', () => {
  it('keeps what a conversation opens with still, then lets later changes move', () => {
    let now = 1000
    const moments = liveMoments(() => now)
    moments.opened()
    expect(moments.live()).toBe(false)

    now += OPENING_GRACE
    expect(moments.live()).toBe(true)
    // History still catching up belongs to the opening.
    expect(moments.live(true)).toBe(false)

    // Another conversation opens.
    moments.opened()
    expect(moments.live()).toBe(false)
  })

  it('keeps every moment still with reduced motion', () => {
    let now = 0
    const moments = liveMoments(() => now)
    moments.opened()
    now += OPENING_GRACE
    reduced = true
    expect(moments.live()).toBe(false)
  })

  it('opens a moment from nothing to its full height, ending at rest', () => {
    const target = element()
    const done = vi.fn()
    expandIn(target as unknown as HTMLElement, done, true)

    const [{ keyframes, options, animation }] = target.animations as [Recorded]
    expect(keyframes[0]).toMatchObject({
      height: '0px',
      paddingTop: '0px',
      marginBottom: '0px',
      borderTopWidth: '0px',
      opacity: 0,
      transform: 'translateY(6px)',
    })
    expect(keyframes[1]).toMatchObject({
      height: '64px',
      paddingTop: '12px',
      marginBottom: '12px',
      borderTopWidth: '1px',
      opacity: 1,
      transform: 'none',
    })
    expect(options).toMatchObject({ duration: DURATION.base, easing: EASE_SETTLE })
    expect(target.style.overflow).toBe('hidden')
    expect(done).not.toHaveBeenCalled()

    animation.onfinish!()
    expect(done).toHaveBeenCalledOnce()
    expect(animation.cancelled).toBe(true)
    expect(target.style.overflow).toBe('')
  })

  it('closes a moment from where it stands, so an interrupted opening turns back smoothly', () => {
    const target = element()
    expandIn(target as unknown as HTMLElement, () => {}, true)
    // Half-way through opening.
    target.offsetHeight = 30
    target.computed.opacity = '0.5'
    const done = vi.fn()
    collapseOut(target as unknown as HTMLElement, done, true)

    expect(target.animations[0]!.animation.cancelled).toBe(true)
    const leaving = target.animations[1]!
    expect(leaving.keyframes[0]).toMatchObject({ height: '30px', opacity: 0.5 })
    expect(leaving.keyframes[1]).toMatchObject({ height: '0px', opacity: 0 })
    leaving.animation.onfinish!()
    expect(done).toHaveBeenCalledOnce()
  })

  it('shows and hides a moment at once when it was not observed live', () => {
    const target = element()
    const shown = vi.fn()
    const hidden = vi.fn()
    expandIn(target as unknown as HTMLElement, shown, false)
    collapseOut(target as unknown as HTMLElement, hidden, false)

    expect(target.animations).toHaveLength(0)
    expect(shown).toHaveBeenCalledOnce()
    expect(hidden).toHaveBeenCalledOnce()
  })

  it('lets new deliverables arrive one after another, each hidden until its turn', () => {
    const cards = [element(), element(), element()]
    cascade(cards as unknown as Element[])

    expect(cards.map(card => card.animations[0]!.options.delay)).toEqual([0, CASCADE.stagger, 2 * CASCADE.stagger])
    expect(CASCADE.stagger).toBe(60)
    const { keyframes, options } = cards[0]!.animations[0]!
    expect(keyframes[0]).toMatchObject({ opacity: 0, transform: 'translateY(8px) scale(0.97)' })
    expect(keyframes.at(-1)).toMatchObject({ opacity: 1, transform: 'none' })
    expect(options).toMatchObject({ duration: DURATION.slow, easing: EASE_SETTLE, fill: 'backwards' })
  })

  it('cascades only deliverables that joined, not a new version of a card', () => {
    const report = { messageId: 'm1', key: 'report.pdf' }
    const chart = { messageId: 'm1', key: 'chart.png' }
    const previous = [deliverableIdentity(report)]
    const current = [deliverableIdentity({ ...report }), deliverableIdentity(chart)]

    expect(joined(previous, current)).toEqual([deliverableIdentity(chart)])
    expect(joined(current, current)).toEqual([])
  })

  it('mirrors the spring token', () => {
    const declaration = signal.split('\n').find(line => line.trim().startsWith('--ease-spring:'))
    expect(declaration?.split(':')[1]?.replace(';', '').trim()).toBe(EASE_SPRING)
  })
})

describe('firstMark', () => {
  it('marks a moment once, even when its card mounts again', () => {
    expect(firstMark('outcome:a:1')).toBe(true)
    expect(firstMark('outcome:a:1')).toBe(false)
    expect(firstMark('outcome:a:2')).toBe(true)
  })
})
