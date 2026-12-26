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

export function isAndroidRelevantPath(filePath) {
  const normalized = String(filePath).replaceAll('\\', '/').replace(/^\.\//, '')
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

export function formatSummary(result, refName) {
  const lines = ['### Android release change detection', '']
  if (result.shouldRun) {
    lines.push(`Running Android validation for \`${refName || 'HEAD'}\`: ${result.reason}.`)
    if (result.changedFiles.length > 0) {
      lines.push('', 'Sample changed paths:')
      for (const file of result.changedFiles.slice(0, 15))
        lines.push(`- \`${file}\``)
      if (result.changedFiles.length > 15)
        lines.push(`- … and ${result.changedFiles.length - 15} more`)
    }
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
  const output = execFileSync('git', ['diff', '--name-only', '--no-renames', '-z', tagCommitRef, 'HEAD'], {
    cwd,
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  })
  return output.split('\0').filter(Boolean)
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const repository = process.env.GITHUB_REPOSITORY || 'leo91000/cairn'
  const eventName = process.env.GITHUB_EVENT_NAME || ''
  const ref = process.env.GITHUB_REF || ''
  const refName = process.env.GITHUB_REF_NAME || ''

  const result = evaluateAndroidChanges({
    eventName,
    ref,
    refName,
    listReleases: () => defaultListReleases(repository),
    diffFiles: previousTag => diffChangedFiles(previousTag),
  })

  console.log(`should_run=${result.shouldRun} previous_tag=${result.previousTag || 'none'} reason=${result.reason}`)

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
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, formatSummary(result, refName))
}
