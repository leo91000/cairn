import type { ListHookRuleRunsOutput } from '../../../packages/contracts/generated/typescript/ListHookRuleRunsOutput'
import { onScopeDispose, shallowRef, watch } from 'vue'
import { listHookRuleRuns } from '../../../packages/contracts/generated/listHookRuleRuns'
import { api } from './api'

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
  let request = 0

  async function load() {
    const asked = period()
    const current = ++request
    if (!asked)
      return
    try {
      const output = await listHookRuleRuns(api, asked)
      if (current !== request)
        return
      runs.value = output
      error.value = ''
    }
    catch (cause) {
      if (current === request)
        error.value = (cause as Error).message || 'The runs could not be loaded.'
    }
  }

  watch(() => JSON.stringify(period() ?? null), () => {
    runs.value = undefined
    error.value = ''
    void load()
  }, { immediate: true })
  onScopeDispose(() => request++)

  return { runs, error, load }
}
