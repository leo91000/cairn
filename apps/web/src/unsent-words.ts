import { watch } from 'vue'
import { pageSession } from './page-previews'

/** Words typed for an agent and not given yet, for each place that asks for them. They leave with the page or the account. */
export const unsentWords = new Map<string, string>()

watch(pageSession, () => unsentWords.clear(), { flush: 'sync' })
