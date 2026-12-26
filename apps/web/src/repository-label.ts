/** Where a project's code comes from, short enough for a card. GitHub, where most come from, goes without saying. */
export function repositoryLabel(origin?: string) {
  if (!origin)
    return 'Local project'
  try {
    // Without a scheme it is the short SSH form, which the server keeps without its user: `gitlab.com:team/app.git`.
    const url = new URL(origin.replace(/^(?:[^/:@]+@)?([^/:@]+):(?!\/\/)\/?/, 'ssh://$1/'))
    return (url.hostname + url.pathname).replace(/^github\.com\//, '').replace(/\.git$/, '')
  }
  catch {
    return 'Git repository'
  }
}
