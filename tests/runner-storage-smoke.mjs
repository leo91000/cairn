// Real controller/guest direct image durability, pressure and cold reopen path.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import process from 'node:process'
import { setTimeout } from 'node:timers/promises'
import { storageProbeCommand } from './storage-probe-command.mjs'

export async function prepareLocalStorage({ api }) {
  const policy = { reserveMiB: 64, reservePercent: 1 }
  let generation = 0

  async function applyPolicy(policy) {
    await api('/storage-policy', 'POST', { generation: generation++, policy })
  }

  await applyPolicy(policy)
  return { policy, storage: { policy }, applyPolicy }
}

export async function inspectLocalDisk(api, runId) {
  const status = await (await api(`/disks/${runId}/storage-status`, 'POST', {})).json()
  assert.equal(status.mode, 'vm-image')
  assert.ok(status.localBytes > 0, 'The environment retains its local backing')
  assert.equal(status.grantId, undefined, 'Local disks expose no remote read grant')
  assert.equal(status.availability, 'available')
  return status
}

export async function storageSmoke({
  root,
  docker,
  name,
  api,
  until,
  reconnect,
  storageFixture,
}) {
  const runId = randomUUID()
  const workspace = `/data/runs/${runId}/workspace`
  await mkdir(path.join(root, 'data/runs', runId, 'workspace'), { recursive: true })
  const { policy, storage, applyPolicy } = storageFixture || await prepareLocalStorage({ api, root })
  const inbox = path.join(root, 'data/runs', runId, 'chat-input')
  await mkdir(inbox)
  const status = () => inspectLocalDisk(api, runId)

  async function start(first, { benchmark = false, soak = false } = {}) {
    const id = randomUUID()
    await writeFile(path.join(inbox, 'messages.json'), '[]')
    const plan = {
      id,
      runId,
      expires: null,
      sandbox: 'yolo',
      cwd: workspace,
      command: ['/usr/local/bin/node', '-e', storageProbeCommand({
        workspace,
        first,
        benchmark,
        soak,
      })],
      resources: { cpu: 1, memoryMiB: 512, diskMiB: 512 },
      storage: { ...storage, owner: runId },
      imports: [{ source: workspace, target: workspace }, { source: `/data/runs/${runId}/chat-input`, target: '/run/cairn-chat', readOnly: true }],
    }
    await writeFile(path.join(root, 'data/runner-plans', `${id}.json`), JSON.stringify(plan))
    await api(`/runs/${id}`, 'POST')
    return id
  }

  async function logs(id) {
    try {
      return (await readFile(path.join(root, 'state', `${id}.log`), 'utf8')).split('\n').filter(Boolean).map(line => Buffer.from(JSON.parse(line).data || '', 'base64').toString()).join('')
    }
    catch { return '' }
  }

  async function ready(id) {
    try {
      await until(async () => (await logs(id)).includes('storage.ready'))
    }
    catch (error) {
      console.error({
        runId,
        attempt: id,
        storage: await status(),
        guest: await logs(id),
      })
      throw error
    }
  }

  async function stop(id) {
    await api(`/runs/${id}`, 'DELETE')
    await until(async () => (await (await api('/health')).json()).activeRuns === 0)
  }

  async function finish(id) {
    await writeFile(path.join(inbox, 'messages.json'), '[{"text":"finish"}]')
    const exit = await (await api(`/runs/${id}/wait`, 'POST')).json()
    assert.equal(exit.StatusCode, 0, await logs(id))
    await until(async () => (await (await api('/health')).json()).activeRuns === 0)
    let sample
    try {
      await until(async () => {
        sample = await status()
        return sample.mode === 'vm-image' && sample.availability === 'available' && !sample.paused
      })
    }
    catch (error) {
      console.error({
        runId,
        attempt: id,
        storage: sample,
        guest: await logs(id),
      })
      throw error
    }
  }

  const first = await start(true)
  await ready(first)
  await status()
  docker('exec', name, 'test', '-f', `/runner-state/disks/${runId}/data.ext4`)
  docker('exec', name, 'test', '!', '-e', `/runner-state/disks/${runId}/lazy`)
  await finish(first)

  const exhausted = await start(false)
  await ready(exhausted)
  await writeFile(path.join(inbox, 'messages.json'), '[{"text":"exhaust"}]')
  const full = await until(async () => {
    const match = (await logs(exhausted)).match(/storage.enospc (\{[^\n]+\})/)
    return match && JSON.parse(match[1])
  })
  assert.equal(full.code, 'ENOSPC')
  const peakBytes = (await status()).localBytes
  assert.ok(peakBytes > 256 * 1048576, 'Pressure must reach actual allocated image blocks')
  await writeFile(path.join(inbox, 'messages.json'), '[{"text":"reclaim"}]')
  await until(async () => (await logs(exhausted)).includes('storage.reclaimed'))
  await finish(exhausted)
  docker('restart', name)
  await reconnect()
  const trimmed = await start(false)
  await ready(trimmed)
  // The new guest's immutable control helper trims its data filesystem after
  // boot. This exercises the actual virtio discard -> host hole-punch path.
  await until(async () => (await status()).localBytes < peakBytes - 128 * 1048576)
  process.stdout.write(`${JSON.stringify({
    kind: 'vm-image-enospc-and-discard',
    ...full,
    peakAllocatedBytes: peakBytes,
    reclaimedAllocatedBytes: (await status()).localBytes,
  })}\n`)
  await finish(trimmed)

  const soakSeconds = Number(process.env.CAIRN_STORAGE_SOAK_SECONDS || 0)
  if (soakSeconds > 0) {
    assert.ok(Number.isFinite(soakSeconds) && soakSeconds >= 60 && soakSeconds <= 3600)
    const attempt = await start(false, { soak: true })
    await ready(attempt)
    const vmIdentity = () => JSON.parse(docker('exec', name, 'cat', `/runner-state/${attempt}.vm.json`)).vmId
    const initialVm = vmIdentity()
    const started = performance.now()
    const resources = []
    while (performance.now() - started < soakSeconds * 1000) {
      await setTimeout(5000)
      const sample = await status()
      assert.equal(vmIdentity(), initialVm, 'Local maintenance must not replace the VM')
      assert.equal(sample.waitingFor, null)
      resources.push({ localBytes: sample.localBytes, size: sample.size })
    }

    const metrics = [...(await logs(attempt)).matchAll(/storage.soak (\{[^\n]+\})/g)].map(match => JSON.parse(match[1]))
    assert.ok(metrics.length > soakSeconds / 2)
    for (let index = 1; index < metrics.length; index++)
      assert.ok(metrics[index].writes > metrics[index - 1].writes, 'Durable guest writes stalled')
    assert.ok(metrics.at(-1).writes >= soakSeconds * 20)
    assert.ok(Math.max(...metrics.map(sample => sample.maximumMs)) < 1000)
    assert.ok(resources.every(sample => sample.localBytes > 0 && sample.size === 512 * 1048576))
    assert.ok(Math.max(...resources.map(sample => sample.localBytes)) - Math.min(...resources.map(sample => sample.localBytes)) < 8 * 1048576, 'Overwrites must not accumulate journal history')
    const evidence = {
      kind: 'storage-vm-soak',
      seconds: (performance.now() - started) / 1000,
      attempt,
      vmId: initialVm,
      metrics,
      resources,
      unintendedRestarts: 0,
      source: 'Real Firecracker/direct raw image; no remote disk source or WAN',
    }
    if (process.env.CAIRN_STORAGE_SOAK_EVIDENCE)
      await writeFile(process.env.CAIRN_STORAGE_SOAK_EVIDENCE, JSON.stringify(evidence, null, 2))
    process.stdout.write(`${JSON.stringify(evidence)}\n`)
    await finish(attempt)
  }

  // Reopening the same local disk verifies the first guest's synced bytes.
  const resumed = await start(false)
  await ready(resumed)
  await applyPolicy({ ...policy, reserveMiB: 16777216 })
  await until(async () => (await status()).waitingFor === 'disk-space')
  await setTimeout(2000)
  const ticks = (await logs(resumed)).split('storage.tick').length
  await setTimeout(2000)
  assert.equal((await logs(resumed)).split('storage.tick').length, ticks)
  await applyPolicy(policy)
  await until(async () => (await logs(resumed)).split('storage.tick').length > ticks)
  // A blocked local disk also remains cancellable while CPUs are paused.
  await applyPolicy({ ...policy, reserveMiB: 16777216 })
  await until(async () => (await status()).waitingFor === 'disk-space')
  const cancelledAt = Date.now()
  await stop(resumed)
  assert.ok(Date.now() - cancelledAt < 30000, 'Local pressure remains cancellable')
  await applyPolicy(policy)
  const recovered = await start(false)
  await ready(recovered)
  await finish(recovered)

  // A committed image marker must never permit a missing retained image to
  // become a fresh disk. Withhold only this stopped environment's own file.
  const withheld = JSON.parse(docker('exec', name, '/usr/local/bin/node', '-e', `
    const fs=require('node:fs');
    let directory='/runner-state/disks/${runId}';
    if(fs.existsSync(directory+'/environment'))
      directory='/runner-state/environments/'+fs.readFileSync(directory+'/environment','utf8').trim();
    const record=JSON.parse(fs.readFileSync(directory+'/image.json','utf8'));
    if(record.format!=='local-ext4-v1')throw Error('Missing committed image');
    const file=directory+'/data.ext4',backup=file+'.integrity-test';
    fs.renameSync(file,backup);console.log(JSON.stringify({file,backup}));
  `))
  let integrityRefused = false
  try {
    docker('restart', name)
    await reconnect()
    const broken = await start(false)
    const exit = await (await api(`/runs/${broken}/wait`, 'POST')).json()
    assert.notEqual(exit.StatusCode, 0, 'A missing retained image must refuse guest startup')
    assert.ok(!(await logs(broken)).includes('storage.ready'))
    docker('exec', name, '/usr/local/bin/node', '-e', `
      const fs = require('node:fs');
      require('node:assert/strict').throws(
        () => fs.lstatSync(process.argv[1]),
        { code: 'ENOENT' },
        'The controller must not recreate a missing retained image'
      );
    `, withheld.file)
    integrityRefused = true
  }
  finally {
    docker('exec', name, '/usr/local/bin/node', '-e', `require('node:fs').renameSync(${JSON.stringify(withheld.backup)},${JSON.stringify(withheld.file)})`)
    docker('restart', name)
    await reconnect()
  }

  // The controller and guest caches restart; the host page cache is not flushed.
  // Every sample reads the same locally retained 32 MiB file and verifies its hash.
  for (let sample = 0; sample < 3; sample++) {
    docker('restart', name)
    await reconnect()
    const at = performance.now()
    const id = await start(false, { benchmark: true })
    await ready(id)
    const bootMs = performance.now() - at
    await writeFile(path.join(inbox, 'messages.json'), '[{"text":"measure"}]')
    const metrics = await until(async () => {
      const match = (await logs(id)).match(/storage.metrics (\{[^\n]+\})/)
      return match && JSON.parse(match[1])
    })
    assert.ok(Number.isFinite(metrics.mibPerSecond) && metrics.mibPerSecond > 0)
    await status()
    process.stdout.write(`${JSON.stringify({
      benchmark: 'local-conversation-disk',
      sample,
      bootMs,
      remoteEncodedBytes: 0,
      ...metrics,
      source: 'Same-node controller/VM restart, direct raw image, warm host page cache; no WAN',
    })}\n`)
    await finish(id)
  }

  await api(`/disks/${runId}/delete`, 'POST', { permanentlyDeleted: true })
  const cycles = []
  for (let cycle = 0; cycle < 5; cycle++) {
    const created = await start(true)
    await ready(created)
    await finish(created)
    const resumed = await start(false)
    await ready(resumed)
    if (cycle % 2 === 0) {
      // Kill only this Docker-owned controller namespace. Its VMMs die with
      // that namespace; restart must reconcile the retained image and promises.
      docker('kill', '--signal', 'KILL', name)
      docker('start', name)
      await reconnect()
      const recovered = await start(false)
      await ready(recovered)
      await finish(recovered)
    }
    else {
      await stop(resumed)
    }

    const before = JSON.parse(docker('exec', name, 'node', '-e', `
      const fs=require('node:fs');
      let directory='/runner-state/disks/${runId}';
      if(fs.existsSync(directory+'/environment'))
        directory='/runner-state/environments/'+fs.readFileSync(directory+'/environment','utf8').trim();
      const record=JSON.parse(fs.readFileSync(directory+'/image.json','utf8'));
      if(record.format!=='local-ext4-v1')throw Error('Expected retained image');
      const vms=new Set();
      for(const file of fs.readdirSync('/runner-state').filter(file=>file.endsWith('.run'))){
        if(fs.readFileSync('/runner-state/'+file,'utf8')!==${JSON.stringify(runId)})continue;
        const record='/runner-state/'+file.slice(0,-4)+'.vm.json';
        if(fs.existsSync(record))vms.add(JSON.parse(fs.readFileSync(record,'utf8')).vmId);
      }
      console.log(JSON.stringify({directory,vms:[...vms],bytes:fs.statSync(directory+'/data.ext4').blocks*512}));
    `))
    assert.ok(before.vms.length > 0, 'Lifecycle resource inspection needs positive VMM ownership records')
    const retirementId = randomUUID()
    const retired = await (await api(`/disks/${runId}/delete`, 'POST', { retirementId })).json()
    assert.equal(retired.deleted, true)
    assert.equal(retired.retirementId, retirementId)
    const physical = JSON.parse(docker('exec', name, 'node', '-e', `
      const fs=require('node:fs'),directory=${JSON.stringify(before.directory)};
      const image=fs.existsSync(directory+'/data.ext4'),journal=fs.existsSync(directory+'/lazy');
      const promises=fs.existsSync(directory+'/image-reservation.json');
      const ids=${JSON.stringify(before.vms)};
      const jails=ids.filter(id=>fs.existsSync('/runner-state/jails/firecracker/'+id+'/root')).length;
      let processes=0;
      for(const pid of fs.readdirSync('/proc').filter(value=>/^\\d+$/.test(value))){
        try{if(fs.readFileSync('/proc/'+pid+'/comm','utf8').trim()==='firecracker'
          &&ids.some(id=>fs.readFileSync('/proc/'+pid+'/cmdline','utf8').includes(id)))processes++;}
        catch(error){if(error.code!=='ENOENT'&&error.code!=='ESRCH')throw error;}
      }
      console.log(JSON.stringify({image,journal,promises,jails,processes}));
    `))
    assert.deepEqual(physical, {
      image: false,
      journal: false,
      promises: false,
      jails: 0,
      processes: 0,
    })
    assert.equal((await (await api('/health')).json()).activeRuns, 0)
    const repeated = await (await api(`/disks/${runId}/delete`, 'POST', { retirementId })).json()
    assert.equal(repeated.retirementId, retirementId)
    cycles.push({
      cycle,
      allocatedBeforeDeletion: before.bytes,
      ...physical,
      controllerCrash: cycle % 2 === 0,
    })
  }

  process.stdout.write(`${JSON.stringify({
    kind: 'vm-storage-lifecycle-cycles',
    cycles,
    retained: 'Manager-owned history/artifacts, immutable retirement receipts, lock namespaces and shared runtime/prepared-image caches.',
  })}\n`)

  process.stdout.write(`${JSON.stringify({
    mode: 'local-image-controller',
    pressureResume: true,
    pressureCancellation: true,
    integrityRefused,
    sameNodeDurability: true,
    status: 'passed',
  })}\n`)
}
