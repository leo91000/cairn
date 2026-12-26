import { execFileSync } from 'node:child_process'
import {
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  diffChangedFiles,
  evaluateAndroidChanges,
  findPreviousAndroidReleaseTag,
  formatSummary,
  isAndroidRelevantPath,
} from '../android/android-changes.mjs'

function release(tag, { draft = false, prerelease = false, hasManifest = true } = {}) {
  return {
    tag_name: tag,
    draft,
    prerelease,
    assets: hasManifest ? [{ name: 'android-update.json' }, { name: 'cairn-android.apk' }] : [],
  }
}

function withTempGitRepo(callback) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'cairn-android-changes-'))
  const git = (...args) => execFileSync('git', args, { cwd: dir, stdio: 'pipe' })
  try {
    git('init')
    git('config', 'user.name', 'Cairn Test')
    git('config', 'user.email', 'test@cairn.invalid')
    return callback(dir, git)
  }
  finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

describe('android release change detection', () => {
  it('matches Android code, shared contracts, fixtures, scripts, and workflow actions', () => {
    for (const filePath of [
      'apps/android/app/src/main/java/build/cairn/app/MainActivity.kt',
      'apps/android/app/build.gradle.kts',
      'apps/android/device-test-timings.json',
      'crates/contracts/src/agents.rs',
      'packages/contracts/generated/schemas.json',
      'tests/fixtures/timeline-corpus.json',
      'scripts/android/android-release.mjs',
      '.github/workflows/android.yaml',
      '.github/actions/setup-android-sdk/action.yaml',
      '.github/actions/setup-android-emulator/action.yaml',
      '.github/actions/setup-robolectric/action.yaml',
      '.github/actions/enable-kvm-emulator/action.yaml',
      '.github/actions/setup-pnpm/action.yaml',
    ])
      expect(isAndroidRelevantPath(filePath), filePath).toBe(true)
  })

  it('ignores server, web, unrelated workflows, and Android markdown docs', () => {
    for (const filePath of [
      'crates/installation/src/worker/mod.rs',
      'crates/beacon/src/relay.rs',
      'apps/web/src/App.vue',
      'Dockerfile',
      '.github/workflows/ci.yaml',
      'apps/android/docs/WEB-PARITY.md',
      'apps/android/docs/UPDATES.md',
      'apps/android/README.md',
      'apps/android/VALIDATION.md',
      'docs/agents/pr-validation.md',
    ])
      expect(isAndroidRelevantPath(filePath), filePath).toBe(false)
  })

  it('selects the highest published stable Android release strictly older than the current tag', () => {
    const releases = [
      release('v0.99.0'),
      release('v0.98.0', { draft: true }),
      release('v0.97.0', { prerelease: true }),
      release('v0.96.0', { hasManifest: false }),
      release('v0.95.2'),
      release('v0.95.10'),
      release('non-semver-tag'),
      release('v0.94.0'),
    ]
    expect(findPreviousAndroidReleaseTag(releases, 'v0.99.0')).toBe('v0.95.10')
    expect(findPreviousAndroidReleaseTag(releases, 'v0.94.0')).toBeNull()
    expect(findPreviousAndroidReleaseTag(releases, 'v0.99.0-rc.1')).toBeNull()
  })

  it('skips Android jobs on a stable tag with only server, web, or Android doc changes', () => {
    const result = evaluateAndroidChanges({
      eventName: 'push',
      ref: 'refs/tags/v0.100.0',
      refName: 'v0.100.0',
      listReleases: () => [release('v0.99.0')],
      diffFiles: (base) => {
        expect(base).toBe('v0.99.0')
        return [
          'crates/installation/src/service.rs',
          'apps/web/src/views/Chat.vue',
          'apps/android/docs/WEB-PARITY.md',
        ]
      },
    })
    expect(result).toEqual({
      shouldRun: false,
      previousTag: 'v0.99.0',
      changedFiles: [],
      reason: 'no Android-relevant changes since v0.99.0',
    })
    const summary = formatSummary(result, 'v0.100.0')
    expect(summary).toContain('Skipping Android build, emulator checks, and APK publication')
    expect(summary).toContain('`v0.99.0`')
    expect(summary).toContain('gh workflow run android.yaml --ref v0.100.0')
  })

  it('runs Android jobs when an Android-relevant path changed and truncates long summaries', () => {
    const changedFiles = Array.from({ length: 17 }, (_, index) => `apps/android/app/src/File${index}.kt`)
    const result = evaluateAndroidChanges({
      eventName: 'push',
      ref: 'refs/tags/v0.100.0',
      refName: 'v0.100.0',
      listReleases: () => [release('v0.99.0')],
      diffFiles: () => ['crates/installation/src/service.rs', ...changedFiles],
    })
    expect(result.shouldRun).toBe(true)
    expect(result.previousTag).toBe('v0.99.0')
    expect(result.changedFiles).toEqual(changedFiles)
    const summary = formatSummary(result, 'v0.100.0')
    expect(summary).toContain('Running Android validation for `v0.100.0`')
    expect(summary).toContain('`apps/android/app/src/File0.kt`')
    expect(summary).toContain('and 2 more')
  })

  it('always runs on workflow_dispatch, branches, prerelease tags, first release, or lookup failures', () => {
    expect(evaluateAndroidChanges({
      eventName: 'workflow_dispatch',
      ref: 'refs/tags/v0.100.0',
      refName: 'v0.100.0',
      listReleases: () => { throw new Error('should not query') },
      diffFiles: () => { throw new Error('should not diff') },
    }).shouldRun).toBe(true)

    expect(evaluateAndroidChanges({
      eventName: 'push',
      ref: 'refs/heads/main',
      refName: 'main',
      listReleases: () => [release('v0.99.0')],
      diffFiles: () => [],
    }).shouldRun).toBe(true)

    expect(evaluateAndroidChanges({
      eventName: 'push',
      ref: 'refs/tags/v0.100.0-rc.1',
      refName: 'v0.100.0-rc.1',
      listReleases: () => [release('v0.99.0')],
      diffFiles: () => [],
    }).shouldRun).toBe(true)

    expect(evaluateAndroidChanges({
      eventName: 'push',
      ref: 'refs/tags/v0.100.0',
      refName: 'v0.100.0',
      listReleases: () => [],
      diffFiles: () => [],
    }).shouldRun).toBe(true)

    expect(evaluateAndroidChanges({
      eventName: 'push',
      ref: 'refs/tags/v0.100.0',
      refName: 'v0.100.0',
      listReleases: () => { throw new Error('GitHub API unavailable') },
      diffFiles: () => [],
    }).shouldRun).toBe(true)

    expect(evaluateAndroidChanges({
      eventName: 'push',
      ref: 'refs/tags/v0.100.0',
      refName: 'v0.100.0',
      listReleases: () => [release('v0.99.0')],
      diffFiles: () => { throw new Error('missing tag object') },
    }).shouldRun).toBe(true)
  })

  it('detects renames out of Android-relevant directories and non-ASCII paths in real git diffs', () => {
    withTempGitRepo((dir, git) => {
      mkdirSync(path.join(dir, 'crates', 'contracts', 'src'), { recursive: true })
      mkdirSync(path.join(dir, 'crates', 'installation', 'src'), { recursive: true })
      mkdirSync(path.join(dir, 'apps', 'android', 'app'), { recursive: true })
      writeFileSync(path.join(dir, 'crates', 'contracts', 'src', 'wire.rs'), 'pub struct Wire;\n')
      git('add', '.')
      git('commit', '-m', 'base')
      git('tag', 'v0.99.0')

      // Moving a file out of crates/contracts into a non-Android directory must still trigger Android.
      git('mv', 'crates/contracts/src/wire.rs', 'crates/installation/src/wire.rs')
      git('commit', '-m', 'move wire out of contracts')
      const afterMove = evaluateAndroidChanges({
        eventName: 'push',
        ref: 'refs/tags/v0.100.0',
        refName: 'v0.100.0',
        listReleases: () => [release('v0.99.0')],
        diffFiles: tag => diffChangedFiles(tag, { cwd: dir, fetchIfMissing: false }),
      })
      expect(afterMove.shouldRun).toBe(true)
      expect(afterMove.changedFiles).toContain('crates/contracts/src/wire.rs')

      git('tag', 'v0.100.0')

      // Modifying a non-ASCII path under apps/android must not be skipped due to git quotepath.
      writeFileSync(path.join(dir, 'apps', 'android', 'app', 'café.kt'), 'class Cafe\n')
      git('add', '.')
      git('commit', '-m', 'add non-ascii android file')
      const afterUnicode = evaluateAndroidChanges({
        eventName: 'push',
        ref: 'refs/tags/v0.101.0',
        refName: 'v0.101.0',
        listReleases: () => [release('v0.100.0')],
        diffFiles: tag => diffChangedFiles(tag, { cwd: dir, fetchIfMissing: false }),
      })
      expect(afterUnicode.shouldRun).toBe(true)
      expect(afterUnicode.changedFiles).toEqual(['apps/android/app/café.kt'])
    })
  })
})
