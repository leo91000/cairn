/** Where a project's code comes from, short enough for a card. */
export function repositoryLabel(origin?: string) {
  if (!origin)
    return 'Local project'
  try {
    const url = new URL(origin.replace(/^git@([^:]+):/, 'ssh://git@$1/'))
    return (url.hostname + url.pathname).replace(/\.git$/, '')
  }
  catch {
    return 'Git repository'
  }
}
