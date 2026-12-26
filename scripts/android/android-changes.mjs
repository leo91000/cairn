import { execFileSync } from 'node:child_process'
import { appendFileSync } from 'node:fs'
import { resolve } from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { androidVersion } from './android-release.mjs'

const relevantPrefixes = [
  'apps/android/',
  'crates/contracts/',
  'packages/contracts/',
  'tests/fixtures/',
  'scripts/android/',
  '.github/actions/setup-android-sdk/',
  '.github/actions/setup-android-emulator/',
  '.github/actions/setup-robolectric/',
  '.github/actions/enable-kvm-emulator/',
  '.github/actions/setup-pnpm/',
]

const relevantFiles = new Set([
  '.github/workflows/android.yaml',
])

const directRelevantPrefixes = [
  'crates/direct-peer/',
  'crates/installation-core/',
  'crates/protocol/',
  'crates/node-transport/',
  'crates/beacon/',
  'crates/installation/src/relay/',
  'crates/installation/src/live/',
  'crates/installation/src/chats/',
  'crates/installation/examples/network_',
  'crates/installation/examples/browser_fixture',
  'vendor/',
  'tests/network',
  'tests/e2e/network-',
  '.github/actions/download-browser-artifacts/',
]

const directRelevantFiles = new Set([
  'Cargo.toml',
  'Cargo.lock',
  'package.json',
  'pnpm-lock.yaml',
  'pnpm-workspace.yaml',
  'crates/installation/Cargo.toml',
  'crates/installation/src/lib.rs',
  'crates/installation/src/main.rs',
  'crates/installation/src/api.rs',
  'crates/installation/src/chats.rs',
  'crates/installation/src/config.rs',
  'crates/installation/src/direct.rs',
  'crates/installation/src/http.rs',
  'crates/installation/src/live.rs',
  'crates/installation/src/relay.rs',
  'crates/installation/src/service.rs',
  'tests/e2e/android-direct-fixture.ts',
  'tests/e2e/beacon-relay-fixture.ts',
  'tests/e2e/native-fixture.ts',
  'tests/stun_docker_test.py',
  'scripts/dev/test-environment.mjs',
  'scripts/ci/prepare-network-tools.mjs',
  'scripts/ci/ci-network-package-closure.mjs',
  '.github/workflows/ci.yaml',
])

