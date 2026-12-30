import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { spawn, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { it, onTestFinished } from 'vitest'
import { current as identity, isLive } from './fixtures/process-identity.mjs'

const durable = fileURLToPath(new URL('../ci/ci-backend-durable.mjs', import.meta.url))
const foreground = fileURLToPath(new URL('../ci/ci-backend-trace.mjs', import.meta.url))
const admission = fileURLToPath(new URL('./fixtures/admitted-uploader.mjs', import.meta.url))
const sha = bytes => createHash('sha256').update(bytes).digest('hex')
const fixtureSetupMs = 5000
const autonomousExitMs = 2500
const numericControlMs = 3500
const uploaderAdmissionMs = 2500

function actionScratch() {
  const prefix = 'cairn-action-exit-'
  try {
    // Keep the fixture's own files out of unrelated disk writeback. FIFOs,
    // file-size limits and the blocked-worker case still use real filesystem I/O.
    return mkdtempSync(path.join('/dev/shm', prefix))
  }
  catch (error) {
    if (!['ENOENT', 'EACCES', 'EPERM', 'EROFS', 'ENOSPC'].includes(error.code))
      throw error
    return mkdtempSync(path.join(os.tmpdir(), prefix))
  }
}

function liveUploader(helper) {
  return isLive({ pid: helper.pid, startTicks: helper.start })
}

async function cleanupUploaders(root, bodyFailure) {
  // A fixture can fail before the publisher accepts a warmed child. Retain
  // its registered PID/start identity and settle only this action's helpers
  // even when the foreground process is killed at the outer assertion bound.
  const helpers = readdirSync(path.join(root, 'publication')).filter(name => name.endsWith('.pid')).map(name => JSON.parse(readFileSync(path.join(root, 'publication', name), 'utf8')))
  const survivors = helpers.filter(liveUploader)
  for (const helper of survivors) {
    if (liveUploader(helper)) {
      try {
        process.kill(helper.pid, 'SIGKILL')
      }
      catch (error) {
        if (error.code !== 'ESRCH')
          throw error
      }
    }
  }

  if (survivors.length) {
    await delay(50)
    try {
      assert.ok(survivors.every(helper => !liveUploader(helper)), 'registered uploader survived fixture cleanup')
    }
    catch (error) {
      if (bodyFailure)
        throw new AggregateError([bodyFailure, error], 'Foreground assertion and uploader cleanup failed')
      throw error
    }
  }
}

async function action(t, {
  volume = 65536,
  stream = 'stdout',
  code = 7,
  mode = 'unread',
  sdk = 'success',
  timeout = false,
  checkpointDuringCleanup = false,
  traceError = false,
  missingTrace = false,
  lifecycleError = false,
  incomplete = false,
  blockedTraceClose = false,
  publicationDelayMs = 0,
  numericRetirementControl = false,
  receiptMode = 'complete',
  uploaderStartupDelayMs = 0,
  uploaderWorkDelayMs = 0,
  uploadMs,
  sampleWorkMs = 0,
  helperExitDelayMs = 0,
  fixtureStartupDelayMs = 0,
  cancel,
} = {}) {
  // Keep the final cancellation independent of incidental rolling uploads.
  // The periodic cancellation and expiry cases exercise those explicitly.
  const cancelFinal = cancel === 'finished'
  const firstCheckpointMs = sampleWorkMs || cancelFinal ? 30000 : 30
  const root = actionScratch()
  onTestFinished(() => rmSync(root, { recursive: true, force: true }))
  for (const name of ['proof', 'publication', 'remote', 'staging'])
    mkdirSync(path.join(root, name))
  if (blockedTraceClose) {
    const result = spawnSync('python3', ['-c', 'import os,sys\nfor i in range(4): os.mkfifo(sys.argv[1]+"/fifo"+str(i))', root])
    assert.equal(result.status, 0)
  }

  const log = path.join(root, missingTrace ? 'absent/backend-tests.log' : 'backend-tests.log')
  if (lifecycleError)
    writeFileSync(path.join(root, 'proof/action-lifecycle.json.tmp'), 'retain-existing-marker')
  const uploader = path.join(root, 'uploader.mjs')
  writeFileSync(uploader, `
    import fs from 'node:fs';
    // In the sampling control only delay startup before the first sample.
    if(${uploaderStartupDelayMs}&&!fs.existsSync(${JSON.stringify(path.join(root, 'sample-started'))}))
      await new Promise(resolve=>setTimeout(resolve,${uploaderStartupDelayMs}));
    fs.writeSync(3,'ready\\n');fs.closeSync(3);
    const admitted=await new Promise(resolve=>{let text='';process.stdin.on('data',bytes=>text+=bytes);process.stdin.on('end',()=>resolve(JSON.parse(text)))});
    Object.assign(process.env,admitted);
    if(${uploaderWorkDelayMs})await new Promise(resolve=>setTimeout(resolve,${uploaderWorkDelayMs}));
    const p=JSON.parse(fs.readFileSync(process.env.INPUT_PATH));
    const owned={pid:process.pid,start:fs.readFileSync('/proc/self/stat','utf8').split(') ')[1].split(' ')[19]};
    fs.writeFileSync(${JSON.stringify(path.join(root, 'publication'))}+'/'+process.env.INPUT_NAME+'.pid',JSON.stringify(owned));
    if(${JSON.stringify(sdk)}==='fail'){console.error(process.env.ACTIONS_RUNTIME_TOKEN);process.exit(9)}
    const receipt=${JSON.stringify(path.join(root, 'remote'))}+'/'+process.env.INPUT_NAME+'.json';
    const stagedReceipt=${JSON.stringify(path.join(root, 'staging'))}+'/'+process.env.INPUT_NAME+'.partial';
    if(${JSON.stringify(receiptMode)}==='interrupted'&&p.acquisition==='finished'){
      fs.writeFileSync(stagedReceipt,JSON.stringify(p).slice(0,32),{flag:'wx'});
      const fields=fs.readFileSync('/proc/self/stat','utf8').split(') ')[1].split(' ');
      fs.writeFileSync(${JSON.stringify(path.join(root, 'hanging'))},JSON.stringify({pid:process.pid,start:fields[19]}));
      setInterval(()=>{},1000);
    }else{
      fs.writeFileSync(stagedReceipt,JSON.stringify(p),{flag:'wx'});
      // A cancelled or size-capped write must not look like a committed upload.
      fs.renameSync(stagedReceipt,receipt);
      fs.appendFileSync(process.env.GITHUB_OUTPUT,'artifact-id=123\\nartifact-digest='+'a'.repeat(64)+'\\n');
      if(p.acquisition===${JSON.stringify(cancel ?? (sdk === 'linger' ? 'finished' : sdk === 'periodic-expiry' ? 'periodic' : 'never'))}){
        const fields=fs.readFileSync('/proc/self/stat','utf8').split(') ')[1].split(' ');
        fs.writeFileSync(${JSON.stringify(path.join(root, 'hanging'))},JSON.stringify({pid:process.pid,start:fields[19]}));
        setInterval(()=>{},1000);
      }
    }
  `)
  const waitForClose = blockedTraceClose ? `from pathlib import Path\nwhile not Path(${JSON.stringify(path.join(root, 'close-go'))}).exists(): time.sleep(.01)` : ''
  const waitForSample = sampleWorkMs ? `from pathlib import Path\nwhile not Path(${JSON.stringify(path.join(root, 'sample-started'))}).exists(): time.sleep(.001)` : ''
  const workload = `import sys,time\n${waitForSample}\np=b'x'*${volume}\nsys.${stream}.buffer.write(p)\nsys.${stream}.buffer.flush()\n${waitForClose}\n${timeout || cancel === 'periodic' || sdk === 'periodic-expiry' ? 'time.sleep(30)' : ''}\nraise SystemExit(${code})`
  const worker = path.join(root, 'worker.mjs')
  writeFileSync(worker, `
    import fs from 'node:fs';
    import childProcess from 'node:child_process';
    import {syncBuiltinESMExports} from 'node:module';
    import {artifactPublisher,runBackendAction} from ${JSON.stringify(durable)};
    import {foregroundAction} from ${JSON.stringify(foreground)};
    import {withAdmittedUploader} from ${JSON.stringify(admission)};
    if(${helperExitDelayMs}){
      const spawn=childProcess.spawn;
      childProcess.spawn=(command,args,options)=>{
        if(command==='python3'&&args[0].endsWith('/ci-owned-command.py')){
          const wrapper='import runpy,sys,time\\nsys.argv=sys.argv[1:]\\ntry: runpy.run_path(sys.argv[0],run_name="__main__")\\nfinally: time.sleep(${helperExitDelayMs / 1000})';
          return spawn(command,['-c',wrapper,...args],options);
        }
        return spawn(command,args,options);
      };
      syncBuiltinESMExports();
    }
    if(${fixtureStartupDelayMs})await new Promise(resolve=>setTimeout(resolve,${fixtureStartupDelayMs}));
    void foregroundAction(async()=>{
      process.on('SIGXFSZ',()=>{});
      const progress=console.log;
      let sampleStarted=false;
      console.log=(message,...args)=>{
        if(${sampleWorkMs}&&typeof message==='string'&&message.startsWith('CI_DIAGNOSTIC {"reason":"periodic"')){
          if(!sampleStarted){
            fs.writeFileSync(${JSON.stringify(path.join(root, 'sample-started'))},'ready');
            sampleStarted=true;
          }
          Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,${sampleWorkMs});
        }
        progress(message,...args);
      };
      // Deliberately fill the advisory public pipes as well as exercising the
      // real private trace. Production forwards no raw workload bytes here.
      process.stdout.write(Buffer.alloc(65536,'p'));process.stderr.write(Buffer.alloc(65536,'q'));
      if(${blockedTraceClose}){
        const watch=setInterval(()=>{
          if(!fs.existsSync(${JSON.stringify(log)})||fs.statSync(${JSON.stringify(log)}).size<${volume})return;
          clearInterval(watch);
          for(let i=0;i<4;i++)fs.open(${JSON.stringify(root)}+'/fifo'+i,'r',()=>{});
          setTimeout(()=>fs.writeFileSync(${JSON.stringify(path.join(root, 'close-go'))},'go'),50);
        },10);
      }
      const env={PATH:process.env.PATH,HOME:${JSON.stringify(root)},GITHUB_RUN_ATTEMPT:'1',ACTIONS_RUNTIME_TOKEN:'synthetic-private-token'};
      // Only expiry controls shorten the production upload clock. The outer
      // autonomous-exit assertion still bounds every successful fixture.
      const publishArtifact=artifactPublisher({uploader:${JSON.stringify(uploader)},directory:${JSON.stringify(path.join(root, 'publication'))},env,uploadMs:${uploadMs ?? (['linger', 'periodic-expiry'].includes(sdk) ? 300 : 'undefined')},closeMs:50});
      let admissions=0;
      const withUploader=withAdmittedUploader(publishArtifact,{uploader:${JSON.stringify(uploader)},env,admissionMs:${uploaderAdmissionMs},onSpawn:child=>{
        const fields=fs.readFileSync('/proc/'+child.pid+'/stat','utf8').split(') ')[1].split(' ');
        fs.writeFileSync(${JSON.stringify(path.join(root, 'publication'))}+'/admission-'+(++admissions)+'.pid',JSON.stringify({pid:child.pid,start:fields[19]}));
      }});
      const checkpointDelivery={armed:false,delivered:false,cancelled:false};
      if(${checkpointDuringCleanup}){
        // Deliver the pending checkpoint only after the real guard persists
        // its deadline, while owned-process cleanup is still in progress.
        // This controls the phase, not the guard or publication clock/bounds.
        const schedule=globalThis.setTimeout, cancel=globalThis.clearTimeout;
        let pending;
        globalThis.setTimeout=(callback,ms,...args)=>{
          if(ms!==30||checkpointDelivery.armed)return schedule(callback,ms,...args);
          checkpointDelivery.armed=true;
          pending=setInterval(()=>{
            const proof=JSON.parse(fs.readFileSync(${JSON.stringify(path.join(root, 'proof/latest.json'))}));
            if(!proof.timedOut)return;
            clearInterval(pending);
            checkpointDelivery.delivered=true;
            callback(...args);
          },1);
          return pending;
        };
        globalThis.clearTimeout=timer=>{
          if(timer===pending){checkpointDelivery.cancelled=true;clearInterval(timer)}
          else cancel(timer);
        };
      }
      const run=initialPublish=>{
        const startedAt=Date.now()-28*60000+${timeout ? 600 : 60000};
        env.CI_JOB_STARTED_AT=startedAt/1000;
        const publish=async(payload,options)=>{
          if(${publicationDelayMs})await new Promise(resolve=>setTimeout(resolve,${publicationDelayMs}));
          if(initialPublish&&payload.acquisition==='admitted-before-command')return initialPublish(payload,options);
          return withUploader(send=>send(payload,options));
        };
        fs.writeFileSync(${JSON.stringify(path.join(root, 'action-started'))},'ready');
        return runBackendAction({log:${JSON.stringify(log)},output:${JSON.stringify(path.join(root, 'proof'))},command:'python3',args:['-c',${JSON.stringify(workload)}],env,
          receipt:{clock:{jobId:123,startedAt},qualificationClaim:false},publish,firstCheckpointMs:${firstCheckpointMs},checkpointMs:40,
          // Keep both real local-I/O waits inside the outer exit bound,
          // alongside the fixture's shortened guard and publisher waits.
          localCloseMs:${blockedTraceClose ? 100 : 'undefined'},
          // Retain the real one-second close allowance: command completion and
          // delivery of the helper's OS exit are separate scheduling boundaries.
          // Only the sampling controls request a faster-than-production cadence;
          // the public-pipe matrix qualifies exit without continuous host scans.
          observeOptions:{sampleMs:${sampleWorkMs ? 20 : 'undefined'},graceMs:30,inventoryLimit:${incomplete ? 1 : 4096}}});
      };
      // Admit the startup uploader before the sampled guard's 600 ms or
      // the final cancellation setup. Publication still uses the real clock.
      const result=await (${cancelFinal || (timeout && !!sampleWorkMs)}?withUploader(run):run());
      fs.writeFileSync(${JSON.stringify(path.join(root, 'returned.json'))},JSON.stringify(result));
      fs.writeFileSync(${JSON.stringify(path.join(root, 'checkpoint-delivery.json'))},JSON.stringify(checkpointDelivery));
      return ${numericRetirementControl ? '125' : 'result'};
    });
  `)
  const args = traceError
    ? ['-c', 'import os,resource,sys;resource.setrlimit(resource.RLIMIT_FSIZE,(16384,16384));os.execvp("node",["node",sys.argv[1]])', worker]
    : [worker]
  const started = Date.now()
  const child = spawn(traceError ? 'python3' : process.execPath, args, {
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, UV_THREADPOOL_SIZE: '4' },
  })
  const pinned = identity(child.pid)
  let exit
  let exitObservedAt
  const exited = new Promise(resolve => child.once('exit', (code, signal) => {
    exitObservedAt = Date.now()
    exit = { code, signal }
    resolve(exit)
  }))
  const closed = new Promise(resolve => child.once('close', resolve))
  let slow
  let bodyFailure
  if (mode === 'closed') {
    child.stdout.destroy()
    child.stderr.destroy()
  }
  else if (mode === 'slow') {
    slow = setInterval(() => {
      child.stdout.read(1024)
      child.stderr.read(1024)
    }, 30)
  }
  else if (mode === 'stopped') {
    for (const output of [child.stdout, child.stderr]) {
      output.once('data', () => output.pause())
      output.resume()
    }
  }

  async function waitForPhase(phase, since) {
    // Each marker is written once. Anchor the deadline to publication so late
    // polling cannot give the child extra time to exit.
    const marker = path.join(root, phase)
    const setupDeadline = since + fixtureSetupMs
    let phaseAt = statSync(marker, { throwIfNoEntry: false })?.mtimeMs
    while (phaseAt === undefined && Date.now() < setupDeadline && child.exitCode === null && child.signalCode === null) {
      await delay(10)
      phaseAt = statSync(marker, { throwIfNoEntry: false })?.mtimeMs
    }

    if (phaseAt === undefined && exit && exitObservedAt < setupDeadline) {
      // The guard can refuse to start the workload, e.g. when a busy host
      // exceeds its inventory limit. Report only fixed fields from its proof.
      const proof = path.join(root, 'proof/latest.json')
      const { inventoryComplete, inventoryEntries, inventoryLimit } = existsSync(proof) ? JSON.parse(readFileSync(proof, 'utf8')) : {}
      const details = {
        ...exit,
        inventoryComplete,
        inventoryEntries,
        inventoryLimit,
      }
      assert.fail(`fixture exited before ${phase} after ${exitObservedAt - started} ms: ${JSON.stringify(details)}`)
    }

    assert.ok(phaseAt !== undefined && phaseAt <= setupDeadline, `fixture did not reach ${phase} within ${fixtureSetupMs} ms`)
    return phaseAt
  }

  try {
    let phase = 'action-started'
    if (cancel)
      phase = 'hanging'
    else if (blockedTraceClose)
      phase = 'close-go'
    else if (sampleWorkMs)
      phase = 'sample-started'

    // A cold worker and initial uploader can use their own setup window.
    // Charge final staging from actual admission, never from a late poll.
    const since = cancelFinal ? await waitForPhase('action-started', started) : started
    const phaseAt = await waitForPhase(phase, since)
    const exitBound = numericRetirementControl ? numericControlMs : autonomousExitMs
    let exitDeadline = phaseAt + exitBound
    if (cancel && identity(child.pid)?.start === pinned?.start) {
      // Cancellation is exercised from delivery of SIGTERM.
      exitDeadline = Date.now() + exitBound
      child.kill('SIGTERM')
    }

    const remaining = Math.max(0, exitDeadline - Date.now())
    const result = await Promise.race([exited, delay(remaining).then(() => null)])
    if (numericRetirementControl) {
      assert.equal(result, null, 'numeric-exit control unexpectedly completed without retiring blocked local I/O')
      const returned = JSON.parse(readFileSync(path.join(root, 'returned.json'), 'utf8'))
      assert.equal(returned.guardReturn.code, 0)
      assert.equal(returned.trace.complete, false)
      assert.equal(returned.ownedClosureVerified, true)
      assert.equal(returned.publisherClosureVerified, true)
      return { returned }
    }

    assert.ok(result, 'foreground action did not autonomously exit with public readers stopped')
    assert.ok(exitObservedAt <= exitDeadline, `foreground exit was observed after the ${exitBound} ms bound`)
    assert.equal(result.signal, blockedTraceClose ? 'SIGKILL' : null)
    const returned = JSON.parse(readFileSync(path.join(root, 'returned.json'), 'utf8'))
    if (receiptMode === 'interrupted')
      assert.equal(returned.publisherClosureVerified, false)
    const receipts = readdirSync(path.join(root, 'remote')).map(name => JSON.parse(readFileSync(path.join(root, 'remote', name), 'utf8')))
    const trace = existsSync(log) ? readFileSync(log) : undefined
    for (const name of readdirSync(path.join(root, 'publication')).filter(name => name.endsWith('.pid'))) {
      const helper = JSON.parse(readFileSync(path.join(root, 'publication', name), 'utf8'))
      assert.ok(!liveUploader(helper), 'credentialed publisher survived foreground exit')
    }

    if (existsSync(path.join(root, 'hanging'))) {
      const helper = JSON.parse(readFileSync(path.join(root, 'hanging'), 'utf8'))
      assert.ok(!liveUploader(helper), 'credentialed publisher survived foreground exit')
    }

    return {
      ...result,
      returned,
      checkpointDelivery: JSON.parse(readFileSync(path.join(root, 'checkpoint-delivery.json'), 'utf8')),
      receipts,
      stagedReceipts: readdirSync(path.join(root, 'staging')),
      trace,
    }
  }
  catch (error) {
    bodyFailure = error
    throw error
  }
  finally {
    clearInterval(slow)
    if (!exit && identity(child.pid)?.start === pinned?.start)
      child.kill('SIGKILL')
    child.stdout.destroy()
    child.stderr.destroy()
    await closed
    await cleanupUploaders(root, bodyFailure)
  }
}

