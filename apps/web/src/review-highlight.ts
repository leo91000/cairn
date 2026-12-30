import { fileLanguage } from './activity-command'
import { highlight } from './highlight'

// Long generated lines and unsupported grammars stay literal and selectable.
export function reviewHighlight(path: string, text: string) {
  if (!text || text.length > 512 || text === '[redacted]')
    return
  const language = fileLanguage(path)
  if (language !== 'plaintext')
    return highlight(text, language)
}
