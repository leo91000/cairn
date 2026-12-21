import {
  describe,
  expect,
  it,
  vi,
} from 'vitest'
import { defuseStyleMarkup, feedDeliverableFrame } from '../src/deliverable-frame'

function fixture() {
  const host = new EventTarget() as unknown as Window
  const sent: Array<{ message: unknown, origin: string }> = []
  const target = { postMessage: (message: unknown, origin: string) => sent.push({ message, origin }) }
  const frame = Object.assign(new EventTarget(), { contentWindow: target, src: 'https://cairnusercontent.com/?frame=frame-1' }) as unknown as HTMLIFrameElement
  const announce = (source: unknown, origin = 'null', type = 'cairn:deliverable-ready', name = 'frame-1') => {
    const event = new Event('message')
    Object.assign(event, { data: { type, frame: name }, origin, source })
    host.dispatchEvent(event)
  }

  return {
    host,
    sent,
    target,
    frame,
    announce,
  }
}

describe('deliverable frame', () => {
  it('sends the page each time the sandboxed loader announces itself', () => {
    const {
      host,
      sent,
      target,
      frame,
      announce,
    } = fixture()
    const onReady = vi.fn()
    feedDeliverableFrame(frame, '<h1>Page</h1>', { host, onReady })
    expect(onReady).not.toHaveBeenCalled()
    expect(sent).toEqual([])

    announce(target)
    expect(sent).toEqual([{ message: { type: 'cairn:deliverable-render', html: '<h1>Page</h1>' }, origin: '*' }])
    announce(target)
    expect(sent).toHaveLength(2)
    expect(onReady).toHaveBeenCalledOnce()
  })

  it('ignores other windows, non-opaque origins and unrelated messages', () => {
    const {
      host,
      sent,
      target,
      frame,
      announce,
    } = fixture()
    feedDeliverableFrame(frame, '<p>Secret</p>', { host })

    announce({ postMessage() {} })
    announce(target, 'https://cairnusercontent.com')
    announce(target, 'null', 'other')
    // A site the frame navigated to: same window and opaque origin, unknown name.
    announce(target, 'null', 'cairn:deliverable-ready', '')
    announce(target, 'null', 'cairn:deliverable-ready', 'guess')
    expect(sent).toEqual([])
  })

  it('stops listening when the frame goes away', () => {
    const {
      host,
      sent,
      target,
      frame,
      announce,
    } = fixture()
    const stop = feedDeliverableFrame(frame, '<p>Page</p>', { host })
    stop()
    announce(target)
    expect(sent).toEqual([])
  })

  it('reports a loader that never announces itself, unless it does in time', () => {
    vi.useFakeTimers()
    try {
      const silent = fixture()
      let unavailable = 0
      feedDeliverableFrame(silent.frame, '<p>Page</p>', { host: silent.host, onUnavailable: () => unavailable++, timeoutMs: 1000 })
      vi.advanceTimersByTime(1000)
      expect(unavailable).toBe(1)

      const ready = fixture()
      feedDeliverableFrame(ready.frame, '<p>Page</p>', { host: ready.host, onUnavailable: () => unavailable++, timeoutMs: 1000 })
      ready.announce(ready.target)
      vi.advanceTimersByTime(1000)
      expect(unavailable).toBe(1)

      const closed = fixture()
      const stop = feedDeliverableFrame(closed.frame, '<p>Page</p>', { host: closed.host, onUnavailable: () => unavailable++, timeoutMs: 1000 })
      stop()
      vi.advanceTimersByTime(1000)
      expect(unavailable).toBe(1)
    }
    finally {
      vi.useRealTimers()
    }
  })

  it('reports a frame that loaded without a loader soon after it loads, not after it announced', () => {
    vi.useFakeTimers()
    try {
      let unavailable = 0
      const broken = fixture()
      feedDeliverableFrame(broken.frame, '<p>Page</p>', { host: broken.host, onUnavailable: () => unavailable++, loadGraceMs: 100 })
      broken.frame.dispatchEvent(new Event('load'))
      vi.advanceTimersByTime(100)
      expect(unavailable).toBe(1)

      const working = fixture()
      feedDeliverableFrame(working.frame, '<p>Page</p>', { host: working.host, onUnavailable: () => unavailable++, loadGraceMs: 100 })
      working.announce(working.target)
      working.frame.dispatchEvent(new Event('load'))
      vi.advanceTimersByTime(20000)
      expect(unavailable).toBe(1)
    }
    finally {
      vi.useRealTimers()
    }
  })
})

describe('defuseStyleMarkup', () => {
  it('keeps the meaning of every < DOMPurify would reject', () => {
    expect(defuseStyleMarkup(`@property --p { syntax: '<number>' }`)).toBe(`@property --p { syntax: '\\3c number>' }`)
    expect(defuseStyleMarkup('a::after { content: "</b>" }')).toBe('a::after { content: "\\3c /b>" }')
    expect(defuseStyleMarkup('@media (width<48rem){h1{color:red}}')).toBe('@media (width< 48rem){h1{color:red}}')
    expect(defuseStyleMarkup('/* <b> */ @media (width < 600px) {}')).toBe('/* \\3c b> */ @media (width < 600px) {}')
    expect(defuseStyleMarkup(`a { content: 'it\\'s <i>' }`)).toBe(`a { content: 'it\\'s \\3c i>' }`)
    // `*/*` closes a comment before a universal selector, as minifiers emit.
    expect(defuseStyleMarkup('/* reset */*{margin:0} @media (width<48rem){h1{color:red}}')).toBe('/* reset */*{margin:0} @media (width< 48rem){h1{color:red}}')
    expect(defuseStyleMarkup(`/*/ it's */ @media (width<1px){}`)).toBe(`/*/ it's */ @media (width< 1px){}`)
    expect(defuseStyleMarkup('a{content:"\\<b>"}')).toBe('a{content:"\\3c b>"}')
    expect(defuseStyleMarkup('.a\\<b{x:y} .q\\"{x:y} @media (width<48rem){}')).toBe('.a\\3c b{x:y} .q\\"{x:y} @media (width< 48rem){}')
    expect(defuseStyleMarkup('a{background:url(x\\)<b)}')).toBe('a{background:url(x\\)%3Cb)}')
    expect(defuseStyleMarkup('<!-- h1{color:red} -->')).toBe('     h1{color:red} -->')
    expect(defuseStyleMarkup('a{background:url(data:image/svg+xml;utf8,<svg/>)} b{c:d<e}')).toBe('a{background:url(data:image/svg+xml;utf8,%3Csvg/>)} b{c:d< e}')
  })
})