for (const mode of ['unread', 'stopped', 'slow', 'closed']) {
  for (const stream of ['stdout', 'stderr']) {
    for (const volume of [1, 1048576]) {
      for (const code of [0, 7]) {
        it(`autonomously exits${code} with exact${volume}-byte private${stream}, public pipes${mode}`, async (t) => {
          const result = await action(t, {
            mode,
            stream,
            volume,
            code,
          })
          assert.equal(result.code, code, JSON.stringify(result.returned))
          const expected = Buffer.alloc(volume, 'x')
          assert.deepEqual(result.trace, expected)
          assert.equal(result.returned.guardReturn.code, code)
          assert.equal(result.returned.trace.writtenBytes, volume)
          assert.equal(result.returned.trace.sha256, sha(expected))
          assert.equal(result.returned.trace.complete, true)
          assert.equal(result.returned.foregroundExit, 'not-observed')
          const final = result.receipts.find(item => item.acquisition === 'finished')
          assert.equal(final.guardReturn.code, code)
          assert.equal(final.trace.complete, true)
          assert.equal(final.trace.sha256, sha(expected))
          assert.equal(final.foregroundExit, 'not-observed')
        })
      }
    }
  }
}

it('awaits the owned helper exit after command completion under delayed scheduling', async (t) => {
  const result = await action(t, { code: 0, volume: 1, helperExitDelayMs: 200 })
  assert.equal(result.code, 0, JSON.stringify(result.returned))
  assert.equal(result.returned.guardReturn.code, 0)
  assert.equal(result.returned.ownedClosureVerified, true)
  assert.equal(result.returned.trace.complete, true)
})

