// These are the normalized Git remotes returned by the installation. Never forward a
// workspace path, credentials, query string or arbitrary host to the editor.
export function projectEditorUrl(origin: string) {
  const match = /^(?:(?:https?|ssh|git):\/\/github\.com\/|github\.com:)([\w-]+)\/([\w.-]+?)(?:\.git)?\/?$/u.exec(origin)
  if (!match || match[2] === '.' || match[2] === '..')
    return undefined
  return `https://vscode.dev/github/${match[1]}/${match[2]}`
}
