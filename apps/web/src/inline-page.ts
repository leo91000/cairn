import type { Deliverable } from '../../../packages/contracts/artifacts'
import { defineCustomElement } from 'vue'
import InlinePage from './components/InlinePage.ce.vue'
import { artifactUrl } from './deliverables'

// The Markdown reconciler compares light DOM. Keep the running frame in a shadow
// root so streaming the next paragraph neither resets it nor copies its contents.
export function inlinePage(item: Deliverable, label: string) {
  const link = document.createElement('a')
  link.textContent = label
  link.href = artifactUrl(item)
  if (item.size > 512 * 1024)
    return link

  const name = 'cairn-html-preview'
  if (!customElements.get(name))
    customElements.define(name, defineCustomElement(InlinePage))
  const preview = document.createElement(name)
  // Only a resolved Markdown reference may supply a page, never raw attributes.
  Object.assign(preview, { page: { url: link.href, label } })
  preview.append(link)
  return preview
}