it('retains the production upload allowance for successful synthetic publication', async (t) => {
  const result = await action(t, { code: 0, volume: 1, uploaderWorkDelayMs: 400 })
  assert.equal(result.code, 0, JSON.stringify(result.returned))
  assert.equal(result.returned.finalPublicationReturned, true)
  assert.equal(result.returned.publisherClosureVerified, true)
})

// Model an inventory scan slower than its requested cadence while the real
// workload pipe is ready. Bound exit from the start of the first sample.
// These controls defer artifact checkpoints to isolate inventory sampling; the
// existing periodic-expiry and cleanup-checkpoint cases exercise that overlap.
it('drains private output between synchronous inventory samples slower than the sample cadence', async (t) => {
  const result = await action(t, {
    mode: 'stopped',
    stream: 'stderr',
    volume: 1048576,
    sampleWorkMs: 200,
  })
  assert.equal(result.code, 7, JSON.stringify(result.returned))
  assert.deepEqual(result.trace, Buffer.alloc(1048576, 'x'))
  assert.equal(result.returned.trace.complete, true)
  assert.equal(result.returned.ownedClosureVerified, true)
  assert.equal(result.returned.publisherClosureVerified, true)
})

it('keeps the real guard deadline non-green while synchronous samples exceed their cadence', async (t) => {
  // The uploader can take longer to start than the entire guard budget.
  const result = await action(t, {
    timeout: true,
    sampleWorkMs: 40,
    uploaderStartupDelayMs: 700,
  })
  assert.equal(result.code, 124, JSON.stringify(result.returned))
  assert.equal(result.returned.guardReturn.code, 124)
  assert.equal(result.returned.trace.complete, true)
  assert.equal(result.returned.ownedClosureVerified, true)
  assert.equal(result.returned.publisherClosureVerified, true)
  const final = result.receipts.find(item => item.acquisition === 'finished')
  assert.equal(final.proof.timedOut, true)
  assert.ok(final.proof.samples.some(sample => sample.reason === 'deadline'))
})

