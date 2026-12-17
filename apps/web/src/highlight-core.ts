import hljs from 'highlight.js/lib/core'
import javascript from 'highlight.js/lib/languages/javascript'
import json from 'highlight.js/lib/languages/json'

// Rule pages only need these two grammars. Markdown registers the rest.
hljs.registerLanguage('javascript', javascript)
hljs.registerLanguage('json', json)

export const highlightLimit = 64_000

export function highlight(code: string, language = 'plaintext') {
  if (code.length <= highlightLimit && hljs.getLanguage(language))
    return hljs.highlight(code, { language, ignoreIllegals: true }).value
  return code.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
}
