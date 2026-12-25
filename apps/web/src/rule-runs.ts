import type { ListHookRuleRunsOutput } from '../../../packages/contracts/generated/typescript/ListHookRuleRunsOutput'
import { onScopeDispose, shallowRef, watch } from 'vue'
import { listHookRuleRuns } from '../../../packages/contracts/generated/listHookRuleRuns'
import { api, ApiError } from './api'

export interface RunPeriod {
  from: number
  to: number
  ruleId?: string
}

/**
 * What the rules ran and will run in a period. A new period starts empty; reading the same one
 * again keeps what is shown until the answer arrives, or when none does.
 */
export function useRuleRuns(period: () => RunPeriod | undefined) {
  const runs = shallowRef<ListHookRuleRunsOutput>()
  const error = shallowRef('')
  /** An installation that was not updated yet keeps no such list: asking again changes nothing. */
  const outdated = shallowRef(false)
  let request = 0

  async function load() {
    const asked = period()
    const current = ++request
    if (!asked || outdated.value)
      return
    try {
      const output = await listHookRuleRuns(api, asked)
      if (current !== request)
        return
      runs.value = output
      error.value = ''
    }
    catch (cause) {
      if (current !== request)
        return
      // It reads this path as a rule named "runs".
      if (cause instanceof ApiError && [400, 404].includes(cause.status)) {
        outdated.value = true
        error.value = ''
        return
      }

      error.value = (cause as Error).message || 'The runs could not be loaded.'
    }
  }

  watch(() => JSON.stringify(period() ?? null), () => {
    runs.value = undefined
    error.value = ''
    outdated.value = false
    void load()
  }, { immediate: true })
  onScopeDispose(() => request++)

  return {
    runs,
    error,
    outdated,
    load,
  }
}