it('admits a slow-starting synthetic uploader before its unchanged publication clock', async (t) => {
  // This exceeds the real publisher's 300 ms fixture budget. The protocol
  // still runs with that budget, and the real expiry control below stays non-green.
  const result = await action(t, { volume: 1048576, uploaderStartupDelayMs: 350, uploadMs: 300 })
  assert.equal(result.code, 7, JSON.stringify(result.returned))
  assert.equal(result.returned.guardReturn.code, 7)
  assert.equal(result.returned.trace.complete, true)
  assert.equal(result.returned.finalPublicationReturned, true)
  assert.equal(result.returned.publisherClosureVerified, true)
  assert.deepEqual(result.trace, Buffer.alloc(1048576, 'x'))
})

it('preserves the full ten-megabyte failure trace with unread public pipes', async (t) => {
  const result = await action(t, { volume: 10000000 })
  assert.equal(result.code, 7)
  assert.equal(result.trace.length, 10000000)
  assert.equal(sha(result.trace), sha(Buffer.alloc(10000000, 'x')))
})

it('keeps an actual guard timeout non-green after private trace closure', async (t) => {
  const result = await action(t, { timeout: true, checkpointDuringCleanup: true })
  assert.equal(result.code, 124)
  assert.equal(result.returned.guardReturn.code, 124)
  assert.equal(result.returned.trace.complete, true)
  assert.deepEqual(result.trace, Buffer.alloc(65536, 'x'))
  assert.deepEqual(result.checkpointDelivery, { armed: true, delivered: false, cancelled: true })
  assert.equal(result.returned.ownedClosureVerified, true)
  assert.equal(result.returned.publisherClosureVerified, true)
  assert.equal(result.returned.finalPublicationReturned, true)
  const final = result.receipts.find(item => item.acquisition === 'finished')
  assert.equal(final.guardReturn.code, 124)
  assert.equal(final.proof.timedOut, true)
  assert.equal(final.proof.samples.at(-1).processCount, 0)
  assert.equal(final.trace.complete, true)
})

