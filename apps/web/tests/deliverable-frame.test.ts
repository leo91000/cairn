import { describe, expect, it } from 'vitest'
import { feedDeliverableFrame } from '../src/deliverable-frame'

function fixture() {
  const host = new EventTarget() as unknown as Window
  const sent: Array<{ message: unknown, origin: string }> = []
  const target = { postMessage: (message: unknown, origin: string) => sent.push({ message, origin }) }
  const frame = { contentWindow: target } as unknown as HTMLIFrameElement
  const announce = (source: unknown, origin = 'null', type = 'cairn:deliverable-ready') => {
    const event = new Event('message')
    Object.assign(event, { data: { type }, origin, source })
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
  it('sends the page once, after the sandboxed loader announces itself', () => {
    const {
      host,
      sent,
      target,
      frame,
      announce,
    } = fixture()
    feedDeliverableFrame(frame, '<h1>Page</h1>', host)
    expect(sent).toEqual([])

    announce(target)
    announce(target)
    expect(sent).toEqual([{ message: { type: 'cairn:deliverable-render', html: '<h1>Page</h1>' }, origin: '*' }])
  })

  it('ignores other windows, non-opaque origins and unrelated messages', () => {
    const {
      host,
      sent,
      target,
      frame,
      announce,
    } = fixture()
    feedDeliverableFrame(frame, '<p>Secret</p>', host)

    announce({ postMessage() {} })
    announce(target, 'https://cairnusercontent.com')
    announce(target, 'null', 'other')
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
    const stop = feedDeliverableFrame(frame, '<p>Page</p>', host)
    stop()
    announce(target)
    expect(sent).toEqual([])
  })
})
