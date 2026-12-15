import type { ChatView } from '../../../packages/contracts/chats'
import type { LiveBatch } from '../../../packages/contracts/live'

type FrameKind = 'list-page' | 'batch'

/**
 * One decoder per transport attempt. Discarding it drops every partial row,
 * page and batch. Only a complete batch can leave with a resumable cursor.
 */
export class LiveFrames {
  private split?: { kind: FrameKind, parts: string[] }
  private rows: ChatView[] = []

  private decode(kind: FrameKind, data: string) {
    const value = JSON.parse(data)
    if (!value || !Object.hasOwn(value, 'index')) {
      if (this.split)
        throw new Error('Incomplete stream fragment')
      return value
    }

    const split = this.split ??= { kind, parts: [] }
    if (kind !== split.kind || value.index !== split.parts.length
      || typeof value.data !== 'string' || !value.data || typeof value.last !== 'boolean') {
      throw new Error('Invalid stream fragment')
    }

    split.parts.push(value.data)
    if (!value.last)
      return undefined

    this.split = undefined
    const result = JSON.parse(split.parts.join(''))
    if (kind === 'batch')
      return result
    if (typeof result?.id !== 'string')
      throw new Error('Invalid conversation list row')
    return [result]
  }

  page(data: string) {
    const page = this.decode('list-page', data)
    if (page === undefined)
      return
    if (!Array.isArray(page) || !page.length || page.length > 256)
      throw new Error('Invalid conversation list page')
    this.rows.push(...page)
  }

  batch(data: string, id: string): LiveBatch | undefined {
    const batch = this.decode('batch', data) as LiveBatch | undefined
    if (batch === undefined)
      return
    if (!/^\d+$/.test(id))
      throw new Error('Invalid stream cursor')
    if (!Array.isArray(batch.events) || typeof batch.reset !== 'boolean' || typeof batch.more !== 'boolean')
      throw new Error('Invalid stream batch')

    // Transfer ownership before the consumer starts an asynchronous download.
    // A subsequent snapshot must never append rows to a batch already queued.
    if (this.rows.length || batch.state?.listCount !== undefined) {
      if (!batch.state || !this.rows.length || batch.state.listCount !== this.rows.length || batch.state.chats)
        throw new Error('Incomplete conversation list')
      batch.state.chats = this.rows
      delete batch.state.listCount
      this.rows = []
    }

    return batch
  }
}