function normalizePath(filePath) {
  return String(filePath).replaceAll('\\', '/').replace(/^\.\//, '')
}

export function isAndroidRelevantPath(filePath) {
  const normalized = normalizePath(filePath)
  if (!normalized)
    return false
  if (relevantFiles.has(normalized))
    return true
  if (normalized.startsWith('apps/android/docs/'))
    return false
  if (/^apps\/android\/[^/]+\.md$/i.test(normalized))
    return false
  return relevantPrefixes.some(prefix => normalized.startsWith(prefix))
}

export function isAndroidDirectRelevantPath(filePath) {
  const normalized = normalizePath(filePath)
  if (!normalized)
    return false
  if (isAndroidRelevantPath(normalized))
    return true
  if (directRelevantFiles.has(normalized))
    return true
  return directRelevantPrefixes.some(prefix => normalized.startsWith(prefix))
}

function tryAndroidVersion(tag) {
  try {
    return androidVersion(tag)
  }
  catch {
    return null
  }
}

export function findPreviousAndroidReleaseTag(releases, currentTag) {
  const current = tryAndroidVersion(currentTag)
  if (!current)
    return null

  let best = null
  for (const release of releases) {
    if (!release || release.draft || release.prerelease)
      continue
    const assets = Array.isArray(release.assets) ? release.assets : []
    if (!assets.some(asset => asset?.name === 'android-update.json'))
      continue
    const version = tryAndroidVersion(release.tag_name)
    if (!version || version.versionCode >= current.versionCode)
      continue
    if (!best || version.versionCode > best.versionCode)
      best = { tag: release.tag_name, versionCode: version.versionCode }
  }

  return best?.tag ?? null
}

export function findPreviousSuccessfulCiTag(runs, currentTag) {
  const current = tryAndroidVersion(currentTag)
  if (!current)
    return null

  let best = null
  for (const run of runs) {
    if (!run || run.event !== 'push' || run.conclusion !== 'success')
      continue
    const tag = run.head_branch
    const version = tryAndroidVersion(tag)
    if (!version || version.versionCode >= current.versionCode)
      continue
    if (!best || version.versionCode > best.versionCode)
      best = { tag, versionCode: version.versionCode }
  }

  return best?.tag ?? null
}

export function evaluateAndroidChanges({
  eventName,
  ref,
  refName,
  listReleases,
  diffFiles,
}) {
  if (eventName === 'workflow_dispatch') {
    return {
      shouldRun: true,
      previousTag: '',
      changedFiles: [],
      reason: 'manual dispatch always runs Android validation',
    }
  }

  if (!ref?.startsWith('refs/tags/v') || !tryAndroidVersion(refName)) {
    return {
      shouldRun: true,
      previousTag: '',
      changedFiles: [],
      reason: `non-stable ref ${refName || ref || 'unknown'} runs Android validation`,
    }
  }

  let releases
  try {
    releases = listReleases()
  }
  catch (error) {
    return {
      shouldRun: true,
      previousTag: '',
      changedFiles: [],
      reason: `could not query previous Android releases (${error.message}); running defensively`,
    }
  }

  const previousTag = findPreviousAndroidReleaseTag(releases, refName)
  if (!previousTag) {
    return {
      shouldRun: true,
      previousTag: '',
      changedFiles: [],
      reason: `no previous published Android release before ${refName}`,
    }
  }

  let changed
  try {
    changed = diffFiles(previousTag)
  }
  catch (error) {
    return {
      shouldRun: true,
      previousTag,
      changedFiles: [],
      reason: `could not diff against ${previousTag} (${error.message}); running defensively`,
    }
  }

  const relevant = changed.filter(isAndroidRelevantPath)
  if (relevant.length === 0) {
    return {
      shouldRun: false,
      previousTag,
      changedFiles: [],
      reason: `no Android-relevant changes since ${previousTag}`,
    }
  }

  return {
    shouldRun: true,
    previousTag,
    changedFiles: relevant,
    reason: `${relevant.length} Android-relevant file(s) changed since ${previousTag}`,
  }
}

export function evaluateAndroidDirectChanges({
  eventName,
  ref,
  refName,
  listWorkflowRuns,
  diffFiles,
}) {
  if (eventName !== 'push') {
    return {
      shouldRun: true,
      previousTag: '',
      changedFiles: [],
      reason: `${eventName || 'non-push'} dispatch always runs Android direct-relay validation`,
    }
  }

  if (!ref?.startsWith('refs/tags/v') || !tryAndroidVersion(refName)) {
    return {
      shouldRun: true,
      previousTag: '',
      changedFiles: [],
      reason: `non-stable ref ${refName || ref || 'unknown'} runs Android direct-relay validation`,
    }
  }

  let runs
  try {
    runs = listWorkflowRuns()
  }
  catch (error) {
    return {
      shouldRun: true,
      previousTag: '',
      changedFiles: [],
      reason: `could not query previous successful CI runs (${error.message}); running defensively`,
    }
  }

  const previousTag = findPreviousSuccessfulCiTag(runs, refName)
  if (!previousTag) {
    return {
      shouldRun: true,
      previousTag: '',
      changedFiles: [],
      reason: `no previous successful CI tag run before ${refName}`,
    }
  }

  let changed
  try {
    changed = diffFiles(previousTag)
  }
  catch (error) {
    return {
      shouldRun: true,
      previousTag,
      changedFiles: [],
      reason: `could not diff against ${previousTag} (${error.message}); running defensively`,
    }
  }

  const relevant = changed.filter(isAndroidDirectRelevantPath)
  if (relevant.length === 0) {
    return {
      shouldRun: false,
      previousTag,
      changedFiles: [],
      reason: `no Android direct-bench changes since ${previousTag}`,
    }
  }

  return {
    shouldRun: true,
    previousTag,
    changedFiles: relevant,
    reason: `${relevant.length} Android direct-bench file(s) changed since ${previousTag}`,
  }
}

export function formatSummary(result, refName, mode = 'android-release') {
  const isDirect = mode === 'android-direct'
  const lines = [
    isDirect ? '### Android direct-bench change detection' : '### Android release change detection',
    '',
  ]
  if (result.shouldRun) {
    lines.push(`Running ${isDirect ? 'Android direct-bench' : 'Android'} validation for \`${refName || 'HEAD'}\`: ${result.reason}.`)
    if (result.changedFiles.length > 0) {
      lines.push('', 'Sample changed paths:')
      for (const file of result.changedFiles.slice(0, 15))
        lines.push(`- \`${file}\``)
      if (result.changedFiles.length > 15)
        lines.push(`- … and ${result.changedFiles.length - 15} more`)
    }
  }
  else if (isDirect) {
    lines.push(
      `Skipping \`android-direct-build\` and \`android-direct\` emulator shards for \`${refName}\`: ${result.reason}.`,
      '',
      `The Android app and direct-transport/relay stack are unchanged since successful release \`${result.previousTag}\`.`,
    )
  }
  else {
    lines.push(
      `Skipping Android build, emulator checks, and APK publication for \`${refName}\`: ${result.reason}.`,
      '',
      `\`releases/latest/download/android-update.json\` remains pointed at \`${result.previousTag}\`.`,
      `To force an Android release on this tag, run \`gh workflow run android.yaml --ref ${refName}\`.`,
    )
  }

  lines.push('')
  return `${lines.join('\n')}\n`
}

function defaultListReleases(repository) {
  const raw = execFileSync('gh', ['api', '--paginate', '--slurp', `repos/${repository}/releases?per_page=100`], {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  })
  return JSON.parse(raw).flat()
}

// Intentionally queries only the newest page (100 runs); if no strictly older
// successful stable tag appears on that page, evaluation fails safe to running.
function defaultListWorkflowRuns(repository) {
  const raw = execFileSync('gh', ['api', `repos/${repository}/actions/workflows/ci.yaml/runs?event=push&status=success&per_page=100`], {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  })
  return JSON.parse(raw).workflow_runs ?? []
}

export function diffChangedFiles(previousTag, { cwd, fetchIfMissing = true } = {}) {
  const tagCommitRef = `refs/tags/${previousTag}^{commit}`
  let hasTag = false
  try {
    execFileSync('git', ['rev-parse', '--verify', '--quiet', tagCommitRef], {
      cwd,
      stdio: 'pipe',
    })
    hasTag = true
  }
  catch {
    hasTag = false
  }

  if (!hasTag && fetchIfMissing) {
    execFileSync('git', ['fetch', '--no-tags', '--filter=blob:none', 'origin', `refs/tags/${previousTag}:refs/tags/${previousTag}`], {
      cwd,
      stdio: 'pipe',
    })
  }

  // --no-renames reports both the old and new paths without fetching blobs on partial clones,
  // and -z emits raw NUL-delimited UTF-8 paths without C-quoting non-ASCII filenames.
  const output = execFileSync('git', ['diff', '--name-only', '--no-renames', '-z', tagCommitRef, 'HEAD', '--'], {
    cwd,
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  })
  return output.split('\0').filter(Boolean)
}

function parseMode(argv) {
  const index = argv.indexOf('--mode')
  if (index === -1)
    return 'android-release'
  const mode = argv[index + 1]
  if (mode !== 'android-release' && mode !== 'android-direct')
    throw new Error(`Unsupported mode: ${mode ?? '(missing)'}`)
  return mode
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const mode = parseMode(process.argv.slice(2))
  const repository = process.env.GITHUB_REPOSITORY || 'leo91000/cairn'
  const eventName = process.env.GITHUB_EVENT_NAME || ''
  const ref = process.env.GITHUB_REF || ''
  const refName = process.env.GITHUB_REF_NAME || ''

  const result = mode === 'android-direct'
    ? evaluateAndroidDirectChanges({
        eventName,
        ref,
        refName,
        listWorkflowRuns: () => defaultListWorkflowRuns(repository),
        diffFiles: previousTag => diffChangedFiles(previousTag),
      })
    : evaluateAndroidChanges({
        eventName,
        ref,
        refName,
        listReleases: () => defaultListReleases(repository),
        diffFiles: previousTag => diffChangedFiles(previousTag),
      })

  console.log(`mode=${mode} should_run=${result.shouldRun} previous_tag=${result.previousTag || 'none'} reason=${result.reason}`)

  if (process.env.GITHUB_OUTPUT) {
    const cleanReason = result.reason.replaceAll(/[\r\n]+/g, ' ')
    appendFileSync(
      process.env.GITHUB_OUTPUT,
      [
        `should_run=${result.shouldRun}`,
        `previous_tag=${result.previousTag}`,
        `changed_count=${result.changedFiles.length}`,
        `reason=${cleanReason}`,
        '',
      ].join('\n'),
    )
  }

  if (process.env.GITHUB_STEP_SUMMARY)
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, formatSummary(result, refName, mode))
}
