import type { PluginConnection } from './plugins'
import { ref, shallowRef, watch } from 'vue'
import { getAgentPluginGrants } from '../../../packages/contracts/generated/getAgentPluginGrants'
import { api, listKnown, state } from './api'

/** The catalog lists full grants only. Supplement the display without changing the grants used by the editor. */
export function usePluginAgentDisplay(needed: () => boolean) {
  const selected = shallowRef(new Map<string, string[]>())
  const grantStatus = ref('')

  watch([
    needed,
    () => state.installationRole,
    () => listKnown('agents'),
    () => JSON.stringify(state.agents.map(agent => [agent.id, agent.revision])),
  ], async ([show, role, known], _, onCleanup) => {
    selected.value = new Map()
    grantStatus.value = ''
    if (!show || role !== 'owner')
      return
    if (!known) {
      grantStatus.value = 'Agent access unknown'
      return
    }

    let current = true
    onCleanup(() => current = false)
    grantStatus.value = 'Checking agent access…'
    const reads = await Promise.allSettled(state.agents.map(agent => getAgentPluginGrants(api, { agentId: agent.id })))
    if (!current)
      return

    const byInstance = new Map<string, string[]>()
    grantStatus.value = ''
    for (const read of reads) {
      if (read.status === 'rejected') {
        grantStatus.value = 'Some agent access unavailable'
        continue
      }

      for (const grant of read.value.grants) {
        if (grant.access.type === 'selected') {
          const agents = byInstance.get(grant.instanceId) ?? []
          agents.push(read.value.agentId)
          byInstance.set(grant.instanceId, agents)
        }
      }
    }

    selected.value = byInstance
  }, { immediate: true })

  function agentIds(connection: PluginConnection) {
    return [...new Set([...(connection.agentIds ?? []), ...(selected.value.get(connection.id) ?? [])])]
  }

  return { agentIds, grantStatus }
}
