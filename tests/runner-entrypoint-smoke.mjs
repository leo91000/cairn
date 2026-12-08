// Prove that a retained guest's obsolete runner cannot shadow the controller's
// current chat adapter. Switch providers on the same writable guest disk.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import {
  chmod,
  copyFile,
  mkdir,
  readFile,
  writeFile,
} from 'node:fs/promises'
import { createServer } from 'node:net'
import path from 'node:path'
import process from 'node:process'
import { attemptOutput, finishProviderTurn } from './runner-probe.mjs'
import { inspectLocalDisk } from './runner-storage-smoke.mjs'

export async function entrypointSmoke({
  root,
  api,
  storage,
  docker,
  name,
  image,
  networkName,
  until,
}) {
  const runId = randomUUID()
  const runRoot = `/data/runs/${runId}`
  const workspace = `${runRoot}/workspace`
  const source = path.join(root, 'data/runs', runId)
  const endpoint = 'http://93.184.216.4:8080'
  const codexConfig = {
    chatgpt_base_url: endpoint,
    model_provider: 'fixture',
    model_providers: {
      fixture: {
        name: 'Fixture',
        base_url: endpoint,
        wire_api: 'responses',
        requires_openai_auth: false,
      },
    },
    mcp_servers: {},
  }
  const peer = `cairn-entrypoint-peer-${runId}`
  for (const directory of ['workspace', 'home/.codex', 'home/.claude', 'chat-input', 'output'])
    await mkdir(path.join(source, directory), { recursive: true })
  await writeFile(path.join(source, 'chat-input/messages.json'), '[]')
  await copyFile(new URL('./fixtures/codex-response-server.cjs', import.meta.url), path.join(root, 'entrypoint-peer.cjs'))
  const home = path.join(source, 'home/.codex')
  const claudeHome = path.join(source, 'home/.claude')
  const claudeCredentials = path.join(claudeHome, '.credentials.json')
  await writeFile(path.join(home, 'config.toml'), `cli_auth_credentials_store = "file"\nchatgpt_base_url = "${endpoint}"\nmodel_provider = "fixture"\n[model_providers.fixture]\nname = "Fixture"\nbase_url = "${endpoint}"\nwire_api = "responses"\nrequires_openai_auth = false\n`)
  await writeFile(path.join(home, 'cairn-managed-auth'), '1')
  await writeFile(claudeCredentials, JSON.stringify({ fixture: 'provisioned' }))
  for (const fixture of ['vm-claude-auth.mjs', 'guest-child-supervision.mjs'])
    await copyFile(new URL(`./fixtures/${fixture}`, import.meta.url), path.join(source, 'workspace', fixture))
  const activityBinary = process.env.CAIRN_SMOKE_VM_ACTIVITY_BINARY
  if (activityBinary) {
    const target = path.join(source, 'workspace/activity-cairn')
    await copyFile(activityBinary, target)
    await chmod(target, 0o755)
  }

  let codexRequests = 0
  let claudeRequests = 0
  const broker = createServer(client => client.once('data', () => {
    codexRequests++
    const claims = Buffer.from(JSON.stringify({ 'sub': 'synthetic-entrypoint', 'exp': Math.floor(Date.now() / 1000) + 3600, 'https://api.openai.com/auth': { chatgpt_account_id: 'synthetic-entrypoint', chatgpt_plan_type: 'plus' } })).toString('base64url')
    client.end(`${JSON.stringify({ accessToken: `eyJhbGciOiJub25lIn0.${claims}.synthetic`, chatgptAccountId: 'synthetic-entrypoint', chatgptPlanType: 'plus' })}\n`)
  }))
  const claudeBroker = createServer(client => client.once('data', () => {
    claudeRequests++
    client.end(`${JSON.stringify({ claudeAiOauth: { accessToken: 'fixture-claude-access', refreshToken: 'fixture-claude-refresh', expiresAt: Date.now() + 3600000 } })}\n`)
  }))
  const stale = `#!/bin/sh\nif [ "$1" = guest ]; then exec /usr/local/bin/cairn-retained "$@"; fi\necho OBSOLETE_RUNNER\nexit 97\n`
  const prepare = `
    const fs=require('node:fs'),cp=require('node:child_process');
    cp.execFileSync('sudo',['/usr/local/bin/node','-e',
      'require("node:fs").renameSync("/usr/local/bin/cairn","/usr/local/bin/cairn-retained");'+
      'require("node:fs").writeFileSync("/usr/local/bin/cairn",'+${JSON.stringify(JSON.stringify(stale))}+',{mode:0o755});']);
    cp.execFileSync('sudo',['install','-m','0755',${JSON.stringify(`${workspace}/vm-claude-auth.mjs`)},'/usr/local/bin/claude']);
    fs.writeFileSync(${JSON.stringify(`${workspace}/sentinel`)},'preserved');
  `
  const verify = `
    const assert=require('node:assert/strict'),fs=require('node:fs'),cp=require('node:child_process');
    assert.equal(fs.readFileSync(${JSON.stringify(`${workspace}/sentinel`)},'utf8'),'preserved');
    assert.equal(fs.existsSync('/home/node/.claude/.credentials.json'),false,'The guest clears the access snapshot after the turn');
    const docker='/usr/local/bin/docker';
    const wrapper=fs.statSync(docker);
    assert.equal(wrapper.gid,1000,'The persistent dispatcher keeps the retained group');
    assert.equal(wrapper.mode&0o777,0o750,'The persistent dispatcher keeps the retained mode');
    assert.ok(fs.readFileSync('/proc/self/mountinfo','utf8').split('\\n').every(line=>line.split(' ')[4]!==docker),'The restored installer writes the dispatcher to the overlay');
    cp.execFileSync('sudo',['-n','cmp','/oldroot/mnt/docker-dispatch',docker]);
  `
  try {
    await Promise.all([
      new Promise(resolve => broker.listen(path.join(home, 'cairn-auth.sock'), resolve)),
      new Promise(resolve => claudeBroker.listen(path.join(claudeHome, 'cairn-auth.sock'), resolve)),
    ])
    docker('run', '-d', '--name', peer, '--network', networkName, '--ip', '93.184.216.4', '-v', `${root}/entrypoint-peer.cjs:/peer.cjs:ro`, '--entrypoint', 'node', image, '/peer.cjs')
    await until(() => {
      try {
        return docker('exec', peer, 'node', '-e', 'fetch(\'http://127.0.0.1:8080/records\').then(r=>{if(!r.ok)process.exit(1)})') !== undefined
      }
      catch { return false }
    }, 10000)
    let sessionId
    for (const mode of ['prepare', 'codex', 'claude', 'claude-fallback', 'verify', 'codex-return']) {
      const id = randomUUID()
      const claude = mode === 'claude' || mode === 'claude-fallback'
      const managed = claude || mode === 'codex' || mode === 'codex-return'
      const expected = {
        'claude': 'MANAGED_CLAUDE_OK',
        'claude-fallback': 'MANAGED_CLAUDE_FALLBACK_OK',
      }[mode] ?? 'RETENTION_NATIVE_OK'
      const turnId = randomUUID()
      const outputPath = `${runRoot}/output/result.md`
      const plan = {
        id,
        runId,
        backend: 'firecracker',
        storage: { ...storage, owner: runId },
        expires: Date.now() + (claude ? 300000 : 180000),
        sandbox: 'yolo',
        cwd: workspace,
        resources: { cpu: 2, memoryMiB: 2048, diskMiB: 1024 },
        imports: [
          { source: workspace, target: workspace },
          { source: `${runRoot}/home`, target: '/home/node' },
          { source: `${runRoot}/output`, target: `${runRoot}/output` },
          { source: `${runRoot}/chat-input`, target: '/run/cairn-chat' },
        ],
        ...(managed
          ? {
              turnId,
              chat: {
                provider: claude ? 'claude' : 'codex',
                runId,
                attemptId: id,
                execution: { messageId: turnId, text: `Reply ${expected}.`, recovery: false },
                instructions: 'Reply with the requested marker.',
                inputDirectory: '/run/cairn-chat',
                output: outputPath,
                cwd: workspace,
                model: claude ? 'sonnet' : 'gpt-5.4',
                reasoning: 'low',
                sandbox: 'yolo',
                writableRoots: [workspace],
                ...(claude ? { claudeManagedAuth: true } : { sessionId, codexConfig }),
              },
            }
          : { command: ['/usr/local/bin/node', '-e', mode === 'prepare' ? prepare : verify] }),
      }
      await writeFile(path.join(root, 'data/runner-plans', `${id}.json`), JSON.stringify(plan))
      const before = claude ? claudeRequests : codexRequests
      await api(`/runs/${id}`, 'POST')
      const readOutput = async () => {
        const logs = await (await api(`/runs/${id}/logs`)).text()
        return attemptOutput(logs.split('\n').filter(Boolean).map(line => JSON.parse(line)))
      }

      let output
      if (managed) {
        try {
          await finishProviderTurn(api, until, plan)
        }
        catch (error) {
          await api(`/runs/${id}`, 'DELETE')
          throw new Error(`${mode} provider output:\n${await readOutput()}`, { cause: error })
        }

        output = await readOutput()
      }
      else {
        const result = await (await api(`/runs/${id}/wait`, 'POST')).json()
        output = await readOutput()
        assert.equal(result.StatusCode, 0, output)
      }

      if (managed) {
        assert.ok(output.includes(expected), output)
        assert.equal(docker('exec', name, 'cat', outputPath), expected)
        assert.ok(!output.includes('OBSOLETE_RUNNER'), 'The controller stages the current entrypoint')
        assert.ok((claude ? claudeRequests : codexRequests) > before, `${mode} uses its own account broker`)
      }

      if (claude) {
        assert.deepEqual(JSON.parse(await readFile(claudeCredentials, 'utf8')), { fixture: 'provisioned' })
        assert.ok(!output.includes('fixture-claude-access'), 'The access snapshot stays out of logs')
        assert.ok(!output.includes('fixture-claude-refresh'), 'The refresh token stays out of logs')
      }

      if (mode === 'codex' || mode === 'codex-return') {
        const thread = output.match(/"thread_id":"([\da-f-]{36})"/)?.[1]
        assert.ok(thread, output)
        if (mode === 'codex-return')
          assert.equal(thread, sessionId, 'Codex resumes its saved thread after the provider switch')
        sessionId = thread
      }

      await api(`/runs/${id}`, 'DELETE')
    }

    // Explicit deletion safely reaps a retained VM while its disk stays local.
    await inspectLocalDisk(api, runId)
    await api(`/disks/${runId}/delete`, 'POST', { permanentlyDeleted: true })

    process.stdout.write(`${JSON.stringify({ mode: 'retained-current-chat-entrypoint', status: 'passed' })}\n`)
  }
  finally {
    try {
      docker('rm', '-f', peer)
    }
    catch {}

    await Promise.all([broker, claudeBroker].map(server => new Promise(resolve => server.close(resolve))))
  }
}
