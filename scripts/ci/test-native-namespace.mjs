import { spawnSync } from 'node:child_process'
import process from 'node:process'
import { isolateTestCredentials } from '../dev/test-environment.mjs'

isolateTestCredentials()
const built = spawnSync('cargo', ['test', '--locked', '--workspace', '--lib', '--no-run', '--message-format=json'], {
  encoding: 'utf8',
  stdio: ['ignore', 'pipe', 'inherit'],
  maxBuffer: 64 * 1024 * 1024,
})
if (built.error)
  throw built.error
const records = built.stdout.split('\n').filter(Boolean).map(line => JSON.parse(line))
for (const record of records) {
  if (record.reason === 'compiler-message' && record.message?.rendered)
    process.stderr.write(record.message.rendered)
}

if (built.status !== 0)
  process.exit(built.status ?? 1)
const privileged = process.argv.includes('--sudo')
const selectedTests = [
  { target: 'cairn_installation', name: 'native::systemd::directory_consumers::tests::persistent_mount_namespace_keeps_directory_ownership_without_tasks' },
]

const binaries = {}
for (const target of new Set(selectedTests.map(test => test.target))) {
  const binary = records.find(record => record.reason === 'compiler-artifact' && record.target?.name === target && record.executable)?.executable
  if (!binary)
    throw new Error(`Cargo did not produce the isolated namespace test executable for ${target}`)
  const listed = spawnSync(binary, ['--list', '--ignored'], { encoding: 'utf8' })
  if (listed.error)
    throw listed.error
  const available = listed.stdout.split('\n')
  const expected = selectedTests.filter(test => test.target === target).map(test => test.name)
  if (listed.status !== 0 || expected.some(testName => !available.includes(`${testName}: test`)))
    throw new Error('Namespace qualification test is absent from the executable')
  binaries[target] = binary
}

const command = privileged ? 'sudo' : 'unshare'
const args = privileged ? ['-n', 'unshare', '--mount', '--propagation', 'private'] : ['--user', '--map-root-user', '--mount', '--propagation', 'private']
for (const { target, name } of selectedTests) {
  const tested = spawnSync(command, [...args, binaries[target], '--exact', name, '--ignored', '--nocapture'], { stdio: 'inherit' })
  if (tested.error)
    throw tested.error
  if (tested.status !== 0)
    process.exit(tested.status ?? 1)
}
