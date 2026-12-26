import { describe, expect, it } from 'vitest'
import {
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

describe('android release change detection', () => {
  it('matches Android code, shared contracts, fixtures, scripts, and workflow actions', () => {
    for (const path of [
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
      expect(isAndroidRelevantPath(path), path).toBe(true)
  })

  it('ignores server, web, unrelated workflows, and Android markdown docs', () => {
    for (const path of [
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
      expect(isAndroidRelevantPath(path), path).toBe(false)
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

  it('runs Android jobs when an Android-relevant path changed since the previous Android release', () => {
    const result = evaluateAndroidChanges({
      eventName: 'push',
      ref: 'refs/tags/v0.100.0',
      refName: 'v0.100.0',
      listReleases: () => [release('v0.99.0')],
      diffFiles: () => [
        'crates/installation/src/service.rs',
        'crates/contracts/src/chat.rs',
        'apps/android/app/src/main/java/build/cairn/app/ui/ChatScreen.kt',
      ],
    })
    expect(result.shouldRun).toBe(true)
    expect(result.previousTag).toBe('v0.99.0')
    expect(result.changedFiles).toEqual([
      'crates/contracts/src/chat.rs',
      'apps/android/app/src/main/java/build/cairn/app/ui/ChatScreen.kt',
    ])
  })

  it('always runs on workflow_dispatch, prerelease tags, first release, or lookup failures', () => {
    expect(evaluateAndroidChanges({
      eventName: 'workflow_dispatch',
      ref: 'refs/tags/v0.100.0',
      refName: 'v0.100.0',
      listReleases: () => { throw new Error('should not query') },
      diffFiles: () => { throw new Error('should not diff') },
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
})
