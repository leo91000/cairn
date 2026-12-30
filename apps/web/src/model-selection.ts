import type { Provider } from '../../../packages/contracts/accounts'
import type { CodingAgentModel } from '../../../packages/contracts/models'

/** ACP model IDs start with the pinned account ID and a slash. */
export function sameAcpInstance(saved: string, candidate: string): boolean {
  const separator = saved.indexOf('/')
  return separator > 0 && separator < saved.length - 1
    && candidate.startsWith(saved.slice(0, separator + 1)) && candidate.length > separator + 1
}

function stripContextVariant(value: string): string {
  const lower = value.toLowerCase()
  if (lower.endsWith(']')) {
    const open = lower.lastIndexOf('[')
    if (open > 0 && open < lower.length - 2)
      return lower.slice(0, open)
  }

  return lower
}

function claudeModelFamily(model: string): string | null {
  const base = stripContextVariant(model)
  if (!base.startsWith('claude-'))
    return null
  for (const part of base.slice('claude-'.length).split('-')) {
    if (part && /^[a-z]+$/.test(part))
      return part
  }

  return null
}

/**
 * Whether `item` is Claude's direct concrete or family alias for `resolvedModel`,
 * excluding hybrid mode aliases such as `opusplan` or `opusplan[1m]`.
 */
export function isClaudeDirectDefaultAlias(item: CodingAgentModel, resolvedModel: string): boolean {
  if (!resolvedModel || item.model === 'default' || item.resolvedModel !== resolvedModel)
    return false
  if (item.model.toLowerCase() === resolvedModel.toLowerCase())
    return true
  const family = claudeModelFamily(resolvedModel)
  return family !== null && stripContextVariant(item.model) === family
}

/**
 * Finds the catalog row matching `value` by model id or route id, falling back on Claude to an
 * unaliased `default` entry (or its direct alias if one exists) whose `resolvedModel` equals
 * `value`.
 */
export function findCatalogModel(
  models: CodingAgentModel[],
  provider: Provider,
  value: string,
): CodingAgentModel | undefined {
  if (!value)
    return undefined
  const exact = models.find(item => item.model === value || item.routes?.some(route => route.model === value))
  if (exact || provider !== 'claude')
    return exact
  const claudeDefault = models.find(item => item.model === 'default')
  if (!claudeDefault || claudeDefault.resolvedModel !== value)
    return undefined
  return models.find(item => item !== claudeDefault && !item.hidden && isClaudeDirectDefaultAlias(item, value))
    ?? claudeDefault
}
