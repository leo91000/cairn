import { notify } from './api'
import { Copy, Maximize2, X } from './icons'
import { cloneReplyTable, MarkdownPreviews } from './markdown-media'
import { tableCsv, tableHtml } from './table-csv'
import { iconBase } from './ui'

function button(label: string, icon: string) {
  const action = document.createElement('button')
  action.type = 'button'
  action.title = label
  action.setAttribute('aria-label', label)
  const glyph = document.createElement('i')
  glyph.className = `${iconBase} ${icon}`
  glyph.setAttribute('aria-hidden', 'true')
  action.append(glyph)
  return action
}

// Register controls after sanitization. Raw HTML cannot opt into clipboard actions.
const grids = new WeakSet<Element>()

export function prepareReplyTables(container: HTMLElement, marker: string) {
  for (const scroll of container.querySelectorAll('.markdown-table')) {
    const table = scroll.firstElementChild
    if (!(table instanceof HTMLTableElement) || !table.hasAttribute(marker) || !table.tHead?.rows[0]?.cells.length)
      continue
    table.removeAttribute(marker)
    // Keep an image label even if its preview subsequently fails or becomes a video,
    // and keep line breaks as lines inside the exported field.
    for (const cell of table.querySelectorAll('td,th')) {
      if (!cell.querySelector('img,span,br'))
        continue
      const copy = cell.cloneNode(true) as HTMLElement
      for (const img of copy.querySelectorAll('img'))
        img.replaceWith(img.alt)
      for (const br of copy.querySelectorAll('br'))
        br.replaceWith('\n')
      cell.setAttribute('data-export', copy.textContent)
    }

    const grid = document.createElement('div')
    grid.className = 'reply-grid'
    const tools = document.createElement('div')
    tools.className = 'grid-actions'
    tools.append(button('Copy CSV', Copy), button('Expand table', Maximize2))
    scroll.replaceWith(grid)
    grid.append(tools, scroll)
    grids.add(grid)
  }
}

function widths(table: HTMLTableElement) {
  const header = table.tHead!.rows[0]!
  // Sample once. Subsequent fragments must not shift a column under the finger.
  return Array.from(header.cells, (cell, i) => {
    const length = Math.max(cell.textContent.length, table.rows[1]?.cells[i]?.textContent.length ?? 0)
    return Math.max(9, Math.min(24, length + 2))
  })
}

// On a narrow pane, scale the table so a column boundary meets the right edge:
// the first view never ends on a sliver of a column.
export function tableWidth(weights: number[], width: number) {
  const slots = Math.max(1, Math.floor(width / 84))
  if (weights.length <= slots)
    return width

  const total = weights.reduce((sum, weight) => sum + weight, 0)
  const natural = width / slots * weights.length
  const narrowest = Math.min(...weights) / total
  let best = natural
  let distance = Infinity
  let edge = 0
  for (const weight of weights.slice(0, -1)) {
    edge += weight / total
    const scaled = width / edge
    const change = Math.abs(Math.log(scaled / natural))
    if (narrowest * scaled >= 72 && change < distance) {
      best = scaled
      distance = change
    }
  }

  return best
}

// Each column's share of the table width, in percent. Columns that fit get an
// even minimum and share the spare room by weight.
export function columnShares(weights: number[], width: number) {
  const total = weights.reduce((sum, weight) => sum + weight, 0)
  const slots = Math.max(1, Math.floor(width / 84))
  if (weights.length > slots)
    return weights.map(weight => 100 * weight / total)
  return weights.map(weight => 100 * (1 / slots + (1 - weights.length / slots) * weight / total))
}

export class ReplyTables {
  constructor(private reconcile: (element: HTMLElement, next: HTMLElement, animate: boolean) => void) {}
  private panels = new Map<HTMLElement, () => void>()
  private sizes = new WeakMap<HTMLTableElement, number[]>()
  private paneWidths = new WeakMap<HTMLElement, number>()
  private sharedWidths = new WeakMap<HTMLTableElement, number>()
  private picked = new WeakMap<HTMLTableElement, number>()
  private modal?: {
    original: HTMLElement
    dialog: HTMLDialogElement
    grid: HTMLElement
    previews: MarkdownPreviews
  }

  private viewport?: HTMLElement
  private resize = new ResizeObserver(() => {
    for (const panel of this.panels.keys()) {
      const area = panel.lastElementChild as HTMLElement
      this.paneWidths.set(area, area.clientWidth)
    }

    this.position()
  })

