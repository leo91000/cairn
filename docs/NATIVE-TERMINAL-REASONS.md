# Native terminal reasons outside the ordinary output journal

## Contract

Native output keeps a 64 MiB encoded-log budget and controller exit code 70.
A retained environment appends every continuation of its attempt to one
journal, so the budget covers the current turn rather than the whole journal.
The controller's log state records, under the log lock, the offset where each
turn starts and then where it seals. The guard measures only the bytes after the
latest such offset. Earlier sealed turns therefore do not count against a later
continuation. Output between turns counts from the sealed end. Output drained
during teardown, after the environment control is removed, counts from the
latest offset: the sealed end if the turn finished, otherwise the start of the
open turn. Without a recorded turn the whole log counts. A new attempt journal and attempt cleanup discard the
offset; it otherwise stays in memory after the attempt ends so that late
diagnostics keep the sealed-end budget.

The journal of one attempt can therefore exceed 64 MiB in total. A separate
1 GiB ceiling bounds the whole journal of an attempt across turns. The journal
lives in the controller state directory, outside conversation quotas. Without
that ceiling one long retained conversation could reach the node disk limit,
which stops every workload on the node. The ceiling is checked on append, so a
retained environment whose journal reaches it still fails its next continuation
with the same reason, like the original cumulative limit did at 64 MiB. Until
the journal is rotated or the environment retired before that point, the
recovery stays a new message, which starts a fresh attempt journal for the same
session and workspace.

When the current budget or the attempt ceiling is already exhausted, the
production append guard rejects the next frame. Its completion diagnostic is measured against the same
exhausted budget and may not be saved. The attempt therefore needs a bounded,
controller-owned way to report the guard's fixed cause.

The guard records the closed reason `native_output_limit` in root-private,
per-attempt controller state, outside the child's filesystem and ordinary output
journal. The record contains no child text, exception, path, credential or
arbitrary payload. Diagnostic appends cannot originate the reason. If the metadata
write fails, the guard still returns its original output-budget error. Repeated
recording of the same reason is idempotent.

The state directory is mode 0700 and `atomic_write` creates the metadata file at
mode 0600, syncing the file and parent directory. The reader uses `O_NOFOLLOW`
and `O_NONBLOCK`, accepts only regular files up to 128 bytes, reads at most 129
bytes, and rejects unknown fields and reason values. The output log format does
not change.

After existing physical cleanup, the native controller attaches the reason only
to status 70 with `PhysicalFinalized: true` and no `FinalizationFailed` marker.
The authenticated runner client accepts it only with that status and physical
finalization evidence. The worker persists one fixed `runner.failed` event and typed
checkpoint cause only for the matching native attempt. Child output cannot set
that checkpoint evidence. An earlier provider or controller `last_error` remains
authoritative; the fixed message fills it only when it is empty and no provider
failure is recorded. Cancellation, provider completion and controller retry
policy retain their existing precedence. The failure event and checkpoint record
are committed together. Attempt cleanup removes the metadata alongside the log
and lease files.

The terminal-reason channel adds no output rotation, acknowledgement, quota
increase, timeout change or retry-policy change. Only the guard's scope moved
from the whole journal to the current turn, with the attempt ceiling above. A
finalization failure keeps its existing result and cannot carry the
output-limit reason.

## Validation

The source regression test drives the production output guard with a sparse
exhausted journal, checks the exact guard error, follows the completion-error
path, and carries the result through authenticated `/wait` parsing. Worker tests
cover event/checkpoint persistence, same-run and same-attempt binding, duplicate
observation, provider and earlier-error precedence, completion, cancellation,
flush failure, VM results and stale attempts. Metadata tests cover
the private directory/file modes, malformed and oversized records, symlinks,
forged child output, metadata-write failure, and idempotent reading after opening
another controller handle.

Per-turn tests drive the turn start and seal handlers of a retained environment.
Output after an earlier turn sealed over 64 MiB is accepted, including output
drained after the environment control is removed, while a turn over its own
budget still records the reason. Another test exhausts the 1 GiB attempt
ceiling across turns and expects the same reason.

The backend job runs the metadata measurement after the bootstrap observer.

### Reproducible metadata measurement

The original status-70 result encoded 42 bytes before the metadata channel was
introduced. The channel encodes a 32-byte on-disk reason and an 81-byte
finalized status-70 result. Measure the channel on each revision that includes
it. Revisions before the channel have zero reason-record bytes and no
applicable latency or CPU measurement for that record.

The backend job runs this measurement alone with the credential-isolating
launcher. The same command can be used to reproduce it on an exact candidate:

```sh
pnpm test:backend --workspace --lib \
  native::service::terminal_tests::terminal_reason_metadata_measurement \
  -- --exact --ignored --nocapture
```

It records 16 new terminal metadata writes, one first read and 64 repeated reads
per record. Writes use the production atomic metadata helper, including file and
parent-directory sync. The output includes per-operation wall times, process CPU,
OS, architecture, kernel, CPU model, logical CPU count, workload and cache
conditions. The first read follows the syncing write, so the filesystem may
already have the page cached. Record the measured SHA, CI runner and build
profile with the emitted JSON.
These temporary-file measurements describe local IO. Network latency and
native workload finalization require separate qualification.
