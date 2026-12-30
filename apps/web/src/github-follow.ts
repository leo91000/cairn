import type { GithubLink } from '../../../packages/contracts/generated/typescript/GithubLink'

export const githubEvents = {
  comments: 'Human comments',
  reviews: 'Review decisions',
  failures: 'Required checks failed or cancelled',
  success: 'All required checks satisfied',
  conflicts: 'Merge conflict or branch behind',
  approval_required: 'Approval required',
  queue: 'Left the merge queue',
  merged: 'Merged',
  closed: 'Closed',
  reopened: 'Reopened',
}

export function githubChoices(kind: string) {
  return Object.entries(githubEvents).filter(([key]) => kind === 'pull'
    ? key !== 'reopened'
    : ['comments', 'closed', 'reopened'].includes(key))
}

export function githubEventNames(events: string[]) {
  return events.map(event => Object.hasOwn(githubEvents, event)
    ? githubEvents[event as keyof typeof githubEvents]
    : event.replaceAll('_', ' ')).join(' · ')
}

export function githubTarget({
  chatId,
  projectId,
  repository,
  kind,
  number,
}: GithubLink) {
  return {
    chatId,
    projectId,
    repository,
    kind,
    number,
  }
}

export function githubKey(item: Pick<GithubLink, 'chatId' | 'projectId' | 'repository' | 'kind' | 'number'>) {
  return [item.chatId, item.projectId, item.repository.toLowerCase(), item.kind, item.number].join(':')
}

export function githubItemUrl(repository: string, kind: unknown, number: unknown) {
  if (!/^[\w.-]{1,100}\/[\w.-]{1,100}$/.test(repository) || repository.split('/').some(part => part === '.' || part === '..'))
    return
  if (typeof number !== 'number' || !Number.isSafeInteger(number) || number < 1 || number > 2147483647)
    return
  if (kind !== 'pull' && kind !== 'issue')
    return
  return `https://github.com/${repository}/${kind === 'issue' ? 'issues' : 'pull'}/${number}`
}

// A PR and an issue can never share the same number in one repository.
export function githubLookup(query: string) {
  const match = /^(?:https:\/\/github\.com\/([^/]+\/[^/]+)\/(?:pull|issues)\/(\d+)\/?|([^#]+)#(\d+))$/i.exec(query.trim())
  if (!match)
    return
  const repository = match[1] ?? match[3]
  const number = Number(match[2] ?? match[4])
  if (githubItemUrl(repository, 'issue', number))
    return { repository, number }
}