  private position = () => {
    // Restore every width before reading layout. Laying out the reconciled table
    // without its width would clamp the reader's horizontal scroll position.
    for (const panel of this.panels.keys()) {
      const area = panel.lastElementChild as HTMLElement
      const table = area.firstElementChild as HTMLTableElement
      let width = this.paneWidths.get(area)
      if (width === undefined) {
        width = area.clientWidth
        this.paneWidths.set(area, width)
      }

      const weights = this.sizes.get(table)!
      const total = tableWidth(weights, width)
      // A table that fits follows its pane in CSS, without waiting for a resize callback.
      table.style.minWidth = total > width ? `${total}px` : '100%'
      const shares = columnShares(weights, width)
      if (this.sharedWidths.get(table) !== width) {
        this.sharedWidths.set(table, width)
        for (const [index, cell] of [...table.tHead!.rows[0]!.cells].entries())
          cell.style.width = index < shares.length ? `${shares[index]}%` : ''
      }

      // Pin the first column only while it leaves room to scroll the others.
      panel.classList.toggle('pin-first', total * shares[0]! / 100 < width * 0.6)
    }

    // Inline headings stick just below any floating conversation controls.
    const inset = this.viewport ? Number.parseFloat(getComputedStyle(this.viewport).scrollPaddingTop) || 0 : 0
    const top = (this.viewport?.getBoundingClientRect().top ?? 0) + inset
    for (const panel of this.panels.keys()) {
      const area = panel.lastElementChild as HTMLElement
      const { scrollLeft, scrollWidth, clientWidth } = area
      panel.classList.toggle('more-left', scrollLeft > 1)
      panel.classList.toggle('more-right', scrollWidth - clientWidth - scrollLeft > 1)

      const table = area.firstElementChild as HTMLTableElement
      const head = table.tHead
      if (!head || panel === this.modal?.grid)
        continue
      const shift = Math.min(top - table.getBoundingClientRect().top, table.offsetHeight - head.offsetHeight)
      head.style.transform = shift > 0 ? `translateY(${shift}px)` : ''
    }
  }

  // Restore canonical HTML before comparing sanitized snapshots.
  reset() {
    this.viewport?.removeEventListener('scroll', this.position)
    this.resize.disconnect()
    for (const dispose of this.panels.values())
      dispose()
    this.panels.clear()
  }

  destroy() {
    this.reset()
    this.modal?.dialog.close()
    this.modal?.dialog.remove()
    this.modal = undefined
  }

  refresh(root: HTMLElement, animate = false) {
    const originals = [...root.querySelectorAll<HTMLElement>('.reply-grid')].filter(grid => grids.has(grid))
    if (this.modal && !originals.includes(this.modal.original))
      this.destroy()
    if (!originals.length)
      return

    this.viewport = root.closest<HTMLElement>('.activity-scroll') ?? undefined
    this.viewport?.addEventListener('scroll', this.position, { passive: true })
    for (const grid of originals) {
      if (grid === this.modal?.original) {
        const expanded = this.modal.grid
        const pane = expanded.lastElementChild!
        const original = grid.lastElementChild!.firstElementChild as HTMLTableElement
        const next = document.createElement('div')
        next.append(cloneReplyTable(original, this.modal.previews))
        this.reconcile(pane as HTMLElement, next, animate)
        const copy = pane.firstElementChild as HTMLTableElement
        this.picked.set(copy, this.picked.get(original) ?? -1)
        this.sizes.set(copy, this.sizes.get(original) ?? widths(original))
        this.attach(expanded, original)
      }

      this.attach(grid)
    }

    this.position()
  }

