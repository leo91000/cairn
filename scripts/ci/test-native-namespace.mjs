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

const target = 'cairn_installation'
const name = 'native::systemd::directory_consumers::tests::persistent_mount_namespace_keeps_directory_ownership_without_tasks'
const binary = records.find(record => record.reason === 'compiler-artifact' && record.target?.name === target && record.executable)?.executable
if (!binary)
  throw new Error(`Cargo did not produce the isolated namespace test executable for ${target}`)

const listed = spawnSync(binary, ['--list', '--ignored'], { encoding: 'utf8' })
if (listed.error)
  throw listed.error
if (listed.status !== 0 || !listed.stdout.split('\n').includes(`${name}: test`))
  throw new Error('Namespace qualification test is absent from the executable')

const privileged = process.argv.includes('--sudo')
const command = privileged ? 'sudo' : 'unshare'
const args = privileged ? ['-n', 'unshare', '--mount', '--propagation', 'private'] : ['--user', '--map-root-user', '--mount', '--propagation', 'private']
const tested = spawnSync(command, [...args, binary, '--exact', name, '--ignored', '--nocapture'], { stdio: 'inherit' })
if (tested.error)
  throw tested.error
if (tested.status !== 0)
  process.exit(tested.status ?? 1)
