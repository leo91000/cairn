import type { ReplyValues } from './interactive-reply'
import interactive from '../../../packages/interactive/reply.js'

// Only the selected, local snapshot reaches a file. The print surface has no
// document supplied by the agent, external resources or script.
export async function exportReply(source: string, values: ReplyValues, id: string, format: 'csv' | 'json' | 'markdown' | 'pdf') {
  const output = JSON.parse(interactive(JSON.stringify({ source, values, export: format === 'pdf' ? 'markdown' : format })))
  if (typeof output.text !== 'string')
    throw new Error(output.error || 'Unable to export')
  if (format === 'markdown') {
    await navigator.clipboard.writeText(output.text)
    return
  }

  if (format === 'pdf') {
    const frame = document.createElement('iframe')
    frame.style.cssText = 'position:fixed;left:-200vw;top:0;width:800px;height:1100px'
    frame.title = 'Print results'
    document.body.append(frame)
    const page = frame.contentDocument!
    page.title = id
    const text = page.createElement('pre')
    text.style.cssText = 'white-space:pre-wrap;overflow-wrap:anywhere;font:12px/1.6 monospace'
    text.textContent = output.text
    page.body.append(text)
    frame.contentWindow!.addEventListener('afterprint', () => frame.remove(), { once: true })
    window.setTimeout(() => frame.remove(), 120000)
    frame.contentWindow!.print()
    return
  }

  const link = document.createElement('a')
  link.download = `${id}.${format}`
  link.href = URL.createObjectURL(new Blob([output.text], { type: format === 'csv' ? 'text/csv;charset=utf-8' : 'application/json' }))
  link.click()
  window.setTimeout(() => URL.revokeObjectURL(link.href), 30000)
}