it('keeps a real periodic uploader expiry non-green even when the guard closes its workload', async (t) => {
  const result = await action(t, { sdk: 'periodic-expiry' })
  assert.equal(result.code, 125)
  assert.equal(result.returned.guardReturn.code, 130)
  assert.equal(result.returned.trace.complete, true)
  assert.equal(result.returned.ownedClosureVerified, true)
  assert.equal(result.returned.publisherClosureVerified, false)
  assert.equal(result.returned.finalPublicationReturned, false)
})

function assertBlockedClose(result) {
  assert.equal(result.code, null)
  assert.equal(result.returned.guardReturn.code, 0)
  assert.equal(result.returned.trace.complete, false)
  assert.equal(result.returned.trace.state, 'unknown')
  assert.equal(result.returned.exitDecision.kind, 'signal')
  assert.equal(result.returned.ownedClosureVerified, true)
  assert.equal(result.returned.publisherClosureVerified, true)
  assert.deepEqual(result.trace, Buffer.from('x'))
}

it('bounds a real private-file close blocked behind process-local filesystem workers and exits non-green', async (t) => {
  const result = await action(t, {
    code: 0,
    volume: 1,
    blockedTraceClose: true,
    // Worker startup can exceed the exit bound before the local I/O is blocked.
    fixtureStartupDelayMs: autonomousExitMs + 250,
  })
  assertBlockedClose(result)
})

