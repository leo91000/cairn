import { createHash } from 'node:crypto'
import {
  mkdtemp,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import {
  afterEach,
  describe,
  expect,
  it,
} from 'vitest'
import { recordBuild, verifyBuild } from '../android/android-build.mjs'
import { smokeProbe } from '../android/android-release-smoke.mjs'
import { androidVersion } from '../android/android-release.mjs'

const config = {
  repository: 'leo91000/cairn',
  commit: 'a'.repeat(40),
  tag: 'v0.31.0',
  runId: 123,
  beaconOrigin: 'https://cairn.example',
}
const directories = []

async function fixture(directory, context = config) {
  await writeFile(path.join(directory, 'app-release-unsigned.apk'), 'compiled APK bytes')
  await writeFile(path.join(directory, 'output-metadata.json'), JSON.stringify({
    applicationId: 'build.cairn.app',
    elements: [{ ...androidVersion(context.tag), outputFile: 'app-release-unsigned.apk' }],
  }))
  await writeFile(path.join(directory, 'release-smoke.json'), JSON.stringify({
    probe: smokeProbe,
    sha256: createHash('sha256').update('compiled APK bytes').digest('hex'),
    api: '36',
    abi: 'x86_64',
  }))
  return recordBuild(directory, context)
}

async function temporaryBuild() {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'android-ci-test-'))
  directories.push(directory)
  await fixture(directory)
  return directory
}

afterEach(async () => {
  await Promise.all(directories.splice(0).map(directory => rm(directory, { recursive: true, force: true })))
})

describe('validated Android build', () => {
  it('requires smoke evidence for the exact unsigned APK and rejects legacy or missing validation', async () => {
    const directory = await temporaryBuild()
    const evidencePath = path.join(directory, 'validation.json')
    const evidence = JSON.parse(await readFile(evidencePath, 'utf8'))
    for (const releaseSmoke of [undefined, { ...evidence.releaseSmoke, sha256: 'b'.repeat(64) }, { ...evidence.releaseSmoke, probe: 'dex-only' }]) {
      await writeFile(evidencePath, JSON.stringify({ ...evidence, releaseSmoke }))
      await expect(verifyBuild(directory, config)).rejects.toThrow('smoke evidence')
    }

    await writeFile(path.join(directory, 'release-smoke.json'), JSON.stringify({ ...evidence.releaseSmoke, sha256: 'b'.repeat(64) }))
    await expect(recordBuild(directory, config)).rejects.toThrow('smoke evidence')
    await rm(path.join(directory, 'release-smoke.json'))
    await expect(recordBuild(directory, config)).rejects.toThrow()
  })

  it('binds the compiled APK to its repository, commit, run and release version', async () => {
    const directory = await temporaryBuild()
    expect(await verifyBuild(directory, config)).toMatchObject({ commit: config.commit, runId: 123, versionName: '0.31.0' })
    for (const change of [{ repository: 'other/repo' }, { commit: 'b'.repeat(40) }, { runId: 124 }, { tag: 'v0.32.0' }])
      await expect(verifyBuild(directory, { ...config, ...change })).rejects.toThrow()
  })

  it('refuses an APK compiled for another Beacon or without a production HTTPS origin', async () => {
    const directory = await temporaryBuild()
    for (const beaconOrigin of ['https://other.example', '', 'http://localhost:4310'])
      await expect(verifyBuild(directory, { ...config, beaconOrigin })).rejects.toThrow()
  })

  it('refuses APKs with different public Firebase configuration', async () => {
    const directory = await temporaryBuild()
    const firebaseConfiguration = {
      APP_ID: '1:123:android:abc',
      PROJECT_ID: 'cairn-project',
      API_KEY: 'public-key',
      SENDER_ID: '123',
    }
    await fixture(directory, { ...config, firebaseConfiguration })
    await expect(verifyBuild(directory, { ...config, firebaseConfiguration })).resolves.toMatchObject({ commit: config.commit })
    await expect(verifyBuild(directory, config)).rejects.toThrow('evidence')
    for (const key of Object.keys(firebaseConfiguration)) {
      await expect(verifyBuild(directory, { ...config, firebaseConfiguration: { ...firebaseConfiguration, [key]: 'different' } })).rejects.toThrow('evidence')
    }
  })

  it('refuses altered APK bytes, metadata or evidence before signing', async () => {
    const directory = await temporaryBuild()
    await writeFile(path.join(directory, 'app-release-unsigned.apk'), 'modified APK bytes')
    await expect(verifyBuild(directory, config)).rejects.toThrow('evidence')
    await fixture(directory)
    const metadataPath = path.join(directory, 'output-metadata.json')
    const metadata = JSON.parse(await readFile(metadataPath, 'utf8'))
    await writeFile(metadataPath, JSON.stringify({ ...metadata, applicationId: 'another.app' }))
    await expect(verifyBuild(directory, config)).rejects.toThrow()
    for (const change of [{ schema: 1 }, { size: 0 }, { sha256: 'b'.repeat(64) }, { versionCode: 1 }]) {
      const evidence = await fixture(directory)
      await writeFile(path.join(directory, 'validation.json'), JSON.stringify({ ...evidence, ...change }))
      await expect(verifyBuild(directory, config)).rejects.toThrow('evidence')
    }
  })
})
