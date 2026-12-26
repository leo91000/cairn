# Run preparation and delivery outcomes

New Git workspaces default to the configured **remote branch**. The manager
clones directly from that remote into private storage and records the starting
commit in `workspaces[].revision`. It does not fetch, reset or modify the
registered checkout. A failed remote fetch fails preparation; it never silently
falls back to an old local branch.

Projects can explicitly choose **Local branch snapshot** in the project editor.
This uses committed files from the local base branch, preserving local edits in
the registered checkout. Repositories without an origin use this local behavior.
Partial clones retain their real promisor remote before checkout so missing blobs
can be fetched into the private clone. Direct execution without a worktree keeps
its existing behavior. Reopened projects and resumed conversations reuse their
private files; freshness only applies when materializing a new project seed.

## GitHub permissions

GitHub sign-in requests `workflow` in addition to the normal CLI scopes. The
Connections page checks the response's OAuth scopes and offers **Enable workflow
updates** when that scope is missing. An absent scopes header is **unknown**, not
proof that a fine-grained token can modify workflows. Repository rules and branch
protection still apply.

Changing the shared GitHub connection requires idle workers. The existing worker
lease fences scheduling while sign-in runs and is released on completion,
cancellation or CLI failure. New work can queue during sign-in. GitHub itself must
approve the expanded OAuth scope; updating the image alone cannot grant it.

## Android in an agent VM

The base includes Temurin JDK 21 through mise. Automatic toolkit refreshes update
stable patch/build releases without downgrading; project runtime pins take
precedence. The SDK and emulator are installed **only on demand**:

```sh
cairn-android setup --accept-licenses 'platforms;android-34' 'build-tools;34.0.0'
./gradlew test
cairn-android emulator start 34 --aosp --accept-licenses
adb -s emulator-5580 install --no-incremental -r app/build/outputs/apk/debug/app-debug.apk
./gradlew connectedAndroidTest
cairn-android emulator stop
```

Select API/build-tools versions from the project. `--accept-licenses` explicitly
accepts Android SDK package licenses; without it the CLI can prompt interactively.
The command-line tools download is pinned and SHA-256 checked. Concurrent bootstrap
calls use a kernel lock; downloads stage on persistent storage and failed downloads
are removed. Existing SDK installations are reused.

Persistent defaults inside each run:

| Data | Location |
| --- | --- |
| SDK (`ANDROID_HOME`) | `$HOME/.local/share/android/sdk` |
| Device state (`ANDROID_USER_HOME`) | `$HOME/.android` |
| Gradle (`GRADLE_USER_HOME`) | `$HOME/.gradle` |

`cairn-android status` describes SDK/KVM availability; `cairn-android emulator status`
reports device readiness. Emulator metadata uses both Linux boot ID and process
start time so a stale PID from an earlier VM cannot be treated as a live device.
One managed emulator runs at a time in each VM; other runs have separate disks,
ADB servers and devices. Device state persists, but emulator processes stop with
the VM and must be started again on a later turn.
For deterministic software-emulator tests, use `adb install --no-incremental`,
disable UI animations, unlock the device and use bounded readiness retries.
Software cold boots may also display a System UI ANR dialog. The fixture waits
at most twice for that exact Android system dialog; an application ANR still
fails validation. This environment is suitable for functional checks, not Android
performance measurements.

The guest kernel includes KVM for Intel and AMD. On a host with nested
virtualization enabled, the guest creates its own `/dev/kvm`; guest init grants
UID/GID 1000 access without supplementary groups. `cairn-android` then selects
hardware acceleration automatically and starts the emulator with `-accel on`.
It does not silently fall back if that accelerated startup fails. Boot readiness
has a ten-minute deadline and returns as soon as Android is ready; SDK download
time is separate. Nested acceleration does not guarantee native-host boot speed.

The outer host must expose VMX/SVM and enable `kvm_intel.nested` or
`kvm_amd.nested`. No host device, host ADB server or host Docker socket is shared
with the guest. Hosts without usable nesting can still run ordinary agent VMs;
Android uses software emulation when the guest has no accessible KVM device.
Recreating the VM with the new image is required: installing packages in an
already-running guest cannot replace its kernel. Stop the emulator before
memory-heavy builds. JVM/Robolectric tests do not replace device tests.
The pool keeps live prepared VMs and does not serialize running nested-VM state.

Managed devices use a 720 × 1280 display at 320 dpi and software graphics with
Vulkan disabled. The launcher requests 1.5 GiB of Android RAM, but the emulator
can raise it to the system image minimum: Android 14 used 2.5 GiB in validation. The initial Pixel 6 graphics defaults
exhausted the standard 4 GiB guest during validation; the smaller display keeps
the existing VM resource allocation. This does not reserve memory for a concurrent
large Gradle build, and applications requiring Vulkan need a different device.

