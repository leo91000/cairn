import { spawnSync } from 'node:child_process'
import { existsSync, readdirSync, readFileSync } from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { runInNewContext } from 'node:vm'
import { describe, expect, it } from 'vitest'
import { parse } from 'yaml'
import {
  AVD_HOST_HEADROOM_BYTES,
  AVD_USERDATA_BYTES_REQUIRED,
  capacityPlan,
  sdkPackagesToRemove,
} from '../android/android-emulator-sdk.mjs'
import { nextestArtifact } from '../ci/install-nextest-ci.mjs'

const quality = parse(readFileSync(new URL('../../.github/workflows/ci.yaml', import.meta.url), 'utf8'))
const storage = parse(readFileSync(new URL('../../.github/workflows/ci-storage.yaml', import.meta.url), 'utf8'))
const android = parse(readFileSync(new URL('../../.github/workflows/android.yaml', import.meta.url), 'utf8'))
const webkitRegression = parse(readFileSync(new URL('../../.github/workflows/webkit-dependency-regression.yaml', import.meta.url), 'utf8'))

describe('parallel CI coverage', () => {
  it('rejects invalid direct storage qualification inputs before setup', () => {
    const guard = storage.jobs['storage-development'].steps.find(step => step.name === 'Require a non-publishing development dispatch')
    const runGuard = overrides => spawnSync('bash', ['-eo', 'pipefail', '-c', guard.run], {
      env: {
        PATH: process.env.PATH,
        VALIDATION_ONLY: 'true',
        BACKEND_ONLY: 'false',
        DIAGNOSTIC_CANDIDATE: '',
        DIAGNOSTIC_REFERENCE: '',
        ...overrides,
      },
      encoding: 'utf8',
    })

    expect(runGuard({}).status).toBe(0)
    for (const invalid of [
      { VALIDATION_ONLY: 'false' },
      { BACKEND_ONLY: 'true' },
      { DIAGNOSTIC_CANDIDATE: 'a'.repeat(40) },
      { DIAGNOSTIC_REFERENCE: 'b'.repeat(40) },
    ]) {
      const result = runGuard(invalid)
      expect(result.status, JSON.stringify(invalid)).toBe(1)
      expect(result.stdout).toBe('')
    }
  })

  it('keeps the Playwright image check in the manual WebKit regression', () => {
    const imageCheck = './.github/actions/check-playwright-image'
    expect(webkitRegression.jobs.webkit.steps.some(step => step.uses === imageCheck)).toBe(true)
  })

  it('keeps opt-in VM qualification in a local Docker store without release effects', () => {
    const image = quality.jobs.image
    expect(image.if).toContain('inputs.vm-storage-qualification == true')
    expect(image.env.PUBLISH).toContain('inputs.validation-only != true')
    const guard = image.steps.find(step => step.name === 'Require the VM storage opt-in to remain local')
    expect(guard.run).toContain('test "$VALIDATION_ONLY" = true')
    const destination = image.steps.find(step => step.name === 'Choose the image destination').run
    // Only the publishing branch pushes; everything else stays in the local store.
    const [publishing, local] = destination.split('\nelse\n')
    expect(publishing).toContain('if [[ "$PUBLISH" == true ]]; then')
    expect(publishing).toContain('push-by-digest=true')
    expect(local).toContain('destination=type=docker,name=cairn:test')
    expect(local).not.toContain('push=true')
    expect(quality.jobs.publish.if).toContain('inputs.validation-only != true')
  })

  it('runs the full backend suite in one nextest pass without a duplicate preflight compile', () => {
    const steps = quality.jobs.backend.steps
    const nextestSteps = steps.filter(step => step.run?.includes('--nextest'))
    expect(nextestSteps).toHaveLength(1)
    const suite = steps.find(step => step.name === 'Run backend tests across binaries with isolated credentials')
    expect(nextestSteps[0]).toBe(suite)
    expect(suite.run).toContain('node scripts/dev/test-backend.mjs --nextest --test-threads 8 --no-fail-fast --color never --status-level all')
  })

  it('keeps both post-suite measurements in the workspace test graph with exact case selection', () => {
    for (const [name, selection] of [
      ['Measure the bounded bootstrap observer without filesystem work', 'native::bootstrap::tests::observation_hot_path_measurement -- --exact --nocapture'],
      ['Measure bounded Native terminal-reason metadata', 'native::service::terminal_tests::terminal_reason_metadata_measurement -- --exact --ignored --nocapture'],
    ]) {
      expect(quality.jobs.backend.steps.find(step => step.name === name).run)
        .toBe(`node "\${CI_DIAGNOSTIC_BACKEND_LAUNCHER:-scripts/dev/test-backend.mjs}" --workspace --lib ${selection}`)
    }
  })

  it('bounds nextest acquisition and refuses an unsupported version instead of installing fallback tools', () => {
    const backend = quality.jobs.backend
    const installers = backend.steps.filter(step => step.run === 'node scripts/ci/install-nextest-ci.mjs')
    expect(installers).toHaveLength(1)

    const installer = installers[0]
    expect(backend.steps.some(step => step.uses?.startsWith('taiki-e/install-action@'))).toBe(false)
    expect(nextestArtifact.version).toBe('0.9.149')
    expect(nextestArtifact.url).toBe('https://api.github.com/repos/nextest-rs/nextest/releases/assets/660814555')
    expect(nextestArtifact.sha256).toBe('32d1d8c0567b7a80bee2bad8bb09125c846da96bc009b2de11ec08557290c770')
    expect(installer['timeout-minutes']).toBeGreaterThan(0)
    expect(installer['timeout-minutes']).toBeLessThanOrEqual(3)
    // eslint-disable-next-line no-template-curly-in-string -- exact step-scoped GitHub expression
    expect(installer.env).toEqual({ GITHUB_TOKEN: '${{ github.token }}' })
    expect(backend.env.GITHUB_TOKEN).toBeUndefined()
    expect(backend.permissions.contents).toBe('read')
    expect(installer['continue-on-error']).toBeUndefined()
    expect(installer.if).toBeUndefined()
    // eslint-disable-next-line no-template-curly-in-string -- normal and diagnostic job budgets
    expect(backend['timeout-minutes']).toBe('${{ inputs.ci-diagnostic == \'backend\' && 30 || 40 }}')
  })

  it.each(['image', 'beacon-image'])('exports %s layers for main and version tags only', (name) => {
    const build = quality.jobs[name].steps.find(step => step.uses?.startsWith('docker/build-push-action@'))
    const expression = build.with['cache-to'].replace(/^\$\{\{\s*|\s*\}\}$/g, '')
    const image = name === 'image' ? 'cairn' : 'cairn-beacon'
    for (const [ref, writes] of [
      ['refs/heads/main', true],
      ['refs/tags/v0.74.1', true],
      ['refs/tags/nightly', false],
      ['refs/heads/fix/cache', false],
      ['refs/heads/v0.74.1', false],
      ['refs/pull/42/merge', false],
    ]) {
      // Evaluate the string/boolean expression used by the workflow, not a copied predicate.
      const destination = runInNewContext(expression, {
        github: { ref, repository_owner: 'cache-owner' },
        startsWith: (value, prefix) => value.startsWith(prefix),
        format: (template, value) => template.replaceAll('{0}', value),
      }, { timeout: 1000 })
      expect(destination, ref).toBe(writes
        ? `type=registry,ref=ghcr.io/cache-owner/${image}:buildcache,mode=max,compression=zstd,compression-level=3,ignore-error=true`
        : '')
    }
  })

  it('allows automatic workflows only for version tags', () => {
    const directory = new URL('../../.github/workflows/', import.meta.url)
    const files = readdirSync(directory).filter(file => /\.ya?ml$/i.test(file))
    const triggers = Object.fromEntries(files.map((file) => {
      const workflow = parse(readFileSync(new URL(file, directory), 'utf8'))
      return [file, Object.keys(workflow.on).sort()]
    }))

    expect(triggers).toEqual({
      'android.yaml': ['push', 'workflow_dispatch'],
      'ci.yaml': ['push', 'workflow_dispatch'],
      'ci-storage.yaml': ['workflow_call'],
      'cli-watch.yaml': ['workflow_dispatch'],
      'firecracker-discard.yaml': ['workflow_dispatch'],
      'macos-native.yaml': ['workflow_call', 'workflow_dispatch'],
      'macos-release.yaml': ['workflow_call'],
      'nested-android.yaml': ['workflow_dispatch'],
      'webkit-dependency-regression.yaml': ['workflow_dispatch'],
    })

    for (const workflow of [quality, android])
      expect(workflow.on.push).toEqual({ tags: ['v*'] })
  })

  it('runs quality and contract checks in full qualification', () => {
    expect(quality.jobs.quality.steps.some(step => step.run === 'pnpm validate:pr quality')).toBe(true)
    expect(quality.jobs.quality.steps.some(step => step.run === 'pnpm validate:pr contracts')).toBe(true)
  })

  it('runs the selected confirmed backend-change case in a separate bounded job after the backend suite', () => {
    const input = quality.on.workflow_dispatch.inputs['backend-qualification']
    expect(input).toEqual({
      description: 'Run confirmed backend change regression in a separate job after the backend suite',
      type: 'choice',
      options: ['none', 'backend-migration'],
      default: 'none',
    })

    const backend = quality.jobs.backend
    // eslint-disable-next-line no-template-curly-in-string -- normal and diagnostic job budgets
    expect(backend['timeout-minutes']).toBe('${{ inputs.ci-diagnostic == \'backend\' && 30 || 40 }}')
    expect(backend.steps.some(step => step.name === 'Qualify confirmed backend changes from this commit')).toBe(false)
    expect(backend.steps.some(step => step.run?.includes('--nextest --test-threads'))).toBe(true)
    expect(backend.steps.some(step => step.name === 'Measure the bounded bootstrap observer without filesystem work')).toBe(true)
    expect(backend.steps.some(step => step.name === 'Qualify native backend namespace isolation with ordinary private bind mounts')).toBe(true)
    expect(backend.steps.some(step => step.name === 'Check Rust documentation examples')).toBe(true)
    expect(backend.steps.some(step => step.name === 'Qualify the resolved OpenCode release against its native adapter')).toBe(false)
    expect(backend.steps.some(step => step.name === 'Qualify the resolved Claude Code release against its native adapter')).toBe(false)
    expect(backend.steps.some(step => step.run?.includes('native_plan_turns'))).toBe(false)
    expect(backend.steps.some(step => step.run?.includes('native_side_questions'))).toBe(false)
    expect(backend.steps.some(step => step.run?.includes('--test cli_qualification'))).toBe(false)
    expect(backend.steps.some(step => step.name === 'Check all Rust targets for a backend-only qualification')).toBe(false)
    expect(backend.steps.some(step => step.uses === './.github/actions/observe-rust-build' && step.with?.phase === 'before-build')).toBe(true)
    expect(backend.steps.some(step => step.uses === './.github/actions/observe-rust-build' && step.with?.phase === 'after-build')).toBe(true)

    const rustCheck = quality.jobs['rust-check']
    expect(rustCheck.needs).toBe('resolve')
    const rustCondition = rustCheck.if.replaceAll('inputs.ci-diagnostic', 'diagnostic')
    const runsRustCheck = diagnostic => runInNewContext(rustCondition, {
      diagnostic,
      always: () => true,
      cancelled: () => false,
    }, { timeout: 1000 })
    // A backend-only run skips release resolution and still runs Clippy.
    expect(['', 'none', 'backend', 'native', 'storage'].map(runsRustCheck)).toEqual([true, true, false, false, false])

    const selected = quality.jobs['backend-migration-qualification']
    expect(selected.needs).toEqual(['backend', 'cli-qualification'])
    expect(selected['timeout-minutes']).toBe(30)
    expect(selected.if).not.toContain('needs.resolve')
    expect(backend.if).toContain('inputs.backend-only == true')
    const backendCondition = backend.if
      .replaceAll('inputs.backend-only', 'backendOnly')
      .replaceAll('inputs.ci-diagnostic', 'diagnostic')
    const runsBackend = (backendOnly, resolveResult) => runInNewContext(backendCondition, {
      backendOnly,
      diagnostic: '',
      needs: { resolve: { result: resolveResult } },
      always: () => true,
      cancelled: () => false,
    }, { timeout: 1000 })
    expect(runsBackend(false, 'success')).toBe(true)
    expect(runsBackend(true, 'skipped')).toBe(true)
    expect(runsBackend(false, 'failure')).toBe(false)
    const enabled = selected.if
      .replaceAll('inputs.backend-qualification', 'selection')
      .replaceAll('inputs.backend-only', 'backendOnly')
      .replaceAll('needs.cli-qualification', 'needs.cliQualification')
    for (const [selection, backendResult, expected] of [
      ['backend-migration', 'success', true],
      ['backend-migration', 'failure', false],
      ['backend-migration', 'skipped', false],
      ['backend-migration', 'cancelled', false],
      ['none', 'success', false],
      [undefined, 'success', false],
    ]) {
      expect(runInNewContext(enabled, {
        selection,
        backendOnly: false,
        needs: { backend: { result: backendResult }, cliQualification: { result: 'success' } },
        always: () => true,
        cancelled: () => false,
      }, { timeout: 1000 })).toBe(expected)
    }

    expect(selected.steps[0].uses).toBe('actions/checkout@v7.0.1')
    expect(selected.steps[1]).toEqual({ uses: './.github/actions/setup-pnpm', with: { cache: true } })
    expect(selected.steps[2].run).toBe('rustup toolchain install 1.97.1 --profile minimal --component rustfmt,clippy && rustup default 1.97.1')
    expect(selected.steps[3].run).toBe('node scripts/ci/install-native-ci-dependencies.mjs')
    expect(selected.steps[3]['timeout-minutes']).toBe(10)
    expect(selected.env).toEqual({ CARGO_PROFILE_DEV_DEBUG: '0', CARGO_INCREMENTAL: '0' })
    expect(selected.steps.some(step => step.uses?.startsWith('actions/download-artifact@'))).toBe(false)
    const step = selected.steps.find(step => step.name === 'Qualify confirmed backend changes from this commit')
    expect(step).toBeDefined()
    expect(step.run).toContain('set -o pipefail')
    expect(step.run).not.toContain('moto[server]')
    expect(step.run).toContain('pnpm test:backend -p cairn-installation --test integration native_nodes::transitions_and_resume::both_backend_change_routes_require_file_loss_confirmation_and_expire_without_conversion -- --exact')
    expect(step.run).toContain('1 passed; 0 failed; 0 ignored;')
    expect(step.run).not.toContain('${{')
    expect(step.run).not.toContain('CAIRN_TEST_REUSED_BUILD')
    expect(step.run).not.toContain('--archive-file')
  })

  it('qualifies the exact resolved CLIs in their own bounded job in parallel with backend', () => {
    const job = quality.jobs['cli-qualification']
    expect(job).toBeDefined()
    expect(job.needs).toBe('resolve')
    expect(job['timeout-minutes']).toBe(30)
    expect(job.env).toEqual({ CARGO_PROFILE_DEV_DEBUG: '0', CARGO_INCREMENTAL: '0' })
    expect(job.steps[0]).toEqual({ uses: 'actions/checkout@v7.0.1' })
    expect(job.steps[1]).toEqual({ uses: './.github/actions/setup-pnpm', with: { cache: true } })
    expect(job.steps[2].run).toBe('rustup toolchain install 1.97.1 --profile minimal --component rustfmt,clippy && rustup default 1.97.1')
    expect(job.steps[3].run).toBe('node scripts/ci/install-native-ci-dependencies.mjs')
    expect(job.steps[3]['timeout-minutes']).toBe(10)
    const qualifications = job.steps.filter(step => step.name?.startsWith('Qualify'))
    expect(qualifications.map(step => step.name)).toEqual([
      'Qualify the resolved OpenCode release against its native adapter',
      'Qualify the resolved Claude Code release against its native adapter',
      'Qualify the resolved Antigravity release against its native adapter',
      'Qualify plan turns of the resolved Claude Code and Codex releases',
      'Qualify side questions of the resolved Claude Code and Codex releases',
      'Qualify the resolved Codex release against its native adapter',
    ])
    for (const step of qualifications) {
      expect(step.if).toBe('inputs.backend-only != true')
      expect(step.run).toContain('node scripts/dev/test-backend.mjs -p cairn-installation --test ')
      expect(step.run).toContain('--ignored')
      expect(step.run).not.toContain('CAIRN_TEST_REUSED_BUILD')
    }

    /* eslint-disable no-template-curly-in-string -- exact GitHub expressions shared with the image build */
    expect(qualifications[0].env).toEqual({
      OPENCODE_VERSION: '${{ needs.resolve.outputs.opencode }}',
      SERVED_OPENCODE: '${{ needs.resolve.outputs.served-opencode }}',
    })
    expect(qualifications[1].env).toEqual({
      CLAUDE_VERSION: '${{ needs.resolve.outputs.claude }}',
      SERVED_CLAUDE: '${{ needs.resolve.outputs.served-claude }}',
    })
    expect(qualifications[2].env).toEqual({
      ANTIGRAVITY_VERSION: '${{ needs.resolve.outputs.antigravity }}',
      ANTIGRAVITY_URL: '${{ needs.resolve.outputs.antigravity-url }}',
      ANTIGRAVITY_SHA512: '${{ needs.resolve.outputs.antigravity-sha512 }}',
    })
    expect(qualifications[5].env).toEqual({
      CODEX_VERSION: '${{ needs.resolve.outputs.codex }}',
      SERVED_CODEX: '${{ needs.resolve.outputs.served-codex }}',
    })
    for (const step of qualifications.slice(3, 5)) {
      expect(step.env).toEqual({
        CLAUDE_VERSION: '${{ needs.resolve.outputs.claude }}',
        CODEX_VERSION: '${{ needs.resolve.outputs.codex }}',
      })
    }

    /* eslint-enable no-template-curly-in-string */
    expect(qualifications[3].run).toContain('--test cli_qualification native_plan_turns:: -- --ignored --test-threads 1')
    expect(qualifications[4].run).toContain('--test cli_qualification native_side_questions:: -- --ignored --test-threads 1')
    expect(quality.jobs.backend.steps.find(step => step.run?.includes('--nextest --test-threads')).run).toContain('--nextest --test-threads 8 --no-fail-fast --color never --status-level all')
  })

  it('preserves CLI selection and combined migration prerequisites across full and isolated modes', () => {
    function runs(name, inputs, backendResult, cliResult, resolveResult = 'success', cancelled = false) {
      const job = quality.jobs[name]
      expect(job).toBeDefined()
      const expression = job.if.replace(/\b(inputs|needs)\.([a-z0-9-]+)\b/g, (_match, scope, property) => `${scope}[${JSON.stringify(property)}]`)
      const needs = {
        'resolve': { result: resolveResult },
        'backend': { result: backendResult },
        'cli-qualification': { result: cliResult },
      }
      // Match Actions' implicit success guard for any job without a status function.
      const dependencies = Array.isArray(job.needs) ? job.needs : [job.needs]
      if (!expression.includes('always()') && dependencies.some(name => needs[name].result !== 'success'))
        return false
      return Boolean(runInNewContext(expression, {
        inputs: { 'ci-diagnostic': '', ...inputs },
        needs,
        always: () => true,
        cancelled: () => cancelled,
      }, { timeout: 1000 }))
    }

    for (const cliResult of ['success', 'failure', 'cancelled', 'skipped']) {
      for (const backendResult of ['success', 'failure', 'cancelled', 'skipped']) {
        for (const validationOnly of [false, true]) {
          const full = {
            'ci-diagnostic': 'none',
            'backend-only': false,
            'validation-only': validationOnly,
            'backend-qualification': 'backend-migration',
          }
          expect(runs('cli-qualification', full, backendResult, cliResult)).toBe(true)
          expect(runs('backend-migration-qualification', full, backendResult, cliResult)).toBe(backendResult === 'success' && cliResult === 'success')
          const backendOnly = { ...full, 'backend-only': true }
          expect(runs('cli-qualification', backendOnly, backendResult, cliResult, 'skipped')).toBe(false)
          expect(runs('backend-migration-qualification', backendOnly, backendResult, cliResult, 'skipped')).toBe(backendResult === 'success')
        }
      }
    }

    for (const diagnostic of ['backend', 'native', 'storage']) {
      for (const backendOnly of [false, true]) {
        for (const cliResult of ['success', 'failure', 'cancelled', 'skipped']) {
          const inputs = { 'ci-diagnostic': diagnostic, 'backend-only': backendOnly }
          expect(runs('cli-qualification', inputs, 'success', cliResult)).toBe(false)
        }
      }
    }

    for (const diagnostic of ['', 'none'])
      expect(runs('cli-qualification', { 'ci-diagnostic': diagnostic }, 'success', 'skipped')).toBe(true)

    for (const [diagnostic, backendOnly, selection, expected] of [
      ['none', false, 'none', [true, true, false]],
      ['', false, 'none', [true, true, false]],
      ['none', false, 'backend-migration', [true, true, true]],
      ['none', true, 'backend-migration', [true, false, true]],
      ['backend', true, 'none', [true, false, false]],
      ['native', true, 'none', [false, false, false]],
    ]) {
      for (const validationOnly of [false, true]) {
        const inputs = {
          'ci-diagnostic': diagnostic,
          'backend-only': backendOnly,
          'backend-qualification': selection,
          'validation-only': validationOnly,
        }
        const resolveResult = backendOnly ? 'skipped' : 'success'
        const backend = runs('backend', inputs, 'skipped', 'skipped', resolveResult)
        const backendResult = backend ? 'success' : 'skipped'
        const cli = runs('cli-qualification', inputs, backendResult, 'skipped', resolveResult)
        const migration = runs('backend-migration-qualification', inputs, backendResult, cli ? 'success' : 'skipped', resolveResult)
        expect([backend, cli, migration]).toEqual(expected)
      }
    }

    for (const resolveResult of ['failure', 'cancelled', 'skipped'])
      expect(runs('cli-qualification', {}, 'success', 'success', resolveResult)).toBe(false)
    expect(runs('cli-qualification', {}, 'success', 'success', 'success', true)).toBe(false)
    for (const selection of ['none', undefined])
      expect(runs('backend-migration-qualification', { 'backend-qualification': selection }, 'success', 'success')).toBe(false)
    expect(runs('backend-migration-qualification', { 'backend-qualification': 'backend-migration' }, 'success', 'success', 'success', true)).toBe(false)
  })

  it('requires the selected physical qualification for image publication and bypasses it when unselected', () => {
    const publish = quality.jobs.publish
    expect(publish.needs).toContain('backend-migration-qualification')
    expect(publish.if).toContain('inputs.backend-qualification != \'backend-migration\' || needs.backend-migration-qualification.result == \'success\'')

    const expression = publish.if
      .replaceAll('inputs.backend-qualification', 'selection')
      .replaceAll('inputs.validation-only', 'validationOnly')
      .replace(/\bneeds\.([a-z0-9-]+)\b/g, (_match, name) => `needs[${JSON.stringify(name)}]`)
    const baseNeeds = {
      'resolve': { result: 'success', outputs: { android_direct_run: 'true' } },
      'build': { result: 'success' },
      'quality': { result: 'success' },
      'rust-check': { result: 'success' },
      'backend': { result: 'success' },
      'cli-qualification': { result: 'success' },
      'node-checks': { result: 'success' },
      'browser': { result: 'success' },
      'network-bench': { result: 'success' },
      'native-runtime': { result: 'success' },
      'native-runtime-xfs': { result: 'success' },
      'android-direct-build': { result: 'success' },
      'android-direct': { result: 'success' },
      'image': { result: 'success', outputs: { published: 'true' } },
      'beacon-image': { result: 'success', outputs: { published: 'true' } },
    }
    const canPublish = (selection, migrationResult, backendResult = 'success', validationOnly = false, cliResult = 'success') => runInNewContext(expression, {
      selection,
      validationOnly,
      needs: {
        ...baseNeeds,
        'backend': { result: backendResult },
        'cli-qualification': { result: cliResult },
        'backend-migration-qualification': { result: migrationResult },
      },
      always: () => true,
      cancelled: () => false,
    }, { timeout: 1000 })

    expect(canPublish('backend-migration', 'success')).toBe(true)
    expect(canPublish('backend-migration', 'failure')).toBe(false)
    expect(canPublish('backend-migration', 'skipped')).toBe(false)
    expect(canPublish('backend-migration', 'cancelled')).toBe(false)
    for (const cliResult of ['success', 'failure', 'cancelled', 'skipped']) {
      for (const selection of ['none', 'backend-migration']) {
        expect(canPublish(selection, selection === 'none' ? 'skipped' : 'success', 'success', false, cliResult)).toBe(cliResult === 'success')
        expect(canPublish(selection, 'success', 'success', true, cliResult)).toBe(false)
      }
    }

    expect(canPublish('none', 'skipped')).toBe(true)
    expect(canPublish(undefined, 'skipped')).toBe(true)
    expect(canPublish(undefined, 'skipped', 'success', true)).toBe(false)

    // Verify resolve wires android-direct change detection with full tree history and actions:read.
    const resolveJob = quality.jobs.resolve
    expect(resolveJob.permissions).toMatchObject({ contents: 'read', actions: 'read' })
    const resolveCheckout = resolveJob.steps.find(step => step.uses?.startsWith('actions/checkout@'))
    expect(resolveCheckout.with).toMatchObject({ 'fetch-depth': 0, 'filter': 'blob:none' })
    const directDetectStep = resolveJob.steps.find(step => step.id === 'android-direct')
    expect(directDetectStep.run).toBe('node scripts/android/android-changes.mjs --mode android-direct')
    expect(directDetectStep.env.GH_TOKEN).toBe(`\${{ github.token }}`)
    expect(resolveJob.outputs.android_direct_run).toBe(`\${{ steps.android-direct.outputs.should_run }}`)

    // Skipping android-direct is allowed only when resolve explicitly emitted android_direct_run == 'false'.
    const canPublishDirect = (androidDirectRun, buildResult, directResult) => runInNewContext(expression, {
      selection: 'none',
      validationOnly: false,
      needs: {
        ...baseNeeds,
        'resolve': { result: 'success', outputs: { android_direct_run: androidDirectRun } },
        'backend-migration-qualification': { result: 'skipped' },
        'android-direct-build': { result: buildResult },
        'android-direct': { result: directResult },
      },
      always: () => true,
      cancelled: () => false,
    }, { timeout: 1000 })
    expect(canPublishDirect('false', 'skipped', 'skipped')).toBe(true)
    expect(canPublishDirect('true', 'success', 'success')).toBe(true)
    expect(canPublishDirect('true', 'skipped', 'skipped')).toBe(false)
    expect(canPublishDirect('true', 'success', 'failure')).toBe(false)
    expect(canPublishDirect('', 'skipped', 'skipped')).toBe(false)
  })

  it('ships the files for Macs in every published image', () => {
    for (const name of ['image', 'beacon-image']) {
      const { needs, steps } = quality.jobs[name]
      expect(needs).toContain('macos-release')
      const download = steps.findIndex(step => step.with?.name === 'macos-node')
      expect(steps[download].if).toBe('env.PUBLISH == \'true\'')
      expect(steps[download].with.path).toBe('deploy/nodes/macos')
      expect(download).toBeLessThan(steps.findIndex(step => step.id === 'build'))
    }

    const runs = (validationOnly, storage, resolve, macos) => runInNewContext(quality.jobs.image.if
      .replaceAll('inputs.validation-only', 'validationOnly')
      .replaceAll('inputs.vm-storage-qualification', 'storage')
      .replaceAll('needs.resolve.result', 'resolve')
      .replaceAll('needs.macos-release.result', 'macos'), {
      validationOnly,
      storage,
      resolve,
      macos,
      always: () => true,
      cancelled: () => false,
    }, { timeout: 1000 })
    expect(runs(false, false, 'success', 'success')).toBe(true)
    expect(runs(false, false, 'success', 'failure')).toBe(false)
    expect(runs(false, false, 'skipped', 'skipped')).toBe(false)
    expect(runs(true, true, 'success', 'skipped')).toBe(true)
    expect(runs(true, false, 'success', 'skipped')).toBe(false)
  })

  it('keeps every split validation in the image publication gate', () => {
    for (const name of ['build', 'quality', 'rust-check', 'backend', 'cli-qualification', 'node-checks', 'browser', 'network-bench', 'native-runtime', 'native-runtime-xfs', 'android-direct-build', 'android-direct', 'image', 'beacon-image']) {
      expect(quality.jobs.publish.needs).toContain(name)
      expect(quality.jobs.publish.if).toContain(`needs.${name}.result == 'success'`)
    }
  })

  it('allows a pinned legacy reference in full validation without changing normal release comparisons', () => {
    expect(quality.on.workflow_dispatch.inputs['native-reference']).toMatchObject({ type: 'string', default: '' })
    const reference = quality.jobs['native-runtime'].steps.find(step => step.id === 'native-reference-key')
    expect(reference.env.EVENT_REFERENCE_SHA).toContain('inputs.validation-only == true && inputs.native-reference')
    expect(reference.env.EVENT_REFERENCE_SHA).toContain('inputs.ci-diagnostic == \'native\' && inputs.diagnostic-reference')
    expect(reference.run).toContain('python3 scripts/ci/native_reference.py')
  })

  it('uses bounded exact-key third-party Rust dependency caches without restore-keys or diagnostic bleed', () => {
    expect(existsSync(new URL('../../.github/actions/cache-rust/action.yaml', import.meta.url))).toBe(false)
    const restoreAction = parse(readFileSync(new URL('../../.github/actions/restore-rust-deps/action.yaml', import.meta.url), 'utf8'))
    const saveAction = parse(readFileSync(new URL('../../.github/actions/save-rust-deps/action.yaml', import.meta.url), 'utf8'))
    const metaStep = restoreAction.runs.steps.find(step => step.id === 'meta')
    expect(metaStep.env.CACHE_ROLE).toBe(`\${{ inputs.key }}`)
    expect(metaStep.env.CACHE_OS).toBe(`\${{ runner.os }}`)
    expect(metaStep.env.CACHE_HASH).toBe(`\${{ hashFiles('Cargo.lock', 'vendor/**') }}`)
    expect(metaStep.run).toContain('rust1.97.1')
    expect(metaStep.run).not.toContain('${{')

    const restoreCache = restoreAction.runs.steps.find(step => step.uses === 'actions/cache/restore@v6.1.0')
    expect(restoreCache.with['restore-keys']).toBeUndefined()
    expect(restoreCache.with.path).not.toContain('target/debug/incremental')

    const pruneStep = saveAction.runs.steps.find(step => step.id === 'prune')
    const saveCache = saveAction.runs.steps.find(step => step.uses === 'actions/cache/save@v6.1.0')
    expect(pruneStep.run).toBe('node scripts/ci/prune-rust-dep-cache.mjs')
    expect(saveCache.with.path).toBe(restoreCache.with.path)
    expect(saveAction.inputs['cache-hit'].required).toBe(false)

    // Evaluate save-rust-deps ref and cache-hit gating expressions across branches, tags, and hits.
    const evalSave = (expr, { ref, cacheHit, shouldSave = 'true' }) => runInNewContext(
      expr
        .replaceAll('inputs.cache-hit', 'cacheHit')
        .replaceAll('steps.prune.outputs.should_save', 'shouldSave'),
      {
        github: { ref },
        cacheHit,
        shouldSave,
        startsWith: (value, prefix) => value.startsWith(prefix),
      },
      { timeout: 1000 },
    )
    expect(evalSave(pruneStep.if, { ref: 'refs/tags/v1.0.0', cacheHit: '' })).toBe(true)
    expect(evalSave(pruneStep.if, { ref: 'refs/heads/main', cacheHit: 'false' })).toBe(true)
    expect(evalSave(pruneStep.if, { ref: 'refs/heads/feature', cacheHit: '' })).toBe(false)
    expect(evalSave(pruneStep.if, { ref: 'refs/tags/v1.0.0', cacheHit: 'true' })).toBe(false)
    expect(evalSave(saveCache.if, { ref: 'refs/tags/v1.0.0', cacheHit: '', shouldSave: 'true' })).toBe(true)
    expect(evalSave(saveCache.if, { ref: 'refs/tags/v1.0.0', cacheHit: '', shouldSave: 'false' })).toBe(false)

    for (const name of ['build', 'rust-check', 'backend', 'cli-qualification', 'node-checks']) {
      const steps = quality.jobs[name].steps
      expect(steps.some(step => step.uses === './.github/actions/cache-rust')).toBe(false)
      expect(steps.some(step => step.uses?.startsWith('actions/cache'))).toBe(false)
      expect(steps.some(step => step.run?.includes('rustup toolchain install 1.97.1')), name).toBe(true)
      const beforeIndex = steps.findIndex(step => step.uses === './.github/actions/observe-rust-build' && step.with?.phase === 'before-build')
      const restoreIndex = steps.findIndex(step => step.uses === './.github/actions/restore-rust-deps')
      const saveIndex = steps.findIndex(step => step.uses === './.github/actions/save-rust-deps')
      const afterIndex = steps.findIndex(step => step.uses === './.github/actions/observe-rust-build' && step.with?.phase === 'after-build')
      expect(restoreIndex, name).toBeGreaterThan(beforeIndex)
      expect(saveIndex, name).toBeGreaterThan(restoreIndex + 1)
      expect(afterIndex, name).toBeGreaterThan(saveIndex)

      const restore = steps[restoreIndex]
      const save = steps[saveIndex]
      expect(restore.id, name).toBe('rust-deps')
      expect(restore.with.key, name).toBe(name)
      expect(save.with['cache-key'], name).toBe(`\${{ steps.rust-deps.outputs.cache-key }}`)
      expect(save.with['cache-hit'], name).toBe(`\${{ steps.rust-deps.outputs.cache-hit }}`)
      if (name === 'backend') {
        expect(restore.if).toBe('inputs.ci-diagnostic != \'backend\'')
        expect(save.if).toBe('inputs.ci-diagnostic != \'backend\'')
      }
    }

    const referenceCaches = quality.jobs['native-runtime'].steps.filter(step => step.uses?.startsWith('actions/cache'))
    expect(referenceCaches).toHaveLength(2)
    for (const step of referenceCaches) {
      expect(step.with.path).toBe('reference-native/')
      expect(step.with.key).toContain('steps.native-reference-key.outputs.key')
    }

    expect(referenceCaches[0].with.key).toBe(referenceCaches[1].with.key)
  })

  it('allows an explicit native baseline only for validation without publication', () => {
    const selection = quality.jobs['native-runtime'].steps.find(step => step.id === 'native-reference-key')
    expect(quality.on.workflow_dispatch.inputs['native-reference'].default).toBe('')
    const expression = selection.env.EVENT_REFERENCE_SHA.slice(3, -2)
      .replaceAll('inputs.validation-only', 'validationOnly')
      .replaceAll('inputs.native-reference', 'baseline')
      .replaceAll('inputs.ci-diagnostic', 'diagnostic')
      .replaceAll('inputs.diagnostic-reference', 'diagnosticBaseline')
    const context = {
      baseline: 'explicit-base',
      diagnostic: 'none',
      diagnosticBaseline: '',
    }
    expect(runInNewContext(expression, { ...context, validationOnly: true })).toBe('explicit-base')
    expect(runInNewContext(expression, { ...context, validationOnly: false })).toBe('')
  })

  it('observes capacity around actual cold builds without introducing a cache or writer mode', () => {
    const action = parse(readFileSync(new URL('../../.github/actions/observe-rust-build/action.yaml', import.meta.url), 'utf8'))
    expect(Object.keys(action.inputs)).toEqual(['phase'])
    expect(action.runs.steps.some(step => step.uses?.startsWith('actions/cache'))).toBe(false)
    const observation = action.runs.steps.find(step => step.run?.includes('ci-rust-build-observation.mjs'))
    expect(observation['continue-on-error']).toBe(true)
    const upload = action.runs.steps.find(step => step.uses?.startsWith('actions/upload-artifact'))
    expect(upload['continue-on-error']).toBe(true)
    expect(upload.with.path).toContain('runner.temp')
    for (const name of ['build', 'rust-check', 'backend', 'cli-qualification', 'node-checks']) {
      const steps = quality.jobs[name].steps
      const before = steps.findIndex(step => step.uses === './.github/actions/observe-rust-build' && step.with?.phase === 'before-build')
      const after = steps.findIndex(step => step.uses === './.github/actions/observe-rust-build' && step.with?.phase === 'after-build')
      expect(before).toBeGreaterThan(-1)
      expect(after).toBeGreaterThan(before)
      expect(after).toBe(steps.length - 1)
      expect(steps[after].if).toBe('always()')
    }
  })

  it('observes exact archived native fixtures symmetrically while keeping original binaries and qualification flags', () => {
    const steps = quality.jobs['native-runtime'].steps
    const reference = steps.find(step => step.name === 'Qualify the exact reference on the current disposable host')
    const candidate = steps.find(step => step.name === 'Qualify local disks, systemd ownership and crash recovery')
    expect(reference.run).toContain('git archive "$REFERENCE_SHA" scripts/tests deploy/nodes/native-host.py')
    // eslint-disable-next-line no-template-curly-in-string -- literal shell fallback is the provenance contract
    expect(candidate.run).toContain('git archive "${DIAGNOSTIC_CANDIDATE:-HEAD}" scripts/tests deploy/nodes/native-host.py')
    // eslint-disable-next-line no-template-curly-in-string -- literal GitHub expression is the provenance contract
    expect(candidate.env.DIAGNOSTIC_CANDIDATE).toBe('${{ inputs.ci-diagnostic == \'native\' && inputs.diagnostic-candidate || \'\' }}')
    expect(reference.run).toContain('native_admission_overlay.py "$reference_fixture" reference')
    expect(candidate.run).toContain('native_admission_overlay.py "$candidate_fixture" candidate')
    expect(reference.run).toContain('--repo "$reference_fixture" --native-runtime reference-native/cairn --qualifier reference-native/examples/native_storage_qualifier')
    expect(candidate.run).toContain('--repo "$candidate_fixture" --native-runtime target/debug/cairn --qualifier target/debug/examples/native_storage_qualifier')
    expect(candidate.run).toContain('CAIRN_NATIVE_DOCKER_QUALIFY=1')
    expect(candidate.run).toContain('CAIRN_NATIVE_CONNECTOR_REFERENCE=1')
    expect(candidate.run).not.toContain('CAIRN_NATIVE_XFS_SMOKE=1')
    expect(reference.run).not.toContain('CAIRN_NATIVE_DOCKER_QUALIFY=1')
    expect(steps.indexOf(candidate)).toBeGreaterThan(steps.indexOf(reference))

    const xfsJob = quality.jobs['native-runtime-xfs']
    expect(xfsJob.needs).toEqual(['resolve', 'build'])
    const xfsRun = xfsJob.steps.find(step => step.name === 'Qualify native XFS reflink and project quota smoke')
    expect(xfsRun.run).toContain('CAIRN_NATIVE_XFS_SMOKE=1')
    expect(xfsRun.run).toContain('--native-runtime target/debug/cairn --qualifier target/debug/examples/native_storage_qualifier')
  })

  it('keeps all native preparation tests after their verified candidate producer', () => {
    const steps = quality.jobs['native-runtime'].steps
    const host = steps.findIndex(step => step.name === 'Prepare disposable host block storage')
    const toolchain = steps.findIndex(step => step.run === 'rustup toolchain install 1.97.1 --profile minimal')
    const pair = steps.findIndex(step => step.name === 'Build the immutable diagnostic pair')
    const verify = steps.findIndex(step => step.name === 'Verify the exact reference binaries')
    const consumers = steps.filter(step => step.run?.includes('-p test_native_local_runtime.py'))
    expect(consumers).toHaveLength(1)
    const consumer = consumers[0]
    const index = steps.indexOf(consumer)
    expect(host).toBeLessThan(toolchain)
    expect(toolchain).toBeLessThan(pair)
    expect(steps[pair].run.indexOf('apt-get install -y --no-install-recommends libclang-dev')).toBeLessThan(steps[pair].run.indexOf('scripts/ci/ci-diagnostic-native-build.mjs'))
    expect(pair).toBeLessThan(verify)
    expect(verify).toBeLessThan(index)
    expect(index).toBeLessThan(steps.findIndex(step => step.name === 'Qualify the exact reference on the current disposable host'))
    expect(steps[host].run).not.toContain('test_native_local_runtime.py')
    expect(consumer.if).toBeUndefined()

    expect(consumer.run).toContain('scripts/ci/ci-deadline.mjs "$PWD/native-diagnostics/preparation" 90 -- python3 -m unittest discover -s scripts/tests -p test_native_local_runtime.py -v')
    expect(consumer.run).not.toMatch(/(?:--filter|--ignore|\s-k\s)/)
    expect(steps.filter(step => step.run?.includes('node scripts/ci/ci-diagnostic-native-build.mjs'))).toHaveLength(1)
    const preparationTests = readFileSync(new URL('./test_native_local_runtime.py', import.meta.url), 'utf8')
    expect(preparationTests.match(/^\s+def test_/gm)).toHaveLength(6)
  })

  it('isolates each diagnostic job even when legacy independent inputs are populated', () => {
    function runsWith(inputs, event = 'workflow_dispatch', ref = 'refs/heads/feature', resolveOutputs = { android_direct_run: 'true' }) {
      const results = {}

      function run(name) {
        if (Object.hasOwn(results, name))
          return results[name]
        const job = quality.jobs[name]
        const dependencies = Array.isArray(job.needs) ? job.needs : job.needs ? [job.needs] : []
        const needs = Object.fromEntries(dependencies.map(dependency => [dependency, {
          result: run(dependency) ? 'success' : 'skipped',
          outputs: dependency === 'resolve'
            ? resolveOutputs
            : { published: String(inputs['validation-only'] !== true) },
        }]))
        const expression = (job.if ?? 'true')
          .replace(/\b(inputs|needs)\.([a-z0-9-]+)\b/g, (_match, scope, property) => `${scope}[${JSON.stringify(property)}]`)
        const failedDependency = dependencies.some(dependency => !results[dependency])
        const enabled = !failedDependency || expression.includes('always()')
        results[name] = enabled && Boolean(runInNewContext(expression, {
          inputs,
          needs,
          github: { event_name: event, ref },
          always: () => true,
          cancelled: () => false,
          startsWith: (value, prefix) => value.startsWith(prefix),
        }, { timeout: 1000 }))
        return results[name]
      }

      for (const name of Object.keys(quality.jobs))
        run(name)
      return Object.keys(results).filter(name => results[name]).sort()
    }

    const legacy = {
      'backend-only': true,
      'validation-only': true,
      'backend-qualification': 'none',
      'exclusive-android': true,
      'browser-workers': '2',
    }
    for (const mode of ['backend', 'native']) {
      expect(runsWith({ ...legacy, 'ci-diagnostic': mode })).toEqual([mode === 'native' ? 'native-runtime' : 'backend'])
    }

    expect(runsWith({ ...legacy, 'ci-diagnostic': 'macos' })).toEqual(['macos-development'])

    for (const mode of ['', 'none']) {
      expect(runsWith({ ...legacy, 'ci-diagnostic': mode })).toEqual(['backend', 'rust-check'])
    }

    // A version tag has no dispatch inputs and runs the complete qualification through deployment.
    const manualOnly = ['backend-migration-qualification', 'macos-development', 'storage-development', 'vm-discard-qualification']
    const release = Object.keys(quality.jobs).filter(name => !manualOnly.includes(name)).sort()
    expect(runsWith({ 'ci-diagnostic': '' }, 'push', 'refs/tags/v1.0.0')).toEqual(release)
    expect(runsWith({ 'ci-diagnostic': '' }, 'push', 'refs/tags/v1.0.0', { android_direct_run: 'false' })).toEqual(
      release.filter(name => !['android-direct-build', 'android-direct'].includes(name)),
    )
    const full = {
      'ci-diagnostic': 'none',
      'backend-only': false,
      'validation-only': false,
      'backend-qualification': 'none',
    }
    expect(runsWith(full)).toEqual(release.filter(name => name !== 'deploy'))
    expect(runsWith({ ...full, 'validation-only': true })).toEqual(release.filter(name => !['macos-release', 'image', 'beacon-image', 'publish', 'deploy'].includes(name)))

    expect(quality.on.pull_request).toBeUndefined()
    expect(quality.on.push.tags).toEqual(['v*'])
  })

  it('gives installer and update fixtures their own database and web assets', () => {
    const job = quality.jobs['node-checks']
    expect(job.services.postgres.env.POSTGRES_DB).toBe('cairn_beacon_test')
    expect(job.services.postgres.ports).toContain('5432:5432')
    expect(job.env.CAIRN_BEACON_TEST_DATABASE_URL).toBe('postgres://cairn:test-only@localhost:5432/cairn_beacon_test')
    const web = job.steps.findIndex(step => step.run?.includes('vite build --config apps/web/vite.config.ts'))
    const containers = job.steps.findIndex(step => step.run?.includes('python3 tests/installation_update_containers.py'))
    expect(web).toBeGreaterThan(-1)
    expect(containers).toBeGreaterThan(web)
    const nodeRuns = job.steps.map(step => step.run ?? '').join('\n')
    for (const required of [
      'pnpm validate:pr deploy',
      'python3 scripts/tests/guest_projects_test.py',
      'bash tests/installation-installer-container.sh',
      'python3 tests/installation_update_containers.py',
      'pnpm test:backend --workspace --example native_storage_qualifier',
      'node scripts/ci/qualify-native-quota.mjs',
    ]) {
      expect(nodeRuns, required).toContain(required)
    }

    // Unit/integration tests already executed by the backend job must not be duplicated in node-checks.
    for (const duplicate of ['--lib', '--test worker', 'storage::', 'native::directory::', 'microvm::pool::', 'runner::'])
      expect(nodeRuns, duplicate).not.toContain(duplicate)

    const quotaScript = readFileSync(new URL('../ci/qualify-native-quota.mjs', import.meta.url), 'utf8')
    expect(quotaScript).toContain('\'--workspace\', \'--lib\', \'--no-run\'')
    expect(quotaScript).toContain('\'--workspace\', \'--bin\', \'cairn\'')
  })

  it('runs every network topology exactly once on independent hosts', () => {
    const scenarios = quality.jobs['network-bench'].strategy.matrix.include.flatMap(group => group.scenarios.split(' '))
    expect(scenarios.sort()).toEqual(['same-lan', 'mdns-only-client', 'nat-client', 'nat-installation', 'nat-both', 'udp-blocked', 'symmetric-nat', 'symmetric-client', 'same-server', 'network-change', 'packet-loss', 'qualification'].sort())
    expect(quality.jobs['network-bench'].strategy['fail-fast']).toBe(false)
  })

  it('runs the actual missing-only network preparer before every unchanged topology suite', () => {
    for (const name of ['network-bench', 'android-direct']) {
      const steps = quality.jobs[name].steps
      expect(steps.some(step => step.run === `node scripts/ci/prepare-network-tools.mjs ${name}`)).toBe(true)
      expect(steps.some(step => step.run?.startsWith('sudo apt-get update'))).toBe(false)
    }

    const buildStep = quality.jobs.build.steps.find(step => step.name === 'Build the browser-test backend and frontend')
    expect(buildStep.run.match(/\bcargo build\b/g)).toHaveLength(1)
    expect(buildStep.run).toContain('--workspace')
    expect(buildStep.run).toContain('vite build --config tests/network-qualification.vite.ts')
    expect(quality.jobs.build.steps.some(step => step.with?.name === 'network-qualification-bundle')).toBe(true)

    const networkSteps = quality.jobs['network-bench'].steps
    expect(networkSteps.some(step => step.run?.includes('vite build'))).toBe(false)
    expect(networkSteps.some(step => step.with?.name === 'network-qualification-bundle')).toBe(true)
    expect(networkSteps.some(step => step.uses?.startsWith('actions/cache@') && step.with?.path === '~/.cache/ms-playwright')).toBe(true)

    const network = networkSteps.find(step => step.name === 'Validate real network topology and authenticated sessions')
    expect(network.env.NETWORK_GROUP).toBe(`\${{ matrix.group }}`)
    expect(network.run).toContain('if [[ "$NETWORK_GROUP" == "lan" ]]; then')
    expect(network.run).toContain('python3 tests/network_bench_test.py')
    expect(network.run).toContain('python3 tests/network_probe_test.py')
    expect(network.run).toContain('python3 tests/stun_docker_test.py')
  })

  it('reclaims only unused Android SDK packages and checks userdata headroom before emulator boot', () => {
    const job = quality.jobs['android-direct']
    const steps = job.steps
    const prune = steps.findIndex(step => step.run === 'node scripts/android/android-emulator-sdk.mjs prune')
    const install = steps.findIndex(step => step.uses === './.github/actions/setup-android-emulator')
    const preflight = steps.findIndex(step => step.run === 'node scripts/android/android-emulator-sdk.mjs preflight')
    const emulatorIndex = steps.findIndex(step => step.uses?.startsWith('reactivecircus/android-emulator-runner@'))

    expect(prune).toBeGreaterThan(-1)
    expect(prune).toBeLessThan(install)
    expect(install).toBeLessThan(emulatorIndex)
    expect(install).toBeLessThan(preflight)
    expect(preflight).toBeLessThan(emulatorIndex)
    expect(job['timeout-minutes']).toBe(20)

    expect(steps[install].with['build-packages']).toBe('build-tools;37.0.0 platforms;android-36')

    const emulator = steps[emulatorIndex]
    expect(emulator.with).toMatchObject({
      'api-level': 36,
      'arch': 'x86_64',
      'target': 'google_apis',
      'profile': 'pixel_6',
    })
    expect(emulator.with['disk-size']).toBeUndefined()
    expect(emulator.with['pre-emulator-launch-script']).toBe('node scripts/android/android-emulator-sdk.mjs preflight')
    expect(emulator.with['working-directory']).toBeUndefined()
    expect(emulator.with['emulator-boot-timeout']).toBeUndefined()
    expect(emulator.with.script).toContain('python3 tests/network-bench.py')
    expect(steps[preflight].name).toBe('Check emulator userdata disk headroom')

    const packages = [
      'build-tools;34.0.0 | 34.0.0 | Android SDK Build-Tools 34',
      'build-tools;37.0.0 | 37.0.0 | Android SDK Build-Tools 37',
      'cmake;3.31.5 | 3.31.5 | CMake 3.31.5',
      'ndk;27.3.13750724 | 27.3.13750724 | NDK',
      'platforms;android-35 | 3 | Android SDK Platform 35',
      'platforms;android-36 | 2 | Android SDK Platform 36',
      'system-images;android-35;google_apis;x86_64 | 1 | Android image 35',
      'system-images;android-36;google_apis;x86_64 | 7 | Android image 36',
    ].join('\n')

    expect(sdkPackagesToRemove(packages)).toEqual([
      'build-tools;34.0.0',
      'cmake;3.31.5',
      'ndk;27.3.13750724',
      'platforms;android-35',
      'system-images;android-35;google_apis;x86_64',
    ])

    expect(capacityPlan(AVD_USERDATA_BYTES_REQUIRED + AVD_HOST_HEADROOM_BYTES).sufficient).toBe(true)
    expect(capacityPlan(AVD_USERDATA_BYTES_REQUIRED + AVD_HOST_HEADROOM_BYTES - 1).sufficient).toBe(false)
    expect(AVD_USERDATA_BYTES_REQUIRED).toBe(7_730_941_133)
    expect(AVD_USERDATA_BYTES_REQUIRED + AVD_HOST_HEADROOM_BYTES).toBe(8_267_812_045)
    expect(capacityPlan(7_909_670_912).sufficient).toBe(false)
    expect(capacityPlan(8_267_812_044).sufficient).toBe(false)
    expect(capacityPlan(8_267_812_045).sufficient).toBe(true)
  })

  it('delivers the pinned local package closure from this build before network preparation', () => {
    const build = quality.jobs.build.steps
    const acquire = build.findIndex(step => step.run === 'node scripts/ci/ci-network-package-closure.mjs acquire target/ci-network-tools')
    const upload = build.findIndex(step => step.with?.name === 'network-tools-noble-amd64-v1')
    expect(acquire).toBeGreaterThan(-1)
    expect(upload).toBeGreaterThan(acquire)
    expect(build[upload].with).toMatchObject({ 'path': 'target/ci-network-tools/', 'retention-days': 1 })
    const consumer = quality.jobs['network-bench']
    expect(consumer.needs).toContain('build')
    const download = consumer.steps.findIndex(step => step.with?.name === 'network-tools-noble-amd64-v1')
    const prepare = consumer.steps.findIndex(step => step.run === 'node scripts/ci/prepare-network-tools.mjs network-bench')
    expect(download).toBeGreaterThan(-1)
    expect(download).toBeLessThan(prepare)
    expect(consumer.steps[download].with).toEqual({ name: 'network-tools-noble-amd64-v1', path: 'target/ci-network-tools/' })
    expect(quality.jobs['android-direct'].steps.some(step => step.with?.name === 'network-tools-noble-amd64-v1')).toBe(false)
  })

  it('runs every native network scenario once with one shared APK producer', () => {
    const build = quality.jobs['android-direct-build']
    const device = quality.jobs['android-direct']
    expect(device.needs).toContain('android-direct-build')
    expect(device.strategy.matrix.scenario).toEqual(['same-lan', 'udp-blocked', 'network-change'])
    expect(device.strategy['fail-fast']).toBe(false)
    expect(device.steps.some(step => step.run?.includes('gradlew'))).toBe(false)
    const upload = build.steps.find(step => step.with?.name === 'android-direct-apks')
    expect(upload.with.path).toContain('apk/debug/app-debug.apk')
    expect(upload.with.path).toContain('apk/androidTest/debug/app-debug-androidTest.apk')
    const download = device.steps.find(step => step.with?.name === 'android-direct-apks')
    expect(download.with.path).toBe('apps/android/app/build/outputs/apk/')
    const observe = device.steps.find(step => step.name === 'Observe native responses, network restart and revocation')
    expect(observe.env.ANDROID_SCENARIO).toContain('matrix.scenario')
    expect(observe.with.script).toContain('"$ANDROID_SCENARIO" --android')
  })

  it('retains complete browser shard coverage and unique evidence names', () => {
    const groups = quality.jobs.browser.strategy.matrix.include
    expect(new Set(groups.map(group => group.group)).size).toBe(groups.length)
    expect(groups.filter(group => group.projects === 'journeys*').map(group => group.shard).sort()).toEqual(['1/6', '2/6', '3/6', '4/6', '5/6', '6/6'])
    expect(groups.filter(group => group.projects === 'layout-webkit-*').map(group => group.shard).sort()).toEqual(['1/2', '2/2'])
    expect(groups.filter(group => group.projects === 'layout-chromium-*')).toHaveLength(1)
  })

  it('builds and delivers the SQL fixture before real Postgres and browser qualification without psql installation', () => {
    const build = quality.jobs.build.steps
    expect(build.find(step => step.name === 'Build the browser-test backend and frontend').run).toContain('--example beacon_sql_fixture')
    expect(build.find(step => step.with?.name === 'browser-backend').with.path).toContain('target/debug/examples/beacon_sql_fixture')
    const downloadAction = parse(readFileSync(new URL('../../.github/actions/download-browser-artifacts/action.yaml', import.meta.url), 'utf8'))
    const defaultBinaries = downloadAction.inputs.binaries.default
    expect(defaultBinaries).toContain('target/debug/examples/beacon_sql_fixture')
    expect(downloadAction.runs.steps.some(step => step.run?.includes('chmod +x'))).toBe(true)
    for (const name of ['browser', 'network-bench', 'android-direct']) {
      const steps = quality.jobs[name].steps
      const download = steps.find(step => step.uses === './.github/actions/download-browser-artifacts')
      expect(download).toBeDefined()
      expect(download.with?.binaries ?? defaultBinaries).toContain('target/debug/examples/beacon_sql_fixture')
    }

    const steps = quality.jobs.browser.steps
    expect(steps.some(step => step.run?.includes('postgresql-client'))).toBe(false)
    const sql = steps.findIndex(step => step.run === 'pnpm exec tsx scripts/ci/qualify-beacon-sql-fixture.ts')
    const journeys = steps.findIndex(step => step.run?.includes('pnpm test:e2e'))
    expect(sql).toBeGreaterThan(-1)
    expect(sql).toBeLessThan(journeys)
    expect(quality.jobs.browser.services.postgres.image).toContain('postgres:17-alpine@sha256:')
  })

  it('keeps the browser execution deadline independent of slow preparation and evidence upload', () => {
    const job = quality.jobs.browser
    const tests = job.steps.find(step => step.run?.includes('pnpm test:e2e'))
    const executionMinutes = tests['timeout-minutes']
    expect(executionMinutes).toBe(14)

    // Run 41079506538 reached its first test after this preparation interval.
    // Replaying that delay must leave the complete execution budget and time
    // to upload the failure evidence before the outer job deadline.
    const preparationSeconds = (Date.parse('2026-10-30T15:33:02Z') - Date.parse('2026-10-30T15:23:43Z')) / 1000
    const evidenceSeconds = 60
    const requiredSeconds = preparationSeconds + executionMinutes * 60 + evidenceSeconds
    expect(job['timeout-minutes'] * 60).toBeGreaterThan(requiredSeconds)
  })

  it('checks capacity on tag builds and VM opt-ins after fixture setup and before any smoke', () => {
    const steps = quality.jobs.image.steps
    const capacity = steps.find(step => step.run === 'node scripts/ci/prepare-vm-storage-capacity.mjs')
    expect(capacity.if).toBe('(github.event_name == \'push\' && startsWith(github.ref, \'refs/tags/v\')) || (inputs.validation-only == true && inputs.vm-storage-qualification == true)')
    expect(capacity.env.VM_STORAGE_BUILDER).toBe(`\${{ steps.vm-builder.outputs.name }}`)
    expect(capacity.env.IMAGE_DIGEST).toBe(`\${{ steps.build.outputs.digest }}`)
    expect(capacity['continue-on-error']).toBeUndefined()
    const database = steps.findIndex(step => step.run === 'bash scripts/ci/start-smoke-postgres.sh')
    expect(database).toBeGreaterThan(-1)
    expect(steps.indexOf(capacity)).toBeGreaterThan(database)
    expect(steps.indexOf(capacity)).toBeLessThan(steps.findIndex(step => step.run?.includes('node tests/container-smoke.mjs')))
  })

  it('downloads the published image outside the runtime smoke deadline', () => {
    const steps = quality.jobs.image.steps
    const smokeIndex = steps.findIndex(step => step.run?.includes('node tests/container-smoke.mjs'))
    const pullIndex = steps.findIndex(step => step.run?.includes('docker --context default pull "$SMOKE_IMAGE"'))
    expect(pullIndex).toBeGreaterThan(-1)
    expect(pullIndex).toBeLessThan(smokeIndex)

    const pull = steps[pullIndex]
    // Locally built candidates already have the exact image and must not pull.
    expect(pull.if).toBe('steps.target.outputs.local == \'\'')
    expect(Number.isInteger(pull['timeout-minutes'])).toBe(true)
    // Run 41110883520 spent the complete three-minute docker-run budget pulling.
    expect(pull['timeout-minutes']).toBeGreaterThan(3)
    expect(pull['timeout-minutes']).toBeLessThanOrEqual(10)
  })

  it('keeps Android unit tests, lint and all device shards as publication prerequisites', () => {
    expect(android.jobs.detect.steps.some(step => step.run === 'node scripts/android/android-changes.mjs')).toBe(true)
    expect(android.jobs.detect.outputs.should_run).toContain('should_run')
    const downstreamJobs = Object.keys(android.jobs).filter(job => job !== 'detect')
    expect(downstreamJobs).toEqual(expect.arrayContaining(['check', 'build', 'device', 'device-report', 'release', 'publish']))
    for (const job of downstreamJobs) {
      const needs = Array.isArray(android.jobs[job].needs) ? android.jobs[job].needs : [android.jobs[job].needs]
      expect(needs, `${job} must wait on detect`).toContain('detect')
      expect(android.jobs[job].if, `${job} must respect detect.outputs.should_run`).toContain('needs.detect.outputs.should_run == \'true\'')
    }

    expect(android.jobs.check.strategy.matrix.task).toEqual(['testDebugUnitTest', 'lintDebug'])
    expect(android.jobs.device.strategy.matrix.shard).toContain('[1, 2, 3, 4]')
    const emulator = android.jobs.device.steps.find(step => step.uses?.startsWith('reactivecircus/android-emulator-runner@'))
    expect(emulator.with.script).toContain('--not-annotation build.cairn.app.ui.RobolectricTwin')
    for (const job of ['check', 'device', 'device-report', 'release']) {
      expect(android.jobs.publish.needs).toContain(job)
      expect(android.jobs.publish.if).toContain(`needs.${job}.result == 'success'`)
    }

    // Every @RobolectricTwin class must be backed by a Robolectric test in src/test/
    // with no device-only @Test methods, and must not suppress any required CI capture.
    const kotlinFiles = (root) => {
      const files = []
      for (const entry of readdirSync(root, { withFileTypes: true })) {
        const next = new URL(entry.isDirectory() ? `${entry.name}/` : entry.name, root)
        if (entry.isDirectory())
          files.push(...kotlinFiles(next))
        else if (entry.name.endsWith('.kt'))
          files.push(next)
      }

      return files
    }

    const androidTestDir = new URL('../../apps/android/app/src/androidTest/java/', import.meta.url)
    const scrollTestDir = new URL('../../apps/android/app/src/scrollTest/java/', import.meta.url)
    const robolectricDir = new URL('../../apps/android/app/src/test/java/', import.meta.url)
    const robolectricBases = new Set()
    for (const file of kotlinFiles(robolectricDir)) {
      const source = readFileSync(file, 'utf8')
      if (!/@RunWith\((?:Parameterized)?RobolectricTestRunner::class\)/.test(source) || /@Ignore\b/.test(source))
        continue
      for (const match of source.matchAll(/class\s+\w+(?:\([^)]*\))?\s*:\s*(\w+)/g))
        robolectricBases.add(match[1])
    }

    const scrollCases = new Map()
    for (const file of kotlinFiles(scrollTestDir)) {
      const name = file.pathname.split('/').at(-1).replace(/\.kt$/, '')
      scrollCases.set(name, readFileSync(file, 'utf8'))
    }

    const reportStep = android.jobs['device-report'].steps.find(step => step.env?.CAPTURES)
    const requiredCaptures = reportStep.env.CAPTURES.split(',')
    const producedCaptures = new Set()
    for (const file of kotlinFiles(androidTestDir)) {
      if (file.pathname.endsWith('/RobolectricTwin.kt'))
        continue
      const source = readFileSync(file, 'utf8')
      const baseMatch = /class\s+\w+\s*:\s*(\w+)/.exec(source)
      const isTwin = /^\s*@RobolectricTwin\b/m.test(source)
      if (isTwin) {
        expect(baseMatch, `${file.pathname} must extend a shared *Cases class`).not.toBeNull()
        expect(robolectricBases.has(baseMatch[1]), `${file.pathname} base ${baseMatch[1]} must run under Robolectric`).toBe(true)
        expect(source, `${file.pathname} must not define device-only @Test methods`).not.toMatch(/^\s*@Test\b/m)
      }
      else {
        const baseSource = baseMatch ? (scrollCases.get(baseMatch[1]) ?? '') : ''
        const combined = `${source}\n${baseSource}`
        for (const capturePath of requiredCaptures) {
          const [dir, fileName] = capturePath.split('/')
          const stem = fileName.replace(/\.png$/, '')
          const writesDir = combined.includes(`filesDir, "${dir}`)
          const writesFile = combined.includes(`"${fileName}"`) || combined.includes(`capture("${stem}")`)
          if (writesDir && writesFile)
            producedCaptures.add(capturePath)
        }
      }
    }

    expect([...producedCaptures].sort()).toEqual([...requiredCaptures].sort())
  })

  it('uses Lavapipe for the Android device suites on headless runners', () => {
    const emulator = android.jobs.device.steps.find(step => step.uses?.startsWith('reactivecircus/android-emulator-runner@'))
    expect(emulator.with['emulator-options'].split(/\s+/)).toEqual([
      '-no-window',
      '-gpu',
      'lavapipe',
      '-no-snapshot',
      '-noaudio',
      '-no-boot-anim',
    ])
  })

  it('sets up the shared Robolectric SDK cache before Android unit tests', () => {
    const setupAction = './.github/actions/setup-robolectric'
    const fullSteps = android.jobs.check.steps
    const spotless = fullSteps.find(step => step.name === 'Check Kotlin formatting')
    expect(spotless.if).toBe('matrix.task == \'lintDebug\'')
    const fullSetup = fullSteps.findIndex(step => step.uses === setupAction)
    expect(fullSetup).toBeGreaterThan(-1)
    expect(fullSteps[fullSetup].if).toBe('matrix.task == \'testDebugUnitTest\'')
    expect(fullSetup).toBeLessThan(fullSteps.findIndex(step => step.name === 'Unit tests or lint'))
  })

  it('keeps release Cargo compilation parallel and caches heavy Docker layers before application copies', () => {
    const cargoToml = readFileSync(new URL('../../Cargo.toml', import.meta.url), 'utf8')
    const releaseStart = cargoToml.indexOf('[profile.release]')
    expect(releaseStart).toBeGreaterThan(-1)
    const nextSection = cargoToml.indexOf('\n[', releaseStart + 1)
    const releaseSection = nextSection === -1 ? cargoToml.slice(releaseStart) : cargoToml.slice(releaseStart, nextSection)
    expect(releaseSection).toMatch(/^\s*lto\s*=\s*"thin"\s*(?:#.*)?$/m)
    expect(releaseSection).toMatch(/^\s*codegen-units\s*=\s*16\s*(?:#.*)?$/m)

    const dockerfile = readFileSync(new URL('../../Dockerfile', import.meta.url), 'utf8')
    const stageBody = (header) => {
      const start = dockerfile.indexOf(header)
      expect(start, header).toBeGreaterThan(-1)
      const nextFrom = dockerfile.indexOf('\nFROM ', start + header.length)
      return nextFrom === -1 ? dockerfile.slice(start) : dockerfile.slice(start, nextFrom)
    }

    // Exclude Rust integration tests and examples from every workspace crate in Docker builds.
    expect(dockerfile).not.toMatch(/^COPY\s+(?:--\S+\s+)*crates\/[^/\s]+\/?(?:\s|$)/m)
    expect(dockerfile).not.toMatch(/^COPY\s+(?:--\S+\s+)*crates\/[^/\s]+\/(?:tests|examples)\b/m)
    expect(dockerfile).toContain('COPY crates/installation/src ./crates/installation/src')
    expect(dockerfile).toContain('COPY crates/beacon/src ./crates/beacon/src')

    // runtime-base stays independent of compiled Rust and frontend build stages.
    const runtimeBaseStage = stageBody('FROM base AS runtime-base')
    expect(runtimeBaseStage).not.toContain('--from=backend')
    expect(runtimeBaseStage).not.toContain('--from=build')

    // runtime keeps the application binary, frontend assets and non-root user.
    const runtimeStage = stageBody('FROM runtime-base AS runtime')
    expect(runtimeStage).toContain('COPY --from=backend /usr/local/bin/cairn /usr/local/bin/cairn')
    expect(runtimeStage).toContain('COPY --from=build --chown=node:node /app/dist ./dist')
    expect(runtimeStage).toContain('COPY --from=build --chown=node:node /app/package.json ./package.json')
    expect(runtimeStage).toMatch(/^USER node$/m)

    // Guest Docker installation stays independent of frontend builds and runs before copying cairn.
    const guestStage = stageBody('FROM runtime-base AS guest')
    expect(guestStage).not.toContain('--from=build')
    const installDockerStep = guestStage.indexOf('RUN /opt/cairn-vm/install-docker')
    const guestCairnCopy = guestStage.indexOf('COPY --from=backend /usr/local/bin/cairn')
    expect(installDockerStep).toBeGreaterThan(-1)
    expect(guestCairnCopy).toBeGreaterThan(installDockerStep)
    expect(stageBody('FROM debian:bookworm-slim AS guest-disk')).toContain('--mount=from=guest,target=/rootfs,ro')

    // Native tool/browser archiving runs before guest-disk, backend and frontend copies in final.
    const finalStage = stageBody('FROM runtime-base AS final')
    const bundleToolsRun = finalStage.indexOf('RUN node /opt/cairn-node/bundle-native-tools.mjs')
    const bundleBrowserRun = finalStage.indexOf('node /opt/cairn-node/bundle-native-browser.mjs')
    const finalGuestDiskCopy = finalStage.indexOf('COPY --from=guest-disk /root.ext4.zst')
    const finalCairnCopy = finalStage.indexOf('COPY --from=backend /usr/local/bin/cairn')
    const finalDistCopy = finalStage.indexOf('COPY --from=build --chown=node:node /app/dist ./dist')
    const finalPkgCopy = finalStage.indexOf('COPY --from=build --chown=node:node /app/package.json ./package.json')
    expect(bundleToolsRun).toBeGreaterThan(-1)
    expect(bundleBrowserRun).toBeGreaterThan(bundleToolsRun)
    const beforeBundling = finalStage.slice(0, bundleToolsRun)
    expect(beforeBundling).not.toContain('--from=guest-disk')
    expect(beforeBundling).not.toContain('--from=backend')
    expect(beforeBundling).not.toContain('--from=build')
    expect(finalGuestDiskCopy).toBeGreaterThan(bundleBrowserRun)
    expect(finalCairnCopy).toBeGreaterThan(bundleBrowserRun)
    expect(finalDistCopy).toBeGreaterThan(bundleBrowserRun)
    expect(finalPkgCopy).toBeGreaterThan(bundleBrowserRun)
  })

  it('copies every embedded machine script into the images that compile it', () => {
    const dockerfile = readFileSync(new URL('../../Dockerfile', import.meta.url), 'utf8')
    const copies = dockerfile.split('\n').filter(line => line.startsWith('COPY deploy/nodes/') && line.endsWith(' ./deploy/nodes/'))
    const patterns = copies.map(line => line.split(' ').slice(1, -1))

    const crates = new URL('../../crates/', import.meta.url)
    const embedded = new Set(readdirSync(crates, { recursive: true })
      .filter(file => /^[^/]+\/src\/.*\.rs$/.test(file))
      .flatMap(file => [...readFileSync(new URL(file, crates), 'utf8').matchAll(/include_(?:str|bytes)!\(\s*"[^"]*(deploy\/nodes\/[^"]+)"/g)])
      .map(match => match[1]))

    expect(copies).toHaveLength(2)
    expect(embedded).toContain('deploy/nodes/native-install.ps1')
    for (const sources of patterns)
      expect([...embedded].filter(file => !sources.some(source => path.matchesGlob(file, source)))).toEqual([])
  })

  it('consolidates Rust integration test binaries and stubs every explicit test entrypoint in Dockerfile', () => {
    const installationToml = readFileSync(new URL('../../crates/installation/Cargo.toml', import.meta.url), 'utf8')
    const beaconToml = readFileSync(new URL('../../crates/beacon/Cargo.toml', import.meta.url), 'utf8')
    expect(installationToml).toMatch(/^\s*autotests\s*=\s*false\s*$/m)
    expect(beaconToml).toMatch(/^\s*autotests\s*=\s*false\s*$/m)
    expect([...installationToml.matchAll(/^\[\[test\]\]\s*\nname\s*=\s*"([^"]+)"/gm)].map(m => m[1])).toEqual([
      'integration',
      'cli_qualification',
      'worker',
      'project_measurement',
    ])
    expect([...beaconToml.matchAll(/^\[\[test\]\]\s*\nname\s*=\s*"([^"]+)"/gm)].map(m => m[1])).toEqual([
      'integration',
    ])

    const dockerfile = readFileSync(new URL('../../Dockerfile', import.meta.url), 'utf8')
    for (const stub of [
      'crates/installation/tests/integration.rs',
      'crates/installation/tests/cli_qualification.rs',
      'crates/installation/tests/worker.rs',
      'crates/installation/tests/project_measurement.rs',
      'crates/beacon/tests/integration.rs',
    ]) {
      expect(dockerfile.split(stub).length - 1, stub).toBe(2)
    }

    // With autotests = false, every top-level tests/*.rs file must be either an
    // explicit [[test]] entrypoint or declared as an un-aliased module inside one of them.
    for (const [crateDir, entrypoints] of [
      ['../../crates/installation/tests/', ['integration.rs', 'cli_qualification.rs', 'worker.rs', 'project_measurement.rs']],
      ['../../crates/beacon/tests/', ['integration.rs']],
    ]) {
      const directory = new URL(crateDir, import.meta.url)
      const files = readdirSync(directory).filter(file => file.endsWith('.rs')).sort()
      const registered = new Set(entrypoints)
      for (const entrypoint of entrypoints) {
        const lines = readFileSync(new URL(entrypoint, directory), 'utf8').split('\n')
        for (let i = 0; i < lines.length; i++) {
          const match = /^mod\s+([a-z0-9_]+);/.exec(lines[i])
          if (!match)
            continue
          const previous = lines[i - 1]?.trim() ?? ''
          if (previous.startsWith('#[path'))
            continue
          registered.add(`${match[1]}.rs`)
        }
      }

      const orphaned = files.filter(file => !registered.has(file))
      expect(orphaned, crateDir).toEqual([])
    }

    const guestProjectsScript = readFileSync(new URL('./guest_projects_test.py', import.meta.url), 'utf8')
    expect(guestProjectsScript).toContain('"cairn-installation"')
    expect(guestProjectsScript).toContain('"integration"')
    expect(guestProjectsScript).toContain('guest_projects::')
    expect(guestProjectsScript).toContain('guest_projects::policy_persistence_')
  })
})
