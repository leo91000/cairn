import { ref } from 'vue'

function fresh() {
  return {
    answers: ref<Record<string, Record<string, string[]>>>({}),
    comments: ref<Record<string, Record<string, string>>>({}),
    /** The field on screen, where they come one by one. */
    steps: ref<Record<string, number>>({}),
    sending: ref<Record<string, boolean>>({}),
    errors: ref<Record<string, string>>({}),
    submissions: new Map<string, { id: string, serialized: string }>(),
  }
}

let scope: string | undefined
let drafts = fresh()

/**
 * Answers being prepared, by question. They outlive the card, so opening another conversation
 * and coming back finds them again; they stay in this page's memory and leave with the account.
 */
export function questionDrafts(accountId: string, installationId: string) {
  const next = JSON.stringify([accountId, installationId])
  if (next !== scope) {
    scope = next
    drafts = fresh()
  }

  return drafts
}
