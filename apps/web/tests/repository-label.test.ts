import { expect, it } from 'vitest'
import { repositoryLabel } from '../src/repository-label'

it('names the host of a repository unless it is GitHub, however it is cloned', () => {
  expect(repositoryLabel('https://github.com/acme/site.git')).toBe('acme/site')
  expect(repositoryLabel('github.com:acme/site.git')).toBe('acme/site')
  expect(repositoryLabel('git@github.com:acme/site.git')).toBe('acme/site')
  expect(repositoryLabel('https://gitlab.com/team/app.git')).toBe('gitlab.com/team/app')
  expect(repositoryLabel('gitlab.com:team/app.git')).toBe('gitlab.com/team/app')
  expect(repositoryLabel('10.0.0.1:/srv/git/app.git')).toBe('10.0.0.1/srv/git/app')
  expect(repositoryLabel('ssh://gitlab.com:2222/team/app.git')).toBe('gitlab.com/team/app')
})

it('says when there is no repository or it cannot be read', () => {
  expect(repositoryLabel('')).toBe('Local project')
  expect(repositoryLabel('not a repository')).toBe('Git repository')
})