  private attach(grid: HTMLElement, original?: HTMLTableElement) {
    const controls = grid.firstElementChild!
    const area = grid.lastElementChild as HTMLElement
    const table = area.firstElementChild as HTMLTableElement
    const head = table.tHead!
    const cells = [...head.rows[0]!.cells]
    const styles = [table, head, ...cells].map(el => [el, el.getAttribute('style')] as const)
    const sizes = this.sizes.get(table) ?? widths(table)
    this.sizes.set(table, sizes)
    const controller = new AbortController()
    const { signal } = controller
    const mark = (index: number) => {
      const picked = table.querySelector('.row-picked')
      picked?.classList.remove('row-picked')
      if (picked?.className === '')
        picked.removeAttribute('class')
      table.rows[index]?.classList.add('row-picked')
      this.picked.set(table, index)
    }

    mark(this.picked.get(table) ?? -1)
    area.addEventListener('scroll', this.position, { passive: true, signal })
    this.resize.observe(area)
    this.resize.observe(table)

    // The expanded copy sits outside the reply, so its links go through the reply's handler.
    if (original) {
      table.addEventListener('click', (event) => {
        const link = event.target instanceof Element ? event.target.closest('a') : null
        const cell = link?.closest<HTMLTableCellElement>('td,th')
        const row = cell?.parentElement
        if (!link || !cell || !(row instanceof HTMLTableRowElement) || event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)
          return

        const position = [...cell.querySelectorAll('a')].indexOf(link)
        const twin = original.rows[row.rowIndex]?.cells[cell.cellIndex]?.querySelectorAll('a')[position]
        if (twin?.getAttribute('href') !== link.getAttribute('href'))
          return
        event.preventDefault()
        twin!.click()
      }, { signal })
    }

    table.addEventListener('click', (event) => {
      if (!(event.target instanceof Element) || event.target.closest('a,button,input') || !getSelection()?.isCollapsed)
        return
      const row = event.target.closest('tbody tr')
      if (row instanceof HTMLTableRowElement && row.closest('table') === table) {
        const index = this.picked.get(table) === row.rowIndex ? -1 : row.rowIndex
        mark(index)
        if (original)
          this.picked.set(original, index)
      }
    }, { signal })
    controls.firstElementChild!.addEventListener('click', async () => {
      const rows = [...table.rows].map(row => [...row.cells].map(cell => cell.getAttribute('data-export') ?? cell.textContent))
      const csv = tableCsv(rows)
      try {
        if (typeof ClipboardItem === 'undefined' || !navigator.clipboard.write) {
          await navigator.clipboard.writeText(csv)
        }
        else {
          await navigator.clipboard.write([new ClipboardItem({
            'text/plain': new Blob([csv], { type: 'text/plain' }),
            'text/html': new Blob([tableHtml(rows)], { type: 'text/html' }),
          })])
        }

        notify('Table copied as CSV')
      }
      catch { notify('Clipboard unavailable. Select the table to copy it.') }
    }, { signal })

    if (!original) {
      controls.lastElementChild!.addEventListener('click', () => {
        const root = grid.closest<HTMLElement>('.markdown')!
        const dialog = document.createElement('dialog')
        dialog.className = 'reply-overlay activity-message'
        dialog.setAttribute('aria-label', 'Expanded table')
        const expanded = document.createElement('div')
        expanded.className = 'reply-grid'
        const tools = controls.cloneNode(true) as HTMLElement
        const close = button('Close table', X)
        tools.lastElementChild!.replaceWith(close)
        close.addEventListener('click', () => dialog.close())
        expanded.append(tools, area.cloneNode(false))
        const body = document.createElement('div')
        body.className = 'markdown'
        body.append(expanded)
        dialog.append(body)
        root.parentElement!.append(dialog)
        // The expanded players have their own network and playback lifecycle.
        this.modal = {
          original: grid,
          dialog,
          grid: expanded,
          previews: new MarkdownPreviews(),
        }
        dialog.addEventListener('close', () => {
          dialog.remove()
          if (this.modal?.dialog === dialog) {
            this.modal = undefined
            this.reset()
            this.refresh(root)
          }
        })
        this.reset()
        dialog.showModal()
        this.refresh(root)
        close.focus()
      }, { signal })
    }

    this.panels.set(grid, () => {
      controller.abort()
      this.sharedWidths.delete(table)
      grid.classList.remove('more-left', 'more-right', 'pin-first')
      const picked = table.querySelector('.row-picked')
      picked?.classList.remove('row-picked')
      if (picked?.className === '')
        picked.removeAttribute('class')
      for (const [el, style] of styles) {
        // Chromium can serialise a CSSOM-written inline style back as style="" after removal.
        if (style === null) {
          // Serialise the CSSOM edits first. Otherwise Chromium recreates style=""
          // after removal and the next comparison replaces the whole table.
          el.getAttribute('style')
          el.removeAttribute('style')
        }
        else {
          el.setAttribute('style', style)
        }
      }
    })
  }
}