## Execution versus outcome

`Run.status` remains the technical lifecycle used by scheduling and recovery.
A zero exit code is displayed as **Execution finished**. It does not certify that
a requested push, merge or release happened.

The built-in, run-scoped MCP exposes `report_outcome`:

```json
{
  "status": "blocked",
  "reason": "GitHub refused the workflow update.",
  "evidence": ["42 tests passed", "Push refused: workflow scope missing"]
}
```

Agents report only `blocked` work: a turn that ends without a blocked report
counts as completed ([ADR-0099](adr/0099-implicit-completion.md)). `completed`
remains accepted to clear an earlier blocked report of the same turn, and it
retires pending questionnaires.

Judge a delegated task by its own scope. If the requester asks for a patch and
keeps integration, testing and publication, delivering the patch completes the
assignment. Use `waitingOn: requester` only when the requester must act before
the agent can finish its assignment, for example to provide a missing input.
Other blockers can specify `user` for user action or `external`
for a check or reviewer already in progress. Use
`cairn_workspace.ask_questions` when a reply from the user is needed.

Blocked conversations appear in **For you** until the account marks them
read or snoozes them through `POST /api/snoozes`. Successful unattended
conversations started by a rule stay quiet until a person participates.
A new message or an explicit resume starts the next turn and clears the
previous outcome. A grant must still be valid for the turn it reports.

## Conversation output retention

Every activity item has an independent 16 KiB detail limit. Larger items are
abbreviated to their identity, command or tool name, outcome and a notice that
details were shortened. Tool activity has no cumulative budget: start/completion
transitions, exit codes, failures and small results remain recorded for the entire
run. Assistant messages, thread/turn markers and errors also remain recorded.
Technical logs and diagnostics have a separate 500 kB per-execution budget, which
tool calls do not consume. Total conversation size therefore depends on the
number of actions and messages.

On startup, completed chats whose saved summary is missing from the latest user
turn receive that summary as a recovered assistant message. Existing answers,
including answers longer than the stored summary, are not duplicated. Running and
failed chats are not repaired this way. Only the final summary still saved in the
run can be recovered; missing intermediate exchanges cannot be reconstructed.

## Validation

- Rust integration tests cover stale/dirty sources, actual missing promisor blobs,
  unavailable remotes, scoped outcomes, earlier-message rejection, workflow scope
  parsing and release of the sign-in fence.
- Browser tests cover saving/reloading source selection, workflow permission UX,
  blocked outcomes, and mobile/light/dark layouts.
- `node tests/container-smoke.mjs IMAGE` verifies the actual runtime/toolkit.
- `node tests/android-runner-smoke.mjs IMAGE` is a required container CI check:
  a real APK is compiled, installed and tapped on a KVM-accelerated Android emulator
  inside Firecracker, then its device/SDK state is checked after VM restart.
  It first executes a tiny L2 guest through `KVM_RUN` as UID 1000 and rejects
  Android software fallback.
  It uses disposable state under `/var/tmp` (or `VM_TEST_ROOT`); do not use a small
  tmpfs for VM disks. It downloads several GiB and runs with the image checks, not the fast unit suite.

The Android smoke fixture checks interaction and persistence after a fresh
Firecracker boot. It does not
establish production timings or qualification for another Android API level.

References: [GitHub CLI login](https://cli.github.com/manual/gh_auth_login),
[mise Java](https://mise.jdx.dev/lang/java.html),
[Android tools](https://developer.android.com/studio),
[Android environment variables](https://developer.android.com/tools/variables),
[ADB](https://developer.android.com/tools/adb).

### Android system image selection

Use `--aosp` for UI tests that do not need Google Play services. The official AOSP image excludes Google apps/services and keeps its own persistent AVD, so it does not replace an existing Google APIs device. Omitting the flag retains the Google APIs image and its existing AVD. Stop the current emulator before switching image variants; `emulator status` reports the selected image. [Android image documentation](https://developer.android.com/studio/run/managing-avds).

On the tested Intel host, Android 14 AOSP passed both the actual UI interaction and device-state persistence after Firecracker restart. Google APIs images remained unreliable (system/launcher ANRs on Intel, boot timeout in hosted CI). The required external Intel qualification therefore selects **API 34 AOSP**, still requires KVM, taps the application and verifies persistence in a fresh Firecracker guest. It does not qualify Google Play-dependent applications. Native Android 16 instrumentation remains a separate required check.