it('bounds blocked private closure with stopped public readers and delayed real publication', async (t) => {
  const result = await action(t, {
    code: 0,
    volume: 1,
    mode: 'stopped',
    blockedTraceClose: true,
    publicationDelayMs: 250,
  })
  assertBlockedClose(result)
  assert.equal(result.returned.finalPublicationReturned, true)
  assert.equal(result.returned.lifecycleRecord, 'unknown')
})

it('distinguishes an early inventory refusal from a blocked-close setup timeout', async (t) => {
  await assert.rejects(
    action(t, { blockedTraceClose: true, incomplete: true }),
    /fixture exited before close-go .*"code":125.*"inventoryComplete":false/,
  )
})

it('retains a red-capable control: numeric process.exit alone can wait on the blocked local FS pool', async (t) => {
  const result = await action(t, {
    code: 0,
    volume: 1,
    blockedTraceClose: true,
    numericRetirementControl: true,
  })
  assert.equal(result.returned.exitDecision.kind, 'signal')
})

it('does not treat an interrupted local upload as a committed receipt', async (t) => {
  const result = await action(t, {
    code: 0,
    cancel: 'finished',
    receiptMode: 'interrupted',
    // Worker startup, two admissions and two writes exceed a single 5 s window.
    fixtureStartupDelayMs: 1800,
    uploaderStartupDelayMs: 1300,
    // Exceed the expiry controls’ short upload clock before cancelling the staged final upload.
    uploaderWorkDelayMs: 400,
  })
  assert.equal(result.code, 130)
  assert.equal(result.receipts.some(receipt => receipt.acquisition === 'finished'), false)
  assert.equal(result.stagedReceipts.length, 1)
})

for (const [name, options] of [
  ['trace-open failure', { missingTrace: true }],
  ['actual trace-write failure under a process-only file-size cap', { traceError: true }],
  ['failed evidence publication', { sdk: 'fail' }],
  ['committed publisher which does not close', { sdk: 'linger' }],
  ['incomplete owned-process inventory', { incomplete: true }],
  ['failed lifecycle record', { lifecycleError: true }],
]) {
  it(`never exits green on${name}`, async (t) => {
    const result = await action(t, { ...options, code: 0 })
    assert.equal(result.code, 125)
    if (options.missingTrace || options.traceError)
      assert.equal(result.returned.trace.complete, false)
  })
}

for (const cancel of ['admitted-before-command', 'periodic', 'finished']) {
  it(`autonomously cancels${cancel} without a credentialed publisher leak`, async (t) => {
    const result = await action(t, { cancel, code: 0 })
    assert.equal(result.code, 130)
    assert.equal(result.returned.trace.complete, true)
  })
}
