import DOMPurify from 'dompurify'
import { inertDocument } from './artifact-preview'
import { defuseStyleMarkup } from './deliverable-frame'

export function inertPage(content: string) {
  // Own instance, so its hook never reaches the app's other sanitizers.
  const pagePurifier = DOMPurify(window)
  pagePurifier.addHook('uponSanitizeElement', (node, data) => {
    if (data.tagName === 'style' && node instanceof HTMLStyleElement && node.textContent)
      node.textContent = defuseStyleMarkup(node.textContent)
  })
  const sanitized = pagePurifier.sanitize(content, {
    WHOLE_DOCUMENT: true,
    FORBID_TAGS: ['script', 'iframe', 'object', 'embed', 'base', 'meta', 'form'],
    FORBID_ATTR: ['href', 'xlink:href', 'action', 'formaction', 'target', 'ping'],
  })
  // DOMPurify removes doctypes. Keep CSS layout in standards mode after sanitizing.
  return inertDocument(`<!doctype html>${sanitized}`)
}
